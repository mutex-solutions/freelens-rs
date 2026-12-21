//! themes: built-in palettes plus Kubernetes-shaped custom theme YAML.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::Path;

use freelens_core::{CoreError, write_private_file};
use serde_json::{Map, Value, json};

use crate::commands::{ApiError, ApiResult, util};

/// Color keys every theme object exposes, in canonical order.
pub(crate) const COLOR_KEYS: [&str; 16] = [
    "background",
    "foreground",
    "accent",
    "muted",
    "border",
    "sidebar",
    "panel",
    "danger",
    "success",
    "warning",
    "info",
    "selection",
    "editor_bg",
    "editor_fg",
    "terminal_bg",
    "terminal_fg",
];

const MAX_THEME_FILE_BYTES: u64 = 256 * 1024;

const FREELENS_COLORS: [&str; 16] = [
    "#101214", "#e6edf3", "#3d90ce", "#8b949e", "#2a2f3a", "#0b0d10", "#161a20", "#e5534b",
    "#3fb950", "#d29922", "#58a6ff", "#1f6feb", "#0d1117", "#e6edf3", "#0b0f14", "#d6e2f0",
];
const AYU_COLORS: [&str; 16] = [
    "#0b0e14", "#bfbdb6", "#e6b450", "#565b66", "#1c212b", "#0d1017", "#131721", "#f26d6d",
    "#aad94c", "#ffb454", "#59c2ff", "#273747", "#0b0e14", "#bfbdb6", "#0b0e14", "#bfbdb6",
];
const AYU_MIRAGE_COLORS: [&str; 16] = [
    "#1f2430", "#cccac2", "#ffcc66", "#707a8c", "#2d3441", "#1a1f29", "#242936", "#f28779",
    "#d5ff80", "#ffd173", "#73d0ff", "#33415e", "#1f2430", "#cccac2", "#1a1f29", "#cccac2",
];
const DRACULA_COLORS: [&str; 16] = [
    "#282a36", "#f8f8f2", "#bd93f9", "#6272a4", "#44475a", "#21222c", "#343746", "#ff5555",
    "#50fa7b", "#f1fa8c", "#8be9fd", "#44475a", "#282a36", "#f8f8f2", "#1e1f29", "#f8f8f2",
];
const GRAPHITE_COLORS: [&str; 16] = [
    "#1c1c1c", "#d4d4d4", "#6ea8fe", "#8a8a8a", "#333333", "#151515", "#242424", "#ef5350",
    "#66bb6a", "#ffca28", "#42a5f5", "#3a3a3a", "#181818", "#d4d4d4", "#121212", "#d4d4d4",
];
const CATPPUCCIN_COLORS: [&str; 16] = [
    "#1e1e2e", "#cdd6f4", "#cba6f7", "#7f849c", "#45475a", "#181825", "#313244", "#f38ba8",
    "#a6e3a1", "#f9e2af", "#89b4fa", "#585b70", "#1e1e2e", "#cdd6f4", "#11111b", "#cdd6f4",
];
const SOLARIZED_COLORS: [&str; 16] = [
    "#fdf6e3", "#657b83", "#268bd2", "#93a1a1", "#eee8d5", "#eee8d5", "#f5efdb", "#dc322f",
    "#859900", "#b58900", "#2aa198", "#e4ddc8", "#fdf6e3", "#657b83", "#002b36", "#839496",
];
const HIGH_CONTRAST_COLORS: [&str; 16] = [
    "#000000", "#ffffff", "#00e5ff", "#c0c0c0", "#ffffff", "#000000", "#0a0a0a", "#ff4d4d",
    "#00ff6a", "#ffd400", "#40c4ff", "#333333", "#000000", "#ffffff", "#000000", "#ffffff",
];

const BUILTIN_NAMES: [&str; 8] = [
    "freelens",
    "ayu",
    "ayu-mirage",
    "dracula",
    "graphite",
    "catppuccin",
    "solarized",
    "high-contrast",
];

fn palette(values: &[&str; 16]) -> BTreeMap<String, String> {
    COLOR_KEYS
        .iter()
        .zip(values.iter())
        .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
        .collect()
}

fn theme_value(name: &str, title: &str, dark: bool, colors: BTreeMap<String, String>) -> Value {
    json!({
        "name": name,
        "title": title,
        "dark": dark,
        "colors": colors,
    })
}

fn builtin_specs() -> [(
    &'static str,
    &'static str,
    bool,
    &'static [&'static str; 16],
); 8] {
    [
        ("freelens", "Freelens", true, &FREELENS_COLORS),
        ("ayu", "Ayu Dark", true, &AYU_COLORS),
        ("ayu-mirage", "Ayu Mirage", true, &AYU_MIRAGE_COLORS),
        ("dracula", "Dracula", true, &DRACULA_COLORS),
        ("graphite", "Graphite", true, &GRAPHITE_COLORS),
        ("catppuccin", "Catppuccin Mocha", true, &CATPPUCCIN_COLORS),
        ("solarized", "Solarized Light", false, &SOLARIZED_COLORS),
        (
            "high-contrast",
            "High Contrast",
            true,
            &HIGH_CONTRAST_COLORS,
        ),
    ]
}

pub(crate) fn builtin_themes() -> Vec<Value> {
    builtin_specs()
        .iter()
        .map(|(name, title, dark, colors)| theme_value(name, title, *dark, palette(colors)))
        .collect()
}

pub(crate) fn is_builtin_theme(name: &str) -> bool {
    BUILTIN_NAMES.contains(&name)
}

pub(crate) fn themes_dir() -> std::path::PathBuf {
    util::config_root().join("themes")
}

fn base_palette(dark: bool) -> BTreeMap<String, String> {
    let values = if dark {
        &FREELENS_COLORS
    } else {
        &SOLARIZED_COLORS
    };
    palette(values)
}

fn title_from_name(name: &str) -> String {
    let title = name
        .split(['-', '_'])
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ");
    if title.is_empty() {
        name.to_string()
    } else {
        title
    }
}

/// Parse and validate a Kubernetes-shaped Theme YAML document into the public
/// theme shape `{name, title, dark, colors}`.
///
/// Accepted spec shapes:
/// - `spec: {title?, dark: true|false, colors: {<color keys>}}`
/// - `spec: {title?, dark: {<color keys>}}`
/// - `spec: {title?, light: {<color keys>}}`
///
/// Missing color keys are filled from the dark (freelens) or light (solarized)
/// base palette so every returned theme carries all color keys.
pub(crate) fn parse_theme_yaml(yaml: &str) -> Result<Value, ApiError> {
    let doc: Value = serde_yaml_ng::from_str(yaml).map_err(CoreError::from)?;
    let root = doc
        .as_object()
        .ok_or_else(|| util::invalid_argument("theme YAML must be a mapping"))?;

    let api_version = root.get("apiVersion").and_then(Value::as_str).unwrap_or("");
    if api_version != "freelens.app/v1" {
        return Err(util::invalid_argument(
            "theme apiVersion must be \"freelens.app/v1\"",
        ));
    }
    if root.get("kind").and_then(Value::as_str) != Some("Theme") {
        return Err(util::invalid_argument("theme kind must be \"Theme\""));
    }

    let metadata = root
        .get("metadata")
        .and_then(Value::as_object)
        .ok_or_else(|| util::invalid_argument("theme metadata must be a mapping"))?;
    let name = metadata
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    util::validate_safe_name(name, "theme name", 64)?;

    let spec = root
        .get("spec")
        .and_then(Value::as_object)
        .ok_or_else(|| util::invalid_argument("theme spec must be a mapping"))?;

    let title = spec
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .map(str::to_string)
        .or_else(|| {
            metadata
                .get("annotations")
                .and_then(Value::as_object)
                .and_then(|annotations| annotations.get("freelens.app/title"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|title| !title.is_empty())
                .map(str::to_string)
        })
        .unwrap_or_else(|| title_from_name(name));

    let (dark, colors_map): (bool, &Map<String, Value>) = match spec.get("dark") {
        Some(Value::Object(map)) => (true, map),
        Some(Value::Bool(dark)) => {
            let map = spec
                .get("colors")
                .and_then(Value::as_object)
                .or_else(|| {
                    if *dark {
                        None
                    } else {
                        spec.get("light").and_then(Value::as_object)
                    }
                })
                .ok_or_else(|| {
                    util::invalid_argument(
                        "theme spec.colors is required when spec.dark is a boolean",
                    )
                })?;
            (*dark, map)
        }
        Some(Value::Null) | None => {
            if let Some(map) = spec.get("colors").and_then(Value::as_object) {
                (true, map)
            } else if let Some(map) = spec.get("dark").and_then(Value::as_object) {
                (true, map)
            } else if let Some(map) = spec.get("light").and_then(Value::as_object) {
                (false, map)
            } else {
                return Err(util::invalid_argument(
                    "theme spec.colors (or spec.dark/spec.light color map) is required",
                ));
            }
        }
        Some(_) => {
            return Err(util::invalid_argument(
                "theme spec.dark must be a boolean or a color map",
            ));
        }
    };

    let mut colors = base_palette(dark);
    let mut recognized = 0usize;
    for (key, value) in colors_map {
        if !COLOR_KEYS.contains(&key.as_str()) {
            continue;
        }
        let Some(text) = value.as_str() else {
            return Err(util::invalid_argument(format!(
                "theme color {key:?} must be a string"
            )));
        };
        let text = text.trim();
        if text.is_empty()
            || text.len() > 128
            || text.chars().any(|c| c.is_control() || c.is_whitespace())
        {
            return Err(util::invalid_argument(format!(
                "theme color {key:?} is not a valid color value"
            )));
        }
        colors.insert(key.clone(), text.to_string());
        recognized += 1;
    }
    if recognized == 0 {
        return Err(util::invalid_argument(
            "theme colors map must include at least one known color key",
        ));
    }

    Ok(theme_value(name, &title, dark, colors))
}

pub(crate) fn canonical_theme_yaml(theme: &Value) -> Result<String, ApiError> {
    let doc = json!({
        "apiVersion": "freelens.app/v1",
        "kind": "Theme",
        "metadata": {
            "name": theme.get("name").cloned().unwrap_or(Value::Null),
        },
        "spec": {
            "title": theme.get("title").cloned().unwrap_or(Value::Null),
            "dark": theme.get("dark").cloned().unwrap_or(Value::Null),
            "colors": theme.get("colors").cloned().unwrap_or(Value::Null),
        },
    });
    serde_yaml_ng::to_string(&doc).map_err(|err| ApiError::from(CoreError::from(err)))
}

pub(crate) fn list_themes_in(dir: &Path) -> Vec<Value> {
    let mut themes = builtin_themes();
    let Ok(entries) = fs::read_dir(dir) else {
        return themes;
    };
    let mut seen: HashSet<String> = BUILTIN_NAMES.iter().map(|n| (*n).to_string()).collect();
    let mut custom = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
            continue;
        };
        if !matches!(ext.to_ascii_lowercase().as_str(), "yaml" | "yml") {
            continue;
        }
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_file() || file_type.is_symlink() {
            continue;
        }
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        if metadata.len() > MAX_THEME_FILE_BYTES {
            eprintln!(
                "freelens-desktop: skipping theme file {}: exceeds {MAX_THEME_FILE_BYTES} bytes",
                path.display()
            );
            continue;
        }
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(err) => {
                eprintln!(
                    "freelens-desktop: skipping theme file {}: {err}",
                    path.display()
                );
                continue;
            }
        };
        match parse_theme_yaml(&text) {
            Ok(theme) => {
                let name = theme
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                if !seen.insert(name.clone()) {
                    eprintln!(
                        "freelens-desktop: skipping duplicate theme {name:?} in {}",
                        path.display()
                    );
                    continue;
                }
                custom.push(theme);
            }
            Err(err) => {
                eprintln!(
                    "freelens-desktop: skipping invalid theme file {}: {}",
                    path.display(),
                    err.message
                );
            }
        }
    }
    custom.sort_by(|a, b| {
        a.get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .cmp(b.get("name").and_then(Value::as_str).unwrap_or(""))
    });
    themes.extend(custom);
    themes
}

pub(crate) fn save_theme_in(dir: &Path, yaml: &str) -> ApiResult<Value> {
    let theme = parse_theme_yaml(yaml)?;
    let name = theme
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if is_builtin_theme(&name) {
        return Err(util::invalid_argument(format!(
            "theme {name:?} is built in and cannot be overwritten"
        )));
    }
    let canonical = canonical_theme_yaml(&theme)?;
    let path = dir.join(format!("{name}.yaml"));
    write_private_file(&path, canonical.as_bytes())?;
    // A saved theme replaces an older .yml file with the same name.
    let alternative = dir.join(format!("{name}.yml"));
    if let Ok(metadata) = fs::symlink_metadata(&alternative)
        && metadata.is_file()
        && !metadata.file_type().is_symlink()
    {
        let _ = fs::remove_file(&alternative);
    }
    Ok(theme)
}

pub(crate) fn delete_theme_in(dir: &Path, name: &str) -> ApiResult<Value> {
    let trimmed = name.trim();
    util::validate_safe_name(trimmed, "theme name", 64)?;
    if is_builtin_theme(trimmed) {
        return Err(util::invalid_argument(format!(
            "cannot delete built-in theme {trimmed:?}"
        )));
    }
    let mut removed = false;
    for ext in ["yaml", "yml"] {
        let path = dir.join(format!("{trimmed}.{ext}"));
        match fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.is_file() && !metadata.file_type().is_symlink() => {
                fs::remove_file(&path)?;
                removed = true;
            }
            Ok(_) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(CoreError::Io(err).into()),
        }
    }
    if !removed {
        return Err(util::not_found(format!("theme {trimmed:?}")));
    }
    Ok(json!({ "name": trimmed, "deleted": true }))
}

/// List the 8 built-in themes plus valid custom YAML themes.
#[tauri::command]
pub fn themes_list() -> ApiResult<Vec<Value>> {
    Ok(list_themes_in(&themes_dir()))
}

/// Parse, validate and store a custom theme as canonical private YAML.
#[tauri::command]
pub fn theme_save(yaml: String) -> ApiResult<Value> {
    save_theme_in(&themes_dir(), &yaml)
}

/// Delete a custom theme file; built-in theme names are rejected.
#[tauri::command]
pub fn theme_delete(name: String) -> ApiResult<Value> {
    delete_theme_in(&themes_dir(), &name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_yaml(name: &str, body: &str) -> String {
        format!(
            "apiVersion: freelens.app/v1\nkind: Theme\nmetadata:\n  name: {name}\nspec:\n{body}"
        )
    }

    #[test]
    fn builtin_themes_have_expected_names_and_colors() {
        let themes = builtin_themes();
        assert_eq!(themes.len(), 8);
        let names: Vec<&str> = themes
            .iter()
            .map(|t| t["name"].as_str().expect("name"))
            .collect();
        assert_eq!(names, BUILTIN_NAMES.to_vec());
        for theme in &themes {
            let colors = theme["colors"].as_object().expect("colors object");
            assert_eq!(colors.len(), COLOR_KEYS.len(), "colors for {theme}");
            for key in COLOR_KEYS {
                let value = colors.get(key).and_then(Value::as_str).unwrap_or("");
                assert!(value.starts_with('#'), "{key} must be a hex color");
            }
            assert!(theme["title"].as_str().is_some_and(|t| !t.is_empty()));
            assert!(theme["dark"].is_boolean());
        }
    }

    #[test]
    fn parses_supported_custom_theme_shapes() {
        let with_colors = sample_yaml(
            "my-theme",
            "  title: My Theme\n  dark: true\n  colors:\n    accent: \"#ff00aa\"\n",
        );
        let theme = parse_theme_yaml(&with_colors).expect("parse colors shape");
        assert_eq!(theme["name"], json!("my-theme"));
        assert_eq!(theme["title"], json!("My Theme"));
        assert_eq!(theme["dark"], json!(true));
        assert_eq!(theme["colors"]["accent"], json!("#ff00aa"));
        // Missing keys are filled from the base palette.
        assert_eq!(theme["colors"]["background"], json!("#101214"));
        assert_eq!(theme["colors"].as_object().map(Map::len), Some(16));

        let dark_map = sample_yaml(
            "dark-map",
            "  dark:\n    background: \"#010203\"\n    foreground: \"#fafafa\"\n",
        );
        let theme = parse_theme_yaml(&dark_map).expect("parse dark map shape");
        assert_eq!(theme["dark"], json!(true));
        assert_eq!(theme["colors"]["background"], json!("#010203"));
        assert_eq!(theme["colors"]["foreground"], json!("#fafafa"));
        assert_eq!(theme["title"], json!("Dark Map"));

        let light_map = sample_yaml("light-map", "  light:\n    background: \"#ffffff\"\n");
        let theme = parse_theme_yaml(&light_map).expect("parse light map shape");
        assert_eq!(theme["dark"], json!(false));
        assert_eq!(theme["colors"]["background"], json!("#ffffff"));

        let light_bool = sample_yaml(
            "solar-copy",
            "  dark: false\n  colors:\n    accent: \"#123456\"\n",
        );
        let theme = parse_theme_yaml(&light_bool).expect("parse light bool shape");
        assert_eq!(theme["dark"], json!(false));
        assert_eq!(theme["colors"]["accent"], json!("#123456"));
        // Light base palette is solarized, not freelens.
        assert_eq!(theme["colors"]["background"], json!("#fdf6e3"));
    }

    #[test]
    fn rejects_invalid_theme_documents() {
        let missing_api =
            "kind: Theme\nmetadata:\n  name: x\nspec:\n  dark:\n    accent: \"#fff\"\n";
        assert!(parse_theme_yaml(missing_api).is_err());

        let wrong_kind = "apiVersion: freelens.app/v1\nkind: NotTheme\nmetadata:\n  name: x\nspec:\n  dark:\n    accent: \"#fff\"\n";
        assert!(parse_theme_yaml(wrong_kind).is_err());

        let bad_name = sample_yaml("../evil", "  dark:\n    accent: \"#fff\"\n");
        assert!(parse_theme_yaml(&bad_name).is_err());

        let no_colors = sample_yaml("empty-colors", "  title: Empty\n");
        assert!(parse_theme_yaml(&no_colors).is_err());

        let bad_color_type = sample_yaml("bad-color", "  dark:\n    accent: 123\n");
        assert!(parse_theme_yaml(&bad_color_type).is_err());

        let unknown_only = sample_yaml("unknown", "  dark:\n    not_a_color: \"#fff\"\n");
        assert!(parse_theme_yaml(&unknown_only).is_err());

        assert!(parse_theme_yaml("not: [valid: yaml").is_err());
    }

    #[test]
    fn save_list_and_delete_custom_themes_in_temp_dir() {
        let dir = tempfile::tempdir().expect("tempdir");
        let themes_dir = dir.path().join("themes");
        let yaml = sample_yaml(
            "custom-one",
            "  title: Custom One\n  dark: true\n  colors:\n    accent: \"#00ff00\"\n",
        );
        let saved = save_theme_in(&themes_dir, &yaml).expect("save theme");
        assert_eq!(saved["name"], json!("custom-one"));

        let file = themes_dir.join("custom-one.yaml");
        let canonical = fs::read_to_string(&file).expect("read canonical theme");
        assert!(canonical.contains("apiVersion: freelens.app/v1"));
        assert!(canonical.contains("kind: Theme"));
        // Canonical YAML round-trips.
        let reparsed = parse_theme_yaml(&canonical).expect("canonical reparses");
        assert_eq!(reparsed["colors"]["accent"], json!("#00ff00"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&file).expect("meta").permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        // Bad theme files are skipped with a warning, not fatal.
        fs::write(themes_dir.join("broken.yaml"), "kind: nope\n").expect("write bad theme");
        let listed = list_themes_in(&themes_dir);
        assert_eq!(listed.len(), 9);
        assert!(listed.iter().any(|t| t["name"] == json!("custom-one")));

        let err = save_theme_in(
            &themes_dir,
            &sample_yaml("freelens", "  dark:\n    accent: \"#fff\"\n"),
        )
        .expect_err("built-in overwrite rejected");
        assert_eq!(err.reason, "InvalidArgument");

        let err = delete_theme_in(&themes_dir, "freelens").expect_err("built-in delete rejected");
        assert_eq!(err.reason, "InvalidArgument");

        let deleted = delete_theme_in(&themes_dir, "custom-one").expect("delete custom");
        assert_eq!(deleted["deleted"], json!(true));
        assert!(!file.exists());
        assert_eq!(list_themes_in(&themes_dir).len(), 8);

        let err = delete_theme_in(&themes_dir, "custom-one").expect_err("missing theme");
        assert_eq!(err.reason, "NotFound");

        let err = delete_theme_in(&themes_dir, "../escape").expect_err("traversal rejected");
        assert_eq!(err.reason, "InvalidArgument");
    }
}
