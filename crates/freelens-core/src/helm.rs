//! Helm CLI wrapper for release reads, template diffs and approved mutations.

use std::process::Stdio;
use std::time::Duration;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::process::Command;

use crate::error::{CoreError, Result};
use crate::session::Session;
use crate::state::write_private_file;

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct HelmCommandResult {
    pub stdout: String,
    pub stderr: String,
    pub exit_code: Option<i32>,
    pub success: bool,
}

/// Helm binary path (`HELM_BIN` override, else `helm` on PATH).
pub fn helm_binary() -> String {
    std::env::var("HELM_BIN")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "helm".to_string())
}

fn base_args(session: &Session) -> Vec<String> {
    let mut args = vec![
        "--kube-context".to_string(),
        session.identity().context.clone(),
    ];
    if let Some(path) = session.kubeconfig_path() {
        args.push("--kubeconfig".to_string());
        args.push(path.to_string_lossy().to_string());
    }
    if let Some(user) = session.identity().principal.as_deref()
        && Some(user) != session.identity().user.as_deref()
    {
        args.push("--kube-as-user".to_string());
        args.push(user.to_string());
    }
    args
}

/// Run helm with global kube flags and arguments; captures stdout/stderr.
pub async fn run_helm(
    session: &Session,
    args: &[String],
    timeout: Option<Duration>,
) -> Result<HelmCommandResult> {
    let mut command = Command::new(helm_binary());
    command
        .args(base_args(session))
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    {
        command.creation_flags(0x0800_0000);
    }
    let fut = command.output();
    let output = match timeout {
        Some(timeout) => tokio::time::timeout(timeout, fut)
            .await
            .map_err(|_| CoreError::Timeout(format!("helm timed out after {timeout:?}")))?
            .map_err(|err| {
                if err.kind() == std::io::ErrorKind::NotFound {
                    CoreError::Unsupported(
                        "helm binary not found; install helm or set HELM_BIN".to_string(),
                    )
                } else {
                    CoreError::Io(err)
                }
            })?,
        None => fut.await.map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                CoreError::Unsupported(
                    "helm binary not found; install helm or set HELM_BIN".to_string(),
                )
            } else {
                CoreError::Io(err)
            }
        })?,
    };
    Ok(HelmCommandResult {
        stdout: String::from_utf8_lossy(&output.stdout).to_string(),
        stderr: String::from_utf8_lossy(&output.stderr).to_string(),
        exit_code: output.status.code(),
        success: output.status.success(),
    })
}

/// Run helm and turn a non-zero exit into an error containing stderr.
pub async fn run_helm_checked(
    session: &Session,
    args: &[String],
    timeout: Option<Duration>,
) -> Result<HelmCommandResult> {
    let result = run_helm(session, args, timeout).await?;
    if !result.success {
        let detail = if result.stderr.trim().is_empty() {
            result.stdout.trim()
        } else {
            result.stderr.trim()
        };
        return Err(CoreError::Other(format!(
            "helm {:?} failed (exit {:?}): {detail}",
            args.first().map(String::as_str).unwrap_or(""),
            result.exit_code
        )));
    }
    Ok(result)
}

fn push_namespace(args: &mut Vec<String>, namespace: &str) {
    args.push("-n".to_string());
    args.push(namespace.to_string());
}

/// `helm list -o json`, optionally all namespaces.
pub async fn list_releases(
    session: &Session,
    namespace: Option<&str>,
    all_namespaces: bool,
) -> Result<Vec<Value>> {
    let mut args = vec!["list".to_string(), "-o".to_string(), "json".to_string()];
    if all_namespaces {
        args.push("-A".to_string());
    } else if let Some(ns) = namespace.filter(|n| !n.is_empty()) {
        push_namespace(&mut args, ns);
    } else {
        push_namespace(&mut args, session.default_namespace());
    }
    let result = run_helm_checked(session, &args, Some(Duration::from_secs(30))).await?;
    let trimmed = result.stdout.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let value: Value = serde_json::from_str(trimmed)
        .map_err(|err| CoreError::Other(format!("could not parse helm list JSON: {err}")))?;
    Ok(value.as_array().cloned().unwrap_or_default())
}

pub async fn release_history(
    session: &Session,
    release: &str,
    namespace: &str,
) -> Result<Vec<Value>> {
    let mut args = vec![
        "history".to_string(),
        release.to_string(),
        "-o".to_string(),
        "json".to_string(),
    ];
    push_namespace(&mut args, namespace);
    let result = run_helm_checked(session, &args, Some(Duration::from_secs(30))).await?;
    let trimmed = result.stdout.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let value: Value = serde_json::from_str(trimmed)
        .map_err(|err| CoreError::Other(format!("could not parse helm history JSON: {err}")))?;
    Ok(value.as_array().cloned().unwrap_or_default())
}

pub async fn get_values(
    session: &Session,
    release: &str,
    namespace: &str,
    all_values: bool,
) -> Result<String> {
    let mut args = vec!["get".to_string(), "values".to_string(), release.to_string()];
    push_namespace(&mut args, namespace);
    if all_values {
        args.push("-a".to_string());
    }
    args.push("-o".to_string());
    args.push("yaml".to_string());
    let result = run_helm_checked(session, &args, Some(Duration::from_secs(30))).await?;
    Ok(result.stdout)
}

pub async fn get_manifest(session: &Session, release: &str, namespace: &str) -> Result<String> {
    let mut args = vec![
        "get".to_string(),
        "manifest".to_string(),
        release.to_string(),
    ];
    push_namespace(&mut args, namespace);
    let result = run_helm_checked(session, &args, Some(Duration::from_secs(30))).await?;
    Ok(result.stdout)
}

pub async fn get_manifest_revision(
    session: &Session,
    release: &str,
    namespace: &str,
    revision: i32,
) -> Result<String> {
    let mut args = vec![
        "get".to_string(),
        "manifest".to_string(),
        release.to_string(),
        "--revision".to_string(),
        revision.to_string(),
    ];
    push_namespace(&mut args, namespace);
    let result = run_helm_checked(session, &args, Some(Duration::from_secs(30))).await?;
    Ok(result.stdout)
}

/// Render a chart locally with `helm template` for plan diffs.
#[expect(
    clippy::too_many_arguments,
    reason = "wraps the Helm template argument set in one call"
)]
pub async fn render_template(
    session: &Session,
    release: &str,
    namespace: &str,
    chart: &str,
    version: Option<&str>,
    repo: Option<&str>,
    values_yaml: Option<&str>,
    values_files: &[String],
    set_values: &[String],
    extra_args: &[String],
    is_upgrade: bool,
) -> Result<String> {
    let mut args = vec![
        "template".to_string(),
        release.to_string(),
        chart.to_string(),
    ];
    push_namespace(&mut args, namespace);
    if is_upgrade {
        args.push("--is-upgrade".to_string());
    }
    if let Some(version) = version.filter(|v| !v.is_empty()) {
        args.push("--version".to_string());
        args.push(version.to_string());
    }
    if let Some(repo) = repo.filter(|r| !r.is_empty()) {
        args.push("--repo".to_string());
        args.push(repo.to_string());
    }
    for file in values_files {
        args.push("-f".to_string());
        args.push(file.clone());
    }
    for set in set_values {
        args.push("--set".to_string());
        args.push(set.clone());
    }
    args.extend(extra_args.iter().cloned());

    let mut temp_values: Option<tempfile::NamedTempFile> = None;
    if let Some(values) = values_yaml.filter(|v| !v.trim().is_empty()) {
        let file = tempfile::Builder::new()
            .prefix("freelens-helm-values-")
            .suffix(".yaml")
            .tempfile()
            .map_err(CoreError::from)?;
        write_private_file(file.path(), values.as_bytes())?;
        args.push("-f".to_string());
        args.push(file.path().to_string_lossy().to_string());
        temp_values = Some(file);
    }

    let result = run_helm_checked(session, &args, Some(Duration::from_secs(60))).await;
    drop(temp_values);
    result.map(|result| result.stdout)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helm_binary_defaults_to_helm() {
        let binary = helm_binary();
        assert!(!binary.is_empty());
    }
}
