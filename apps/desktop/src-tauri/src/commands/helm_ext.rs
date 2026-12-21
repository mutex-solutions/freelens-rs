//! Helm extras: repo management, chart search and release detail views.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use freelens_core::{
    CoreError, StatePaths, get_manifest, get_values, helm_binary, release_history, render_template,
    write_private_file,
};
use serde_json::{Map, Value, json};

use crate::commands::{ApiError, ApiResult, connect, util};

const HELM_TIMEOUT: Duration = Duration::from_secs(30);

/// Resolve the managed Helm repos file: `$XDG_CONFIG_HOME/freelens/helm-repos.json`,
/// else the state dir.
pub(crate) fn resolve_helm_repos_path(
    xdg_config_home: Option<&Path>,
    state_root: &Path,
) -> PathBuf {
    if let Some(xdg) = xdg_config_home.filter(|p| !p.as_os_str().is_empty()) {
        return xdg.join("freelens").join("helm-repos.json");
    }
    state_root.join("helm-repos.json")
}

pub(crate) fn helm_repos_path() -> PathBuf {
    let xdg = util::env_path("XDG_CONFIG_HOME");
    let state = StatePaths::from_env().root;
    resolve_helm_repos_path(xdg.as_deref(), &state)
}

pub(crate) fn validate_repo_name(name: &str) -> Result<String, ApiError> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(util::invalid_argument("repository name must not be empty"));
    }
    if trimmed.len() > 64 {
        return Err(util::invalid_argument(
            "repository name must be at most 64 characters",
        ));
    }
    let first = trimmed.chars().next().unwrap_or_default();
    if !first.is_ascii_alphanumeric() {
        return Err(util::invalid_argument(format!(
            "repository name {trimmed:?} must start with a letter or digit"
        )));
    }
    if !trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
    {
        return Err(util::invalid_argument(format!(
            "repository name {trimmed:?} may contain only letters, digits, '-', '_' and '.'"
        )));
    }
    Ok(trimmed.to_string())
}

pub(crate) fn validate_repo_url(url: &str) -> Result<String, ApiError> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return Err(util::invalid_argument("repository url must not be empty"));
    }
    if trimmed.len() > 2048 {
        return Err(util::invalid_argument(
            "repository url must be at most 2048 characters",
        ));
    }
    if trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(util::invalid_argument(
            "repository url must not contain whitespace or control characters",
        ));
    }
    let Some((scheme, rest)) = trimmed.split_once("://") else {
        return Err(util::invalid_argument(
            "repository url must start with http://, https:// or oci://",
        ));
    };
    if !matches!(
        scheme.to_ascii_lowercase().as_str(),
        "http" | "https" | "oci"
    ) {
        return Err(util::invalid_argument(
            "repository url must start with http://, https:// or oci://",
        ));
    }
    if rest.is_empty() || rest.starts_with('/') {
        return Err(util::invalid_argument("repository url must include a host"));
    }
    Ok(trimmed.to_string())
}

fn load_managed_repos(path: &Path) -> ApiResult<Vec<(String, String)>> {
    match fs::read(path) {
        Ok(bytes) => {
            if bytes.iter().all(u8::is_ascii_whitespace) {
                return Ok(Vec::new());
            }
            let value: Value = serde_json::from_slice(&bytes)?;
            let array = value.as_array().ok_or_else(|| {
                util::invalid_argument("helm-repos.json must contain a JSON array")
            })?;
            let mut repos = Vec::new();
            for entry in array {
                let name = entry.get("name").and_then(Value::as_str).unwrap_or("");
                let url = entry.get("url").and_then(Value::as_str).unwrap_or("");
                if let (Ok(name), Ok(url)) = (validate_repo_name(name), validate_repo_url(url)) {
                    repos.push((name, url));
                }
            }
            Ok(repos)
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(err) => Err(CoreError::Io(err).into()),
    }
}

fn save_managed_repos(path: &Path, repos: &[(String, String)]) -> ApiResult<()> {
    let mut sorted: Vec<&(String, String)> = repos.iter().collect();
    sorted.sort_by(|a, b| a.0.cmp(&b.0));
    let value: Vec<Value> = sorted
        .into_iter()
        .map(|(name, url)| json!({ "name": name, "url": url }))
        .collect();
    let bytes = serde_json::to_vec_pretty(&value)?;
    write_private_file(path, &bytes)?;
    Ok(())
}

fn upsert_managed_repo(repos: &mut Vec<(String, String)>, name: &str, url: &str) {
    if let Some(existing) = repos.iter_mut().find(|(existing, _)| existing == name) {
        existing.1 = url.to_string();
    } else {
        repos.push((name.to_string(), url.to_string()));
    }
    repos.sort_by(|a, b| a.0.cmp(&b.0));
}

fn remove_managed_repo(repos: &mut Vec<(String, String)>, name: &str) -> bool {
    let before = repos.len();
    repos.retain(|(existing, _)| existing != name);
    repos.len() != before
}

struct HelmCliResult {
    ok: bool,
    stdout: String,
    stderr: String,
    missing: bool,
    error: Option<String>,
}

async fn run_helm_cli(args: &[String]) -> HelmCliResult {
    let binary = helm_binary();
    let mut command = tokio::process::Command::new(&binary);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    {
        command.creation_flags(0x0800_0000);
    }
    match tokio::time::timeout(HELM_TIMEOUT, command.output()).await {
        Ok(Ok(output)) => HelmCliResult {
            ok: output.status.success(),
            stdout: String::from_utf8_lossy(&output.stdout).to_string(),
            stderr: String::from_utf8_lossy(&output.stderr).to_string(),
            missing: false,
            error: None,
        },
        Ok(Err(err)) => {
            let missing = err.kind() == std::io::ErrorKind::NotFound;
            HelmCliResult {
                ok: false,
                stdout: String::new(),
                stderr: String::new(),
                missing,
                error: Some(if missing {
                    format!("helm binary {binary:?} not found; install helm or set HELM_BIN")
                } else {
                    format!("failed to run helm: {err}")
                }),
            }
        }
        Err(_) => HelmCliResult {
            ok: false,
            stdout: String::new(),
            stderr: String::new(),
            missing: false,
            error: Some("helm timed out after 30 seconds".to_string()),
        },
    }
}

fn helm_failure_message(result: &HelmCliResult) -> Option<String> {
    if result.ok {
        return None;
    }
    if let Some(error) = result.error.as_deref() {
        return Some(error.to_string());
    }
    let detail = if result.stderr.trim().is_empty() {
        result.stdout.trim()
    } else {
        result.stderr.trim()
    };
    Some(if detail.is_empty() {
        "helm command failed".to_string()
    } else {
        detail.to_string()
    })
}

/// List managed Helm repos merged with `helm repo list -o json` (best effort).
#[tauri::command]
pub async fn helm_repos_list() -> ApiResult<Vec<Value>> {
    let managed = load_managed_repos(&helm_repos_path())?;
    let args = vec![
        "repo".to_string(),
        "list".to_string(),
        "-o".to_string(),
        "json".to_string(),
    ];
    let result = run_helm_cli(&args).await;
    let mut merged: BTreeMap<String, String> = BTreeMap::new();
    if result.ok
        && !result.missing
        && let Ok(Value::Array(entries)) = serde_json::from_str::<Value>(result.stdout.trim())
    {
        for entry in entries {
            let name = entry
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            let url = entry
                .get("url")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if !name.is_empty() && !url.is_empty() {
                merged.insert(name.to_string(), url.to_string());
            }
        }
    }
    // Managed entries take precedence over helm's own list.
    for (name, url) in managed {
        merged.insert(name, url);
    }
    Ok(merged
        .into_iter()
        .map(|(name, url)| json!({ "name": name, "url": url }))
        .collect())
}

/// Persist a Helm repo and run `helm repo add` best effort.
#[tauri::command]
pub async fn helm_repo_add(name: String, url: String) -> ApiResult<Value> {
    let name = validate_repo_name(&name)?;
    let url = validate_repo_url(&url)?;
    let path = helm_repos_path();
    let mut repos = load_managed_repos(&path)?;
    upsert_managed_repo(&mut repos, &name, &url);
    save_managed_repos(&path, &repos)?;
    let result = run_helm_cli(&[
        "repo".to_string(),
        "add".to_string(),
        name.clone(),
        url.clone(),
    ])
    .await;
    let mut payload = Map::new();
    payload.insert("name".to_string(), Value::String(name));
    payload.insert("url".to_string(), Value::String(url));
    payload.insert("helm_ok".to_string(), Value::Bool(result.ok));
    if let Some(message) = helm_failure_message(&result) {
        payload.insert("message".to_string(), Value::String(message));
    }
    Ok(Value::Object(payload))
}

/// Remove a Helm repo from the managed file and run `helm repo remove` best effort.
#[tauri::command]
pub async fn helm_repo_remove(name: String) -> ApiResult<Value> {
    let name = validate_repo_name(&name)?;
    let path = helm_repos_path();
    let mut repos = load_managed_repos(&path)?;
    let removed = remove_managed_repo(&mut repos, &name);
    if removed {
        save_managed_repos(&path, &repos)?;
    }
    let result = run_helm_cli(&["repo".to_string(), "remove".to_string(), name.clone()]).await;
    let mut payload = Map::new();
    payload.insert("name".to_string(), Value::String(name));
    payload.insert("removed".to_string(), Value::Bool(removed));
    payload.insert("helm_ok".to_string(), Value::Bool(result.ok));
    if let Some(message) = helm_failure_message(&result) {
        payload.insert("message".to_string(), Value::String(message));
    }
    Ok(Value::Object(payload))
}

/// Search Helm charts via `helm search repo <query> -o json`.
#[tauri::command]
pub async fn helm_charts_search(query: String) -> ApiResult<Vec<Value>> {
    let trimmed = query.trim();
    if trimmed.starts_with('-') {
        return Err(util::invalid_argument(
            "chart search query must not start with '-'",
        ));
    }
    let mut args = vec!["search".to_string(), "repo".to_string()];
    if !trimmed.is_empty() {
        args.push(trimmed.to_string());
    }
    args.push("-o".to_string());
    args.push("json".to_string());
    let result = run_helm_cli(&args).await;
    if result.missing {
        return Err(util::unsupported(result.error.unwrap_or_else(|| {
            "helm binary not found; install helm or set HELM_BIN".to_string()
        })));
    }
    if !result.ok {
        let message =
            helm_failure_message(&result).unwrap_or_else(|| "helm search failed".to_string());
        return Err(util::other(format!("helm search repo failed: {message}")));
    }
    let trimmed_out = result.stdout.trim();
    if trimmed_out.is_empty() {
        return Ok(Vec::new());
    }
    let value: Value = serde_json::from_str(trimmed_out)?;
    let entries = value
        .as_array()
        .ok_or_else(|| util::other("helm search repo returned non-array JSON"))?;
    Ok(entries
        .iter()
        .map(|entry| {
            json!({
                "name": entry.get("name").and_then(Value::as_str).unwrap_or(""),
                "version": entry.get("version").and_then(Value::as_str).unwrap_or(""),
                "app_version": entry.get("app_version").and_then(Value::as_str).unwrap_or(""),
                "description": entry.get("description").and_then(Value::as_str).unwrap_or(""),
            })
        })
        .collect())
}

/// Helm release revision history (`helm history <release> -o json`).
#[tauri::command]
pub async fn helm_history(
    context: Option<String>,
    namespace: String,
    release: String,
) -> ApiResult<Value> {
    let namespace = util::require_non_empty(&namespace, "namespace")?;
    let release = util::require_non_empty(&release, "release")?;
    let session = connect(context, None).await?;
    let revisions = release_history(&session, &release, &namespace).await?;
    Ok(json!({
        "context": session.identity(),
        "namespace": namespace,
        "release": release,
        "revisions": revisions,
    }))
}

/// Helm release manifest (`helm get manifest <release>`).
#[tauri::command]
pub async fn helm_manifest(
    context: Option<String>,
    namespace: String,
    release: String,
) -> ApiResult<Value> {
    let namespace = util::require_non_empty(&namespace, "namespace")?;
    let release = util::require_non_empty(&release, "release")?;
    let session = connect(context, None).await?;
    let manifest = get_manifest(&session, &release, &namespace).await?;
    Ok(json!({
        "context": session.identity(),
        "namespace": namespace,
        "release": release,
        "manifest": manifest,
    }))
}

/// Helm release user-supplied values (`helm get values <release>`).
#[tauri::command]
pub async fn helm_values(
    context: Option<String>,
    namespace: String,
    release: String,
) -> ApiResult<Value> {
    let namespace = util::require_non_empty(&namespace, "namespace")?;
    let release = util::require_non_empty(&release, "release")?;
    let session = connect(context, None).await?;
    let values = get_values(&session, &release, &namespace, false).await?;
    Ok(json!({
        "context": session.identity(),
        "namespace": namespace,
        "release": release,
        "values": values,
    }))
}

/// Render a Helm chart locally (`helm template`) for release previews.
#[tauri::command]
pub async fn helm_template(
    context: Option<String>,
    namespace: String,
    release: String,
    chart: String,
    version: Option<String>,
    values_yaml: Option<String>,
) -> ApiResult<Value> {
    let namespace = util::require_non_empty(&namespace, "namespace")?;
    let release = util::require_non_empty(&release, "release")?;
    let chart = util::require_non_empty(&chart, "chart")?;
    let version = util::non_empty_string(version);
    let values_yaml = util::non_empty_string(values_yaml);
    let session = connect(context, None).await?;
    let manifest = render_template(
        &session,
        &release,
        &namespace,
        &chart,
        version.as_deref(),
        None,
        values_yaml.as_deref(),
        &[],
        &[],
        &[],
        false,
    )
    .await?;
    Ok(json!({
        "context": session.identity(),
        "namespace": namespace,
        "release": release,
        "chart": chart,
        "manifest": manifest,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_helm_repos_path_precedence() {
        let state = Path::new("/tmp/state");
        assert_eq!(
            resolve_helm_repos_path(Some(Path::new("/xdg")), state),
            PathBuf::from("/xdg/freelens/helm-repos.json")
        );
        assert_eq!(
            resolve_helm_repos_path(None, state),
            PathBuf::from("/tmp/state/helm-repos.json")
        );
        assert_eq!(
            resolve_helm_repos_path(Some(Path::new("")), state),
            PathBuf::from("/tmp/state/helm-repos.json")
        );
    }

    #[test]
    fn validates_repo_names_and_urls() {
        assert_eq!(validate_repo_name(" bitnami ").expect("valid"), "bitnami");
        assert!(validate_repo_name("my_repo-1.2").is_ok());
        assert!(validate_repo_name("").is_err());
        assert!(validate_repo_name("-bad").is_err());
        assert!(validate_repo_name("has space").is_err());
        assert!(validate_repo_name("../evil").is_err());
        assert!(validate_repo_name("a/b").is_err());

        assert_eq!(
            validate_repo_url(" https://charts.bitnami.com/bitnami ").expect("valid"),
            "https://charts.bitnami.com/bitnami"
        );
        assert!(validate_repo_url("oci://ghcr.io/stefanprodan/charts").is_ok());
        assert!(validate_repo_url("http://localhost:8080/repo").is_ok());
        assert!(validate_repo_url("ftp://example.com/repo").is_err());
        assert!(validate_repo_url("bitnami").is_err());
        assert!(validate_repo_url("https://").is_err());
        assert!(validate_repo_url("https:///path").is_err());
        assert!(validate_repo_url("https://exa mple.com").is_err());
    }

    #[test]
    fn managed_repos_file_roundtrip_is_private() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("helm-repos.json");
        assert!(load_managed_repos(&path).expect("missing").is_empty());
        let mut repos = Vec::new();
        upsert_managed_repo(&mut repos, "bitnami", "https://charts.bitnami.com/bitnami");
        upsert_managed_repo(&mut repos, "argo", "https://argoproj.github.io/argo-helm");
        upsert_managed_repo(&mut repos, "bitnami", "https://mirror.example.com/bitnami");
        assert_eq!(repos.len(), 2);
        assert_eq!(repos[0].0, "argo");
        assert_eq!(repos[1].1, "https://mirror.example.com/bitnami");
        save_managed_repos(&path, &repos).expect("save");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).expect("meta").permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        let loaded = load_managed_repos(&path).expect("load");
        assert_eq!(loaded, repos);
        assert!(remove_managed_repo(&mut repos, "argo"));
        assert!(!remove_managed_repo(&mut repos, "argo"));
        assert_eq!(repos.len(), 1);
    }
}
