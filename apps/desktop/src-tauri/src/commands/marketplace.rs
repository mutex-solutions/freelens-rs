//! marketplace catalog browsing, installation and signature checks.

use std::path::{Path, PathBuf};

use freelens_core::StatePaths;
use freelens_extensions::{ExtensionRegistry, InstalledExtension, load_catalog};
use serde_json::{Value, json};

use crate::commands::{ApiResult, util};

/// Resolve the marketplace catalog path: explicit arg, then
/// `$FREELENS_MARKETPLACE_CATALOG`, then `$XDG_CONFIG_HOME/freelens/marketplace.json`,
/// then `<state>/marketplace.json`.
pub(crate) fn resolve_marketplace_path(
    explicit: Option<&str>,
    env_override: Option<&str>,
    xdg_config_home: Option<&Path>,
    state_root: &Path,
) -> PathBuf {
    if let Some(path) = explicit.map(str::trim).filter(|path| !path.is_empty()) {
        return PathBuf::from(path);
    }
    if let Some(path) = env_override.map(str::trim).filter(|path| !path.is_empty()) {
        return PathBuf::from(path);
    }
    if let Some(xdg) = xdg_config_home.filter(|path| !path.as_os_str().is_empty()) {
        return xdg.join("freelens").join("marketplace.json");
    }
    state_root.join("marketplace.json")
}

fn marketplace_path(explicit: Option<&str>) -> PathBuf {
    let env_override = std::env::var("FREELENS_MARKETPLACE_CATALOG").ok();
    let xdg = util::env_path("XDG_CONFIG_HOME");
    let state = StatePaths::from_env().root;
    resolve_marketplace_path(explicit, env_override.as_deref(), xdg.as_deref(), &state)
}

/// Load the marketplace catalog from disk; a missing catalog yields an empty
/// list with a note instead of an error.
#[tauri::command]
pub fn marketplace_catalog(path: Option<String>) -> ApiResult<Value> {
    let catalog_path = marketplace_path(path.as_deref());
    let path_string = catalog_path.display().to_string();
    if !catalog_path.exists() {
        return Ok(json!({
            "path": path_string,
            "entries": [],
            "note": format!("marketplace catalog not found at {path_string}"),
        }));
    }
    let catalog = load_catalog(&catalog_path)?;
    let entries = serde_json::to_value(&catalog.entries)?;
    Ok(json!({
        "path": path_string,
        "entries": entries,
    }))
}

/// Install an extension from the marketplace catalog by name.
#[tauri::command]
pub fn marketplace_install(path: Option<String>, name: String) -> ApiResult<InstalledExtension> {
    let name = util::require_non_empty(&name, "name")?;
    let catalog_path = marketplace_path(path.as_deref());
    let installed = ExtensionRegistry::default().install_from_catalog(&catalog_path, &name)?;
    Ok(installed)
}

/// Verify the Ed25519 signature of an installed extension.
#[tauri::command]
pub fn extension_verify(name: String) -> ApiResult<Value> {
    let name = util::require_non_empty(&name, "name")?;
    ExtensionRegistry::default().verify_installed_signature(&name)?;
    Ok(json!({ "name": name, "valid": true }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_marketplace_path_precedence() {
        let state = Path::new("/tmp/state");
        let xdg = Path::new("/xdg");
        assert_eq!(
            resolve_marketplace_path(
                Some("/custom/catalog.json"),
                Some("/env/x.json"),
                Some(xdg),
                state
            ),
            PathBuf::from("/custom/catalog.json")
        );
        assert_eq!(
            resolve_marketplace_path(Some("  "), Some("/env/x.json"), Some(xdg), state),
            PathBuf::from("/env/x.json")
        );
        assert_eq!(
            resolve_marketplace_path(None, Some(""), Some(xdg), state),
            PathBuf::from("/xdg/freelens/marketplace.json")
        );
        assert_eq!(
            resolve_marketplace_path(None, None, None, state),
            PathBuf::from("/tmp/state/marketplace.json")
        );
    }

    #[test]
    fn missing_catalog_returns_empty_entries_with_note() {
        let dir = tempfile::tempdir().expect("tempdir");
        let missing = dir.path().join("missing-marketplace.json");
        let value = marketplace_catalog(Some(missing.display().to_string())).expect("missing ok");
        assert_eq!(value["entries"], json!([]));
        assert_eq!(value["path"], json!(missing.display().to_string()));
        assert!(
            value["note"]
                .as_str()
                .is_some_and(|note| note.contains("not found"))
        );
    }
}
