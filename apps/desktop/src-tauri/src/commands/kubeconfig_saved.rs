//! saved kubeconfigs: private copies under the Freelens state dir.

use std::fs;
use std::path::{Path, PathBuf};

use freelens_core::{
    ContextInfo, CoreError, list_contexts as core_list_contexts, load_kubeconfig,
    write_private_file,
};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::commands::{ApiResult, state_paths};

pub(crate) fn save_kubeconfig_to(
    root: &Path,
    yaml: &str,
) -> Result<(PathBuf, Vec<ContextInfo>), CoreError> {
    if yaml.trim().is_empty() {
        return Err(CoreError::InvalidArgument(
            "kubeconfig YAML must not be empty".to_string(),
        ));
    }
    let dir = root.join("kubeconfigs");
    let path = dir.join(format!("{}.yaml", Uuid::new_v4()));
    write_private_file(&path, yaml.as_bytes())?;
    match load_kubeconfig(Some(&path)) {
        Ok(kubeconfig) => {
            let contexts = core_list_contexts(&kubeconfig);
            if contexts.is_empty() {
                let _ = fs::remove_file(&path);
                return Err(CoreError::InvalidArgument(
                    "kubeconfig contains no contexts".to_string(),
                ));
            }
            Ok((path, contexts))
        }
        Err(err) => {
            let _ = fs::remove_file(&path);
            Err(err)
        }
    }
}

pub(crate) fn saved_kubeconfigs_in(root: &Path) -> Vec<Value> {
    let dir = root.join("kubeconfigs");
    let Ok(entries) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_file() || file_type.is_symlink() {
            continue;
        }
        let extension = path
            .extension()
            .and_then(|ext| ext.to_str())
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();
        if !matches!(extension.as_str(), "yaml" | "yml") {
            continue;
        }
        paths.push(path);
    }
    paths.sort();
    let mut saved = Vec::new();
    for path in paths {
        let Ok(kubeconfig) = load_kubeconfig(Some(&path)) else {
            continue;
        };
        let contexts = core_list_contexts(&kubeconfig);
        if contexts.is_empty() {
            continue;
        }
        let Ok(contexts) = serde_json::to_value(&contexts) else {
            continue;
        };
        saved.push(json!({
            "path": path.display().to_string(),
            "contexts": contexts,
        }));
    }
    saved
}

/// Validate and save a kubeconfig copy as a private 0600 file, returning its
/// path and non-secret context list.
#[tauri::command]
pub fn kubeconfig_add(yaml: String) -> ApiResult<Value> {
    let root = state_paths().root;
    let (path, contexts) = save_kubeconfig_to(&root, &yaml)?;
    Ok(json!({
        "path": path.display().to_string(),
        "contexts": contexts,
    }))
}

/// List saved kubeconfig copies with their contexts (invalid files skipped).
#[tauri::command]
pub fn kubeconfig_saved_list() -> ApiResult<Vec<Value>> {
    Ok(saved_kubeconfigs_in(&state_paths().root))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "apiVersion: v1\nkind: Config\ncurrent-context: dev\nclusters:\n- name: dev-cluster\n  cluster:\n    server: https://dev.example.invalid:6443\nusers:\n- name: dev-user\n  user:\n    token: test-token-placeholder\ncontexts:\n- name: dev\n  context:\n    cluster: dev-cluster\n    user: dev-user\n    namespace: development\n";

    #[test]
    fn saves_and_lists_kubeconfig_privately() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("state");
        let (path, contexts) = save_kubeconfig_to(&root, SAMPLE).expect("save");
        assert!(path.starts_with(root.join("kubeconfigs")));
        assert_eq!(contexts.len(), 1);
        assert_eq!(contexts[0].name, "dev");
        assert!(contexts[0].current);
        assert_eq!(contexts[0].namespace.as_deref(), Some("development"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).expect("meta").permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        // Invalid file in the dir is skipped by the saved list.
        fs::write(root.join("kubeconfigs").join("broken.yaml"), "not: [valid")
            .expect("write broken");
        let saved = saved_kubeconfigs_in(&root);
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0]["path"], json!(path.display().to_string()));
        assert_eq!(saved[0]["contexts"][0]["name"], json!("dev"));
        // Context listing never includes credentials.
        assert!(!saved[0].to_string().contains("test-token-placeholder"));
    }

    #[test]
    fn rejects_invalid_kubeconfigs_without_leaving_files() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("state");
        let err = save_kubeconfig_to(&root, "").expect_err("empty rejected");
        assert_eq!(err.reason(), "InvalidArgument");
        let err = save_kubeconfig_to(&root, "not: [valid").expect_err("bad yaml rejected");
        assert_eq!(err.reason(), "InvalidArgument");
        let err = save_kubeconfig_to(&root, "apiVersion: v1\nkind: Config\ncontexts: []\n")
            .expect_err("no contexts rejected");
        assert_eq!(err.reason(), "InvalidArgument");
        let entries: Vec<_> = fs::read_dir(root.join("kubeconfigs"))
            .map(|dir| dir.flatten().collect())
            .unwrap_or_default();
        assert!(entries.is_empty(), "failed saves must remove temp files");
        assert!(saved_kubeconfigs_in(&root).is_empty());
    }
}
