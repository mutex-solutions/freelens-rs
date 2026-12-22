//! desktop preferences: private JSON file with defaults deep-merged.

use std::fs;
use std::path::{Path, PathBuf};

use freelens_core::{CoreError, StatePaths, write_private_file};
use serde_json::{Value, json};

use crate::commands::{ApiError, ApiResult, util};

/// Default preferences returned when nothing is stored yet.
pub(crate) fn default_preferences() -> Value {
    json!({
        "theme": "freelens",
        "themeVariant": "dark",
        "accentColor": "",
        "zoom": 1.0,
        "editor": {
            "fontFamily": "JetBrains Mono, monospace",
            "fontSize": 13,
            "lineNumbers": true,
            "minimap": false,
            "tabSize": 2,
            "wordWrap": "on"
        },
        "terminal": {
            "shell": "",
            "fontFamily": "JetBrains Mono, monospace",
            "fontSize": 13,
            "copyOnSelect": false
        },
        "logViewer": {
            "timestamps": false,
            "wrapLines": true,
            "maxPods": 10
        },
        "hotbarAutoHide": false,
        "persistentSearch": true,
        "hiddenTableColumns": {},
        "clusterPageMenuOrder": [],
        "syncKubeconfigEntries": [],
        "allowUntrustedCAs": false,
        "httpsProxy": "",
        "ai": {
            "mode": "local",
            "endpoint": "",
            "model": "",
            "allowInsecureHttp": false
        },
        "marketplaceIndexUrl": "",
        "favorites": [],
        "hotbar": [],
        "tabs": []
    })
}

/// Resolve the preferences file: `$FREELENS_STATE_DIR/preferences.json`, else
/// `$XDG_CONFIG_HOME/freelens/preferences.json`, else
/// `$HOME/.config/freelens/preferences.json`.
pub(crate) fn resolve_preferences_path(
    state_dir: Option<&Path>,
    xdg_config_home: Option<&Path>,
    home: Option<&Path>,
    state_root: &Path,
) -> PathBuf {
    if let Some(state_dir) = state_dir.filter(|p| !p.as_os_str().is_empty()) {
        return state_dir.join("preferences.json");
    }
    util::resolve_config_root(xdg_config_home, home, state_root).join("preferences.json")
}

pub(crate) fn preferences_path() -> PathBuf {
    let state_dir = util::env_path("FREELENS_STATE_DIR");
    let xdg = util::env_path("XDG_CONFIG_HOME");
    let home = util::env_path("HOME");
    let state_root = StatePaths::from_env().root;
    resolve_preferences_path(
        state_dir.as_deref(),
        xdg.as_deref(),
        home.as_deref(),
        &state_root,
    )
}

/// Recursively merge JSON objects; non-object values (and arrays) replace.
pub(crate) fn deep_merge(base: &mut Value, patch: &Value) {
    match (base, patch) {
        (Value::Object(base_map), Value::Object(patch_map)) => {
            for (key, value) in patch_map {
                match base_map.get_mut(key) {
                    Some(existing) => deep_merge(existing, value),
                    None => {
                        base_map.insert(key.clone(), value.clone());
                    }
                }
            }
        }
        (base, patch) => {
            *base = patch.clone();
        }
    }
}

/// Legacy preferences stored an `ai.apiKey`; never return or persist it.
fn strip_llm_api_key(value: &mut Value) {
    if let Some(ai) = value.get_mut("ai").and_then(Value::as_object_mut) {
        ai.remove("apiKey");
        ai.remove("api_key");
    }
}

/// Effective preferences: defaults deep-merged with stored values.
pub(crate) fn effective_preferences(stored: &Value) -> Value {
    let mut effective = default_preferences();
    deep_merge(&mut effective, stored);
    strip_llm_api_key(&mut effective);
    effective
}

fn validate_preferences(effective: &Value) -> Result<(), ApiError> {
    if let Some(zoom) = effective.get("zoom") {
        let valid = zoom.as_f64().is_some_and(|z| z.is_finite() && z > 0.0);
        if !valid {
            return Err(util::invalid_argument(
                "zoom must be a finite positive number",
            ));
        }
    }
    for section in ["editor", "terminal"] {
        if let Some(font_size) = effective.get(section).and_then(|s| s.get("fontSize")) {
            let valid = font_size.as_f64().is_some_and(|v| v.is_finite() && v > 0.0);
            if !valid {
                return Err(util::invalid_argument(format!(
                    "{section}.fontSize must be a finite positive number"
                )));
            }
        }
    }
    if let Some(tab_size) = effective.get("editor").and_then(|e| e.get("tabSize")) {
        let valid = tab_size
            .as_f64()
            .is_some_and(|v| v.is_finite() && v.fract() == 0.0 && (1.0..=16.0).contains(&v));
        if !valid {
            return Err(util::invalid_argument(
                "editor.tabSize must be an integer between 1 and 16",
            ));
        }
    }
    if let Some(max_pods) = effective.get("logViewer").and_then(|l| l.get("maxPods")) {
        let valid = max_pods
            .as_f64()
            .is_some_and(|v| v.is_finite() && v.fract() == 0.0 && (1.0..=1000.0).contains(&v));
        if !valid {
            return Err(util::invalid_argument(
                "logViewer.maxPods must be an integer between 1 and 1000",
            ));
        }
    }
    Ok(())
}

fn read_stored(path: &Path) -> Result<Value, ApiError> {
    match fs::read(path) {
        Ok(bytes) => {
            if bytes.iter().all(u8::is_ascii_whitespace) {
                return Ok(json!({}));
            }
            let value: Value = serde_json::from_slice(&bytes)?;
            if !value.is_object() {
                return Err(util::invalid_argument(
                    "preferences file must contain a JSON object",
                ));
            }
            Ok(value)
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(json!({})),
        Err(err) => Err(CoreError::Io(err).into()),
    }
}

pub(crate) fn load_preferences_at(path: &Path) -> Result<Value, ApiError> {
    let stored = read_stored(path)?;
    let effective = effective_preferences(&stored);
    validate_preferences(&effective)?;
    Ok(effective)
}

pub(crate) fn set_preferences_at(path: &Path, patch: &Value) -> Result<Value, ApiError> {
    if !patch.is_object() {
        return Err(util::invalid_argument("preferences must be a JSON object"));
    }
    let mut stored = read_stored(path)?;
    deep_merge(&mut stored, patch);
    strip_llm_api_key(&mut stored);
    let effective = effective_preferences(&stored);
    validate_preferences(&effective)?;
    let bytes = serde_json::to_vec_pretty(&stored)?;
    write_private_file(path, &bytes)?;
    Ok(effective)
}

/// Return effective preferences (defaults merged with stored values).
#[tauri::command]
pub fn preferences_get() -> ApiResult<Value> {
    load_preferences_at(&preferences_path())
}

/// Deep-merge a preferences object into the private file and return the full
/// effective preferences.
#[tauri::command]
pub fn preferences_set(preferences: Value) -> ApiResult<Value> {
    set_preferences_at(&preferences_path(), &preferences)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_cover_contract_fields() {
        let defaults = default_preferences();
        assert_eq!(defaults["theme"], json!("freelens"));
        assert_eq!(defaults["themeVariant"], json!("dark"));
        assert_eq!(defaults["zoom"], json!(1.0));
        assert_eq!(defaults["editor"]["fontSize"], json!(13));
        assert_eq!(defaults["editor"]["wordWrap"], json!("on"));
        assert_eq!(defaults["terminal"]["shell"], json!(""));
        assert_eq!(defaults["logViewer"]["maxPods"], json!(10));
        assert!(defaults["ai"].get("apiKey").is_none());
        assert_eq!(defaults["marketplaceIndexUrl"], json!(""));
        assert!(defaults["favorites"].is_array());
        assert!(defaults["tabs"].is_array());
        assert!(defaults["hiddenTableColumns"].is_object());
    }

    #[test]
    fn resolves_preferences_path_precedence() {
        let state = Path::new("/tmp/state-root");
        assert_eq!(
            resolve_preferences_path(
                Some(Path::new("/tmp/state")),
                Some(Path::new("/xdg")),
                Some(Path::new("/home/u")),
                state
            ),
            PathBuf::from("/tmp/state/preferences.json")
        );
        assert_eq!(
            resolve_preferences_path(
                None,
                Some(Path::new("/xdg")),
                Some(Path::new("/home/u")),
                state
            ),
            PathBuf::from("/xdg/freelens/preferences.json")
        );
        assert_eq!(
            resolve_preferences_path(None, None, Some(Path::new("/home/u")), state),
            PathBuf::from("/home/u/.config/freelens/preferences.json")
        );
    }

    #[test]
    fn deep_merge_keeps_nested_defaults() {
        let mut effective = default_preferences();
        deep_merge(&mut effective, &json!({"editor": {"fontSize": 16}}));
        assert_eq!(effective["editor"]["fontSize"], json!(16));
        assert_eq!(
            effective["editor"]["fontFamily"],
            json!("JetBrains Mono, monospace")
        );
        assert_eq!(effective["editor"]["lineNumbers"], json!(true));

        deep_merge(
            &mut effective,
            &json!({"favorites": [{"kind": "pods", "name": "api"}]}),
        );
        assert_eq!(effective["favorites"].as_array().map(Vec::len), Some(1));
        deep_merge(&mut effective, &json!({"favorites": []}));
        assert_eq!(effective["favorites"].as_array().map(Vec::len), Some(0));
    }

    #[test]
    fn preferences_file_roundtrip_is_private() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("nested").join("preferences.json");
        let initial = load_preferences_at(&path).expect("load defaults");
        assert_eq!(initial["theme"], json!("freelens"));

        let updated = set_preferences_at(
            &path,
            &json!({"theme": "dracula", "editor": {"minimap": true}, "zoom": 1.25}),
        )
        .expect("set preferences");
        assert_eq!(updated["theme"], json!("dracula"));
        assert_eq!(updated["editor"]["minimap"], json!(true));
        assert_eq!(updated["editor"]["fontSize"], json!(13));
        assert_eq!(updated["zoom"], json!(1.25));

        let reloaded = load_preferences_at(&path).expect("reload");
        assert_eq!(reloaded, updated);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).expect("metadata").permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        // Second patch preserves the first.
        let merged =
            set_preferences_at(&path, &json!({"accentColor": "#ff0000"})).expect("second set");
        assert_eq!(merged["theme"], json!("dracula"));
        assert_eq!(merged["accentColor"], json!("#ff0000"));
        assert_eq!(merged["editor"]["minimap"], json!(true));
    }

    #[test]
    fn rejects_invalid_preferences_and_zoom() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("preferences.json");
        let err = set_preferences_at(&path, &json!(["not", "an", "object"]))
            .expect_err("array must be rejected");
        assert_eq!(err.reason, "InvalidArgument");
        let err =
            set_preferences_at(&path, &json!({"zoom": 0})).expect_err("zero zoom must be rejected");
        assert_eq!(err.reason, "InvalidArgument");
        let err = set_preferences_at(&path, &json!({"zoom": "big"}))
            .expect_err("string zoom must be rejected");
        assert_eq!(err.reason, "InvalidArgument");
        assert!(!path.exists());
    }
    #[test]
    fn legacy_ai_api_key_is_never_returned_or_persisted() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("preferences.json");
        fs::write(
            &path,
            serde_json::to_vec(&json!({"ai": {"mode": "openai", "endpoint": "https://x.example/v1", "model": "m", "apiKey": "sk-legacy-secret"}})).unwrap(),
        )
        .unwrap();
        let loaded = load_preferences_at(&path).expect("load");
        assert!(loaded["ai"].get("apiKey").is_none());
        assert!(!loaded.to_string().contains("sk-legacy-secret"));
        let updated =
            set_preferences_at(&path, &json!({"ai": {"apiKey": "sk-new-secret"}})).expect("set");
        assert!(updated["ai"].get("apiKey").is_none());
        let raw = fs::read_to_string(&path).expect("read");
        assert!(!raw.contains("sk-legacy-secret"));
        assert!(!raw.contains("sk-new-secret"));
    }
}
