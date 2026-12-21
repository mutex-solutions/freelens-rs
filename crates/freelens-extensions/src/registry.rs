//! On-disk extension registry, verified installation and sandboxed UI delivery.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use freelens_core::write_private_file;

use crate::error::ExtensionError;
use crate::manifest::{
    EXTENSION_MANIFEST_FILE, ExtensionManifest, MAX_UI_HTML_BYTES, Permission,
    validate_extension_name, validate_manifest,
};
use crate::util::{
    default_data_root, ensure_private_dir, read_regular_file, remove_path_any, restrict_dir,
    sha256_hex, validate_relative_path, write_private_file_bytes,
};

/// Locked-down Content-Security-Policy injected into extension UI HTML.
pub const UI_HTML_CSP: &str = "default-src 'none'; script-src 'unsafe-inline'; \
style-src 'unsafe-inline'; img-src data: blob:; font-src data:; connect-src 'none'; \
media-src data:";

const REGISTRY_FILE: &str = "registry.json";

/// Public view of an installed extension.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledExtension {
    pub name: String,
    pub version: String,
    pub description: String,
    pub permissions: Vec<Permission>,
    pub enabled: bool,
    pub path: PathBuf,
    pub has_ui: bool,
    pub has_wasm: bool,
    pub signature_present: bool,
    pub checksum_ok: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct RegistryState {
    #[serde(default)]
    enabled: BTreeMap<String, bool>,
}

/// Extension directory registry with persisted enabled/disabled state.
#[derive(Debug, Clone)]
pub struct ExtensionRegistry {
    root: PathBuf,
}

impl Default for ExtensionRegistry {
    fn default() -> Self {
        Self::new(default_data_root("FREELENS_EXTENSIONS_DIR", "extensions"))
    }
}

impl ExtensionRegistry {
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    fn registry_path(&self) -> PathBuf {
        self.root.join(REGISTRY_FILE)
    }

    fn ensure_root(&self) -> Result<(), ExtensionError> {
        ensure_private_dir(&self.root)
    }

    fn load_registry(&self) -> Result<RegistryState, ExtensionError> {
        let path = self.registry_path();
        match fs::symlink_metadata(&path) {
            Ok(metadata) => {
                if metadata.file_type().is_symlink() {
                    return Err(ExtensionError::UnsafePath(
                        "registry.json must not be a symlink".to_string(),
                    ));
                }
                let bytes = fs::read(&path)?;
                serde_json::from_slice(&bytes)
                    .map_err(|err| ExtensionError::Message(format!("invalid registry.json: {err}")))
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(RegistryState::default()),
            Err(err) => Err(ExtensionError::Io(err)),
        }
    }

    fn save_registry(&self, state: &RegistryState) -> Result<(), ExtensionError> {
        self.ensure_root()?;
        let bytes = serde_json::to_vec_pretty(state)?;
        write_private_file(&self.registry_path(), &bytes).map_err(ExtensionError::Core)
    }

    fn is_enabled(&self, name: &str) -> Result<bool, ExtensionError> {
        let state = self.load_registry()?;
        Ok(state.enabled.get(name).copied().unwrap_or(false))
    }

    fn extension_dir(&self, name: &str) -> Result<PathBuf, ExtensionError> {
        validate_extension_name(name)?;
        Ok(self.root.join(name))
    }

    /// Validate and atomically install (or replace) an extension directory.
    pub fn install_from_dir(&self, src: &Path) -> Result<InstalledExtension, ExtensionError> {
        let src_metadata = fs::metadata(src).map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                ExtensionError::NotFound(format!("source directory {} not found", src.display()))
            } else {
                ExtensionError::Io(err)
            }
        })?;
        if !src_metadata.is_dir() {
            return Err(ExtensionError::Message(format!(
                "source path {} is not a directory",
                src.display()
            )));
        }

        let manifest_rel = PathBuf::from(EXTENSION_MANIFEST_FILE);
        let manifest_bytes = read_regular_file(src, &manifest_rel, "manifest", None)?;
        let manifest: ExtensionManifest =
            serde_json::from_slice(&manifest_bytes).map_err(|err| {
                ExtensionError::InvalidManifest(format!("{EXTENSION_MANIFEST_FILE}: {err}"))
            })?;
        validate_manifest(&manifest)?;

        let mut files: BTreeMap<PathBuf, Vec<u8>> = BTreeMap::new();
        files.insert(manifest_rel.clone(), manifest_bytes.clone());
        for (rel_str, expected) in &manifest.checksums {
            let rel = validate_relative_path(rel_str, "checksum")?;
            let bytes = if rel == manifest_rel {
                manifest_bytes.clone()
            } else {
                let max = if manifest.ui.as_deref() == Some(rel_str.as_str()) {
                    Some(MAX_UI_HTML_BYTES)
                } else {
                    None
                };
                read_regular_file(src, &rel, "checksummed file", max)?
            };
            if manifest.ui.as_deref() == Some(rel_str.as_str()) && bytes.len() > MAX_UI_HTML_BYTES {
                return Err(ExtensionError::TooLarge(format!(
                    "ui file {rel_str:?} exceeds the {MAX_UI_HTML_BYTES}-byte limit"
                )));
            }
            let actual = sha256_hex(&bytes);
            if !actual.eq_ignore_ascii_case(expected) {
                return Err(ExtensionError::ChecksumMismatch(
                    rel_str.clone(),
                    expected.clone(),
                    actual,
                ));
            }
            files.insert(rel, bytes);
        }

        self.ensure_root()?;
        let target = self.root.join(&manifest.name);
        let nonce = uuid::Uuid::new_v4().simple().to_string();
        let staging = self
            .root
            .join(format!(".install-{}-{nonce}", manifest.name));
        let backup = self.root.join(format!(".backup-{}-{nonce}", manifest.name));

        let staged = (|| -> Result<(), ExtensionError> {
            fs::create_dir(&staging)?;
            restrict_dir(&staging)?;
            for (rel, bytes) in &files {
                let dest = staging.join(rel);
                if let Some(parent) = dest.parent() {
                    fs::create_dir_all(parent)?;
                    restrict_dir(parent)?;
                }
                write_private_file_bytes(&dest, bytes)?;
            }
            Ok(())
        })();
        if let Err(err) = staged {
            let _ = remove_path_any(&staging);
            return Err(err);
        }

        let had_existing = fs::symlink_metadata(&target).is_ok();
        if had_existing {
            fs::rename(&target, &backup).map_err(|err| {
                let _ = remove_path_any(&staging);
                ExtensionError::Io(err)
            })?;
        }
        if let Err(err) = fs::rename(&staging, &target) {
            let _ = remove_path_any(&staging);
            if had_existing {
                let _ = fs::rename(&backup, &target);
            }
            return Err(ExtensionError::Io(err));
        }

        let registry_result = (|| -> Result<(), ExtensionError> {
            let mut state = self.load_registry()?;
            state.enabled.insert(manifest.name.clone(), true);
            self.save_registry(&state)
        })();
        if let Err(err) = registry_result {
            let _ = remove_path_any(&target);
            if had_existing {
                let _ = fs::rename(&backup, &target);
            }
            return Err(err);
        }
        if had_existing {
            let _ = remove_path_any(&backup);
        }

        Ok(InstalledExtension {
            name: manifest.name,
            version: manifest.version,
            description: manifest.description,
            permissions: manifest.permissions,
            enabled: true,
            path: target,
            has_ui: manifest.ui.is_some(),
            has_wasm: manifest.wasm.is_some(),
            signature_present: manifest.signature.is_some(),
            checksum_ok: true,
        })
    }

    /// List installed extensions sorted by name.
    pub fn list(&self) -> Result<Vec<InstalledExtension>, ExtensionError> {
        let entries = match fs::read_dir(&self.root) {
            Ok(entries) => entries,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => return Err(ExtensionError::Io(err)),
        };
        let state = self.load_registry()?;
        let mut extensions = Vec::new();
        for entry in entries {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            if name.starts_with('.') || name == REGISTRY_FILE {
                continue;
            }
            let file_type = match entry.file_type() {
                Ok(file_type) => file_type,
                Err(_) => continue,
            };
            if !file_type.is_dir() {
                continue;
            }
            let dir = entry.path();
            let manifest = match read_manifest_file(&dir) {
                Ok(manifest) => manifest,
                Err(err) => {
                    tracing::warn!(extension = name, %err, "skipping invalid extension directory");
                    continue;
                }
            };
            if manifest.name != name {
                tracing::warn!(
                    directory = name,
                    manifest = %manifest.name,
                    "skipping extension directory whose manifest name does not match"
                );
                continue;
            }
            let checksum_ok = checksums_ok(&dir, &manifest);
            extensions.push(installed_from_manifest(
                dir,
                manifest,
                state.enabled.get(name).copied().unwrap_or(false),
                checksum_ok,
            ));
        }
        extensions.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(extensions)
    }

    /// Fetch one installed extension by name.
    pub fn get(&self, name: &str) -> Result<InstalledExtension, ExtensionError> {
        let dir = self.extension_dir(name)?;
        let manifest = read_manifest_file(&dir)?;
        if manifest.name != name {
            return Err(ExtensionError::InvalidManifest(format!(
                "manifest name {:?} does not match directory {name:?}",
                manifest.name
            )));
        }
        let enabled = self.is_enabled(name)?;
        let checksum_ok = checksums_ok(&dir, &manifest);
        Ok(installed_from_manifest(dir, manifest, enabled, checksum_ok))
    }

    /// Persist the enabled/disabled flag for an installed extension.
    pub fn set_enabled(&self, name: &str, enabled: bool) -> Result<(), ExtensionError> {
        let dir = self.extension_dir(name)?;
        let manifest = read_manifest_file(&dir)?;
        if manifest.name != name {
            return Err(ExtensionError::InvalidManifest(format!(
                "manifest name {:?} does not match directory {name:?}",
                manifest.name
            )));
        }
        let mut state = self.load_registry()?;
        state.enabled.insert(name.to_string(), enabled);
        self.save_registry(&state)
    }

    /// Remove an installed extension directory and its persisted enabled state.
    pub fn remove(&self, name: &str) -> Result<(), ExtensionError> {
        let target = self.extension_dir(name)?;
        match fs::symlink_metadata(&target) {
            Ok(_) => remove_path_any(&target)?,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Err(ExtensionError::NotFound(format!("extension {name:?}")));
            }
            Err(err) => return Err(ExtensionError::Io(err)),
        }
        let mut state = self.load_registry()?;
        state.enabled.remove(name);
        self.save_registry(&state)
    }

    /// Return UI HTML with a locked-down CSP meta tag injected (and existing CSP
    /// meta tags removed), after requiring the extension to be enabled and the
    /// UI file checksum to match.
    pub fn read_ui_html(&self, name: &str) -> Result<String, ExtensionError> {
        let dir = self.extension_dir(name)?;
        let manifest = read_manifest_file(&dir)?;
        if manifest.name != name {
            return Err(ExtensionError::InvalidManifest(format!(
                "manifest name {:?} does not match directory {name:?}",
                manifest.name
            )));
        }
        if !self.is_enabled(name)? {
            return Err(ExtensionError::Disabled(name.to_string()));
        }
        let ui = manifest.ui.as_deref().ok_or_else(|| {
            ExtensionError::Message(format!("extension {name:?} has no ui configured"))
        })?;
        let rel = validate_relative_path(ui, "ui")?;
        let expected = manifest
            .checksums
            .get(ui)
            .ok_or_else(|| ExtensionError::MissingChecksum(ui.to_string()))?;
        let bytes = read_regular_file(&dir, &rel, "ui", Some(MAX_UI_HTML_BYTES))?;
        let actual = sha256_hex(&bytes);
        if !actual.eq_ignore_ascii_case(expected) {
            return Err(ExtensionError::ChecksumMismatch(
                ui.to_string(),
                expected.clone(),
                actual,
            ));
        }
        let html = String::from_utf8(bytes)
            .map_err(|_| ExtensionError::Message(format!("ui file {ui:?} is not valid UTF-8")))?;
        Ok(inject_ui_csp(&html))
    }

    /// Return the verified path of the extension's WASM module.
    pub fn wasm_path(&self, name: &str) -> Result<PathBuf, ExtensionError> {
        let dir = self.extension_dir(name)?;
        let manifest = read_manifest_file(&dir)?;
        if manifest.name != name {
            return Err(ExtensionError::InvalidManifest(format!(
                "manifest name {:?} does not match directory {name:?}",
                manifest.name
            )));
        }
        if !self.is_enabled(name)? {
            return Err(ExtensionError::Disabled(name.to_string()));
        }
        let wasm = manifest.wasm.as_deref().ok_or_else(|| {
            ExtensionError::Message(format!("extension {name:?} has no wasm configured"))
        })?;
        let rel = validate_relative_path(wasm, "wasm")?;
        let expected = manifest
            .checksums
            .get(wasm)
            .ok_or_else(|| ExtensionError::MissingChecksum(wasm.to_string()))?;
        let bytes = read_regular_file(&dir, &rel, "wasm", None)?;
        let actual = sha256_hex(&bytes);
        if !actual.eq_ignore_ascii_case(expected) {
            return Err(ExtensionError::ChecksumMismatch(
                wasm.to_string(),
                expected.clone(),
                actual,
            ));
        }
        Ok(dir.join(rel))
    }
}

fn installed_from_manifest(
    path: PathBuf,
    manifest: ExtensionManifest,
    enabled: bool,
    checksum_ok: bool,
) -> InstalledExtension {
    InstalledExtension {
        name: manifest.name,
        version: manifest.version,
        description: manifest.description,
        permissions: manifest.permissions,
        enabled,
        path,
        has_ui: manifest.ui.is_some(),
        has_wasm: manifest.wasm.is_some(),
        signature_present: manifest.signature.is_some(),
        checksum_ok,
    }
}

fn read_manifest_file(dir: &Path) -> Result<ExtensionManifest, ExtensionError> {
    let rel = PathBuf::from(EXTENSION_MANIFEST_FILE);
    let bytes = read_regular_file(dir, &rel, "manifest", None)?;
    let manifest: ExtensionManifest = serde_json::from_slice(&bytes).map_err(|err| {
        ExtensionError::InvalidManifest(format!("{EXTENSION_MANIFEST_FILE}: {err}"))
    })?;
    validate_manifest(&manifest)?;
    Ok(manifest)
}

fn checksums_ok(dir: &Path, manifest: &ExtensionManifest) -> bool {
    if validate_manifest(manifest).is_err() {
        return false;
    }
    for (rel_str, expected) in &manifest.checksums {
        let Ok(rel) = validate_relative_path(rel_str, "checksum") else {
            return false;
        };
        let Ok(bytes) = read_regular_file(dir, &rel, "checksummed file", None) else {
            return false;
        };
        if !sha256_hex(&bytes).eq_ignore_ascii_case(expected) {
            return false;
        }
    }
    true
}

fn find_tag_end(html: &str, start: usize) -> Option<usize> {
    let bytes = html.as_bytes();
    let mut quote: Option<u8> = None;
    let mut index = start;
    while index < bytes.len() {
        let byte = bytes[index];
        match quote {
            Some(active) => {
                if byte == active {
                    quote = None;
                }
            }
            None => {
                if byte == b'\'' || byte == b'"' {
                    quote = Some(byte);
                } else if byte == b'>' {
                    return Some(index + 1);
                }
            }
        }
        index += 1;
    }
    None
}

fn strip_existing_csp_meta(html: &str) -> String {
    let lower = html.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut out = String::with_capacity(html.len());
    let mut last = 0;
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'<' && lower[index..].starts_with("<meta") {
            let after = index + 5;
            let boundary = after < bytes.len()
                && (bytes[after].is_ascii_whitespace()
                    || bytes[after] == b'/'
                    || bytes[after] == b'>');
            if boundary && let Some(end) = find_tag_end(html, index) {
                let tag_lower = &lower[index..end];
                if tag_lower.contains("http-equiv") && tag_lower.contains("content-security-policy")
                {
                    out.push_str(&html[last..index]);
                    last = end;
                    index = end;
                    continue;
                }
            }
        }
        index += 1;
    }
    if last == 0 {
        return html.to_string();
    }
    out.push_str(&html[last..]);
    out
}

fn csp_meta_tag() -> String {
    format!(r#"<meta http-equiv="Content-Security-Policy" content="{UI_HTML_CSP}">"#)
}

fn inject_ui_csp(html: &str) -> String {
    let cleaned = strip_existing_csp_meta(html);
    let meta = csp_meta_tag();
    let lower = cleaned.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut index = 0;
    while index + 5 <= bytes.len() {
        if bytes[index] == b'<' && lower[index..].starts_with("<head") {
            let after = index + 5;
            let boundary = after < bytes.len()
                && (bytes[after].is_ascii_whitespace()
                    || bytes[after] == b'>'
                    || bytes[after] == b'/');
            if boundary && let Some(end) = find_tag_end(&cleaned, index) {
                let mut out = String::with_capacity(cleaned.len() + meta.len() + 1);
                out.push_str(&cleaned[..end]);
                out.push_str(&meta);
                out.push_str(&cleaned[end..]);
                return out;
            }
        }
        index += 1;
    }
    let mut out = String::with_capacity(meta.len() + cleaned.len() + 1);
    out.push_str(&meta);
    out.push('\n');
    out.push_str(&cleaned);
    out
}
