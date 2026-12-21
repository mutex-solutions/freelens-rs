//! Extension catalog loading, signed installation and trusted-key management.
//!
//! Catalogs may be JSON or YAML. Each entry names a local directory (or local
//! `.tar.gz` archive) relative to the catalog file, or an `http(s)` URL to a
//! `.tar.gz` archive. Remote archives are capped at 10 MiB and extracted into
//! a temporary directory with strict path validation: traversal components,
//! absolute paths, symlinks, hardlinks and special files are rejected.

use std::env;
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use ed25519_dalek::VerifyingKey;
use flate2::read::GzDecoder;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::ExtensionError;
use crate::manifest::{
    EXTENSION_MANIFEST_FILE, ExtensionManifest, Permission, validate_extension_name,
    validate_manifest,
};
use crate::registry::{ExtensionRegistry, InstalledExtension};
use crate::signature::verify_manifest_signature;
use crate::util::{read_regular_file, sha256_hex};

/// Maximum number of entries accepted in a catalog.
pub const MAX_CATALOG_ENTRIES: usize = 500;
/// Maximum downloaded or locally read catalog archive size (10 MiB).
pub const MAX_CATALOG_ARCHIVE_BYTES: usize = 10 * 1024 * 1024;
/// Maximum total bytes extracted from a catalog archive (64 MiB).
const MAX_EXTRACTED_BYTES: u64 = 64 * 1024 * 1024;
/// Maximum number of entries in a catalog archive.
const MAX_ARCHIVE_ENTRIES: usize = 4096;
/// Environment variable forcing signature verification for catalog installs.
const REQUIRE_SIGNED_ENV: &str = "FREELENS_REQUIRE_SIGNED_EXTENSIONS";

/// One extension entry in an [`ExtensionCatalog`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CatalogEntry {
    pub name: String,
    pub version: String,
    pub description: String,
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub homepage: Option<String>,
    #[serde(default)]
    pub permissions: Vec<Permission>,
    pub source: String,
    #[serde(default)]
    pub sha256: Option<String>,
    #[serde(default)]
    pub signature: Option<String>,
}

/// Extension catalog document (JSON or YAML).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ExtensionCatalog {
    #[serde(default, rename = "apiVersion", alias = "api_version")]
    pub api_version: Option<String>,
    pub entries: Vec<CatalogEntry>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum TrustedKeyItem {
    Plain(String),
    Named { public_key: String },
}

impl TrustedKeyItem {
    fn into_hex(self) -> String {
        match self {
            Self::Plain(key) => key,
            Self::Named { public_key } => public_key,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum TrustedKeysDocument {
    List(Vec<TrustedKeyItem>),
    Object { keys: Vec<TrustedKeyItem> },
}

impl TrustedKeysDocument {
    fn into_keys(self) -> Vec<String> {
        match self {
            Self::List(items) => items.into_iter().map(TrustedKeyItem::into_hex).collect(),
            Self::Object { keys } => keys.into_iter().map(TrustedKeyItem::into_hex).collect(),
        }
    }
}

/// Parse and validate a catalog file from JSON (preferred) or YAML.
///
/// Rejects invalid names or versions, duplicate entry names and catalogs with
/// more than [`MAX_CATALOG_ENTRIES`] entries.
pub fn load_catalog(path: &Path) -> Result<ExtensionCatalog, ExtensionError> {
    let text = fs::read_to_string(path)?;
    let catalog: ExtensionCatalog = match serde_json::from_str(&text) {
        Ok(catalog) => catalog,
        Err(json_err) => match serde_yaml_ng::from_str(&text) {
            Ok(catalog) => catalog,
            Err(yaml_err) => {
                return Err(ExtensionError::Message(format!(
                    "catalog {} is not valid JSON ({json_err}) or YAML ({yaml_err})",
                    path.display()
                )));
            }
        },
    };
    validate_catalog(&catalog)?;
    Ok(catalog)
}

fn validate_catalog(catalog: &ExtensionCatalog) -> Result<(), ExtensionError> {
    if catalog.entries.len() > MAX_CATALOG_ENTRIES {
        return Err(ExtensionError::TooLarge(format!(
            "catalog has {} entries; maximum is {MAX_CATALOG_ENTRIES}",
            catalog.entries.len()
        )));
    }
    let mut seen = std::collections::BTreeSet::new();
    for entry in &catalog.entries {
        validate_extension_name(&entry.name).map_err(|_| {
            ExtensionError::InvalidManifest(format!(
                "invalid catalog entry name {:?}: must match [a-z0-9][a-z0-9-]{{0,63}}",
                entry.name
            ))
        })?;
        if entry.version.trim().is_empty() {
            return Err(ExtensionError::InvalidManifest(format!(
                "catalog entry {:?} version must not be empty",
                entry.name
            )));
        }
        if entry.version.len() > 128 {
            return Err(ExtensionError::InvalidManifest(format!(
                "catalog entry {:?} version is too long",
                entry.name
            )));
        }
        if entry.source.trim().is_empty() {
            return Err(ExtensionError::InvalidManifest(format!(
                "catalog entry {:?} source must not be empty",
                entry.name
            )));
        }
        if !seen.insert(entry.name.as_str()) {
            return Err(ExtensionError::InvalidManifest(format!(
                "duplicate catalog entry name {:?}",
                entry.name
            )));
        }
    }
    Ok(())
}

/// Path of the trusted public-key file.
///
/// `FREELENS_TRUSTED_KEYS_FILE` if set, else
/// `$XDG_CONFIG_HOME/freelens/trusted-keys.json`, else
/// `$HOME/.config/freelens/trusted-keys.json`, else a temporary fallback path.
#[must_use]
pub fn default_trusted_keys_path() -> PathBuf {
    if let Some(path) = env::var_os("FREELENS_TRUSTED_KEYS_FILE").filter(|value| !value.is_empty())
    {
        return PathBuf::from(path);
    }
    if let Some(dir) = env::var_os("XDG_CONFIG_HOME").filter(|value| !value.is_empty()) {
        return PathBuf::from(dir)
            .join("freelens")
            .join("trusted-keys.json");
    }
    if let Some(home) = env::var_os("HOME").filter(|value| !value.is_empty()) {
        return PathBuf::from(home)
            .join(".config")
            .join("freelens")
            .join("trusted-keys.json");
    }
    env::temp_dir().join("freelens").join("trusted-keys.json")
}

fn normalize_trusted_key(raw: &str) -> Result<String, ExtensionError> {
    let trimmed = raw.trim();
    let bytes = hex::decode(trimmed).map_err(|_| {
        ExtensionError::InvalidSignature("trusted public key is not valid hex".to_string())
    })?;
    let array: [u8; 32] = bytes.try_into().map_err(|_| {
        ExtensionError::InvalidSignature(
            "trusted public key must be 32 bytes (64 hex characters)".to_string(),
        )
    })?;
    VerifyingKey::from_bytes(&array).map_err(|err| {
        ExtensionError::InvalidSignature(format!(
            "trusted public key is not a valid Ed25519 key: {err}"
        ))
    })?;
    Ok(hex::encode(array))
}

/// Load trusted Ed25519 public keys as lowercase 64-hex strings.
///
/// The file at [`default_trusted_keys_path`] may contain a JSON array of hex
/// strings or `{ "keys": [{ "name": "...", "public_key": "hex" }] }`. A
/// missing file yields no file keys. `FREELENS_TRUSTED_KEYS` (comma-separated
/// hex keys) extends the file keys. Every key is validated as a 32-byte
/// Ed25519 public key and duplicates are removed.
pub fn load_trusted_keys() -> Result<Vec<String>, ExtensionError> {
    let path = default_trusted_keys_path();
    let mut raw_keys = Vec::new();
    match fs::read(&path) {
        Ok(bytes) => {
            let document: TrustedKeysDocument = serde_json::from_slice(&bytes).map_err(|err| {
                ExtensionError::Message(format!(
                    "invalid trusted keys file {}: {err}",
                    path.display()
                ))
            })?;
            raw_keys.extend(document.into_keys());
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(ExtensionError::Io(err)),
    }
    if let Ok(env_keys) = env::var("FREELENS_TRUSTED_KEYS") {
        for item in env_keys.split(',') {
            let trimmed = item.trim();
            if !trimmed.is_empty() {
                raw_keys.push(trimmed.to_string());
            }
        }
    }
    let mut keys = Vec::new();
    for raw in raw_keys {
        let normalized = normalize_trusted_key(&raw)?;
        if !keys.contains(&normalized) {
            keys.push(normalized);
        }
    }
    Ok(keys)
}

fn require_signed_extensions() -> bool {
    env::var(REQUIRE_SIGNED_ENV)
        .map(|value| {
            let value = value.trim();
            value == "1" || value.eq_ignore_ascii_case("true")
        })
        .unwrap_or(false)
}

fn verify_with_trusted_keys(
    dir: &Path,
    manifest: &ExtensionManifest,
    keys: &[String],
    signature_override: Option<&str>,
) -> Result<(), ExtensionError> {
    if keys.is_empty() {
        return Err(ExtensionError::InvalidSignature(format!(
            "extension {:?} cannot be verified: no trusted public keys configured \
             (set FREELENS_TRUSTED_KEYS or create {})",
            manifest.name,
            default_trusted_keys_path().display()
        )));
    }
    let mut candidate = manifest.clone();
    if let Some(signature) = signature_override {
        candidate.signature = Some(signature.to_string());
    }
    if candidate.signature.is_none() {
        return Err(ExtensionError::MissingSignature);
    }
    let mut last_error = None;
    for key in keys {
        match verify_manifest_signature(dir, &candidate, key) {
            Ok(()) => return Ok(()),
            Err(err) => last_error = Some(err),
        }
    }
    match last_error {
        Some(ExtensionError::InvalidSignature(message)) => Err(ExtensionError::InvalidSignature(
            format!("signature did not verify against any trusted key: {message}"),
        )),
        Some(other) => Err(other),
        None => Err(ExtensionError::InvalidSignature(
            "signature did not verify against any trusted key".to_string(),
        )),
    }
}

/// Deterministic SHA-256 of a local source directory.
///
/// Walks the directory without following symlinks (rejecting symlinks and
/// non-regular files), sorts regular files by their `/`-separated relative
/// path, and hashes for each file:
/// `u64_le(path_len) || path_bytes || u64_le(file_len) || file_bytes`.
pub fn sha256_directory(path: &Path) -> Result<String, ExtensionError> {
    let (canonical, _simple) = compute_directory_digests(path)?;
    Ok(canonical)
}

fn collect_source_files(
    dir: &Path,
    prefix: &str,
    files: &mut Vec<(String, PathBuf)>,
) -> Result<(), ExtensionError> {
    let mut entries = fs::read_dir(dir)?.collect::<Result<Vec<_>, _>>()?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let file_name = entry.file_name();
        let Some(name) = file_name.to_str() else {
            return Err(ExtensionError::UnsafePath(format!(
                "source directory {} contains a non-UTF-8 file name",
                dir.display()
            )));
        };
        let rel = if prefix.is_empty() {
            name.to_string()
        } else {
            format!("{prefix}/{name}")
        };
        let path = entry.path();
        let metadata = fs::symlink_metadata(&path)?;
        if metadata.file_type().is_symlink() {
            return Err(ExtensionError::UnsafePath(format!(
                "source path {rel:?} is a symlink"
            )));
        }
        if metadata.is_dir() {
            collect_source_files(&path, &rel, files)?;
        } else if metadata.is_file() {
            files.push((rel, path));
        } else {
            return Err(ExtensionError::Message(format!(
                "source path {rel:?} is not a regular file or directory"
            )));
        }
    }
    Ok(())
}

fn compute_directory_digests(dir: &Path) -> Result<(String, String), ExtensionError> {
    let mut files = Vec::new();
    collect_source_files(dir, "", &mut files)?;
    files.sort_by(|a, b| a.0.cmp(&b.0));
    let mut canonical = Sha256::new();
    let mut simple = Sha256::new();
    for (rel, path) in &files {
        let bytes = fs::read(path)?;
        canonical.update((rel.len() as u64).to_le_bytes());
        canonical.update(rel.as_bytes());
        canonical.update((bytes.len() as u64).to_le_bytes());
        canonical.update(&bytes);
        simple.update(rel.as_bytes());
        simple.update(&bytes);
    }
    Ok((
        hex::encode(canonical.finalize()),
        hex::encode(simple.finalize()),
    ))
}

fn verify_local_source_checksum(dir: &Path, expected: &str) -> Result<(), ExtensionError> {
    let expected = expected.trim();
    let (canonical, simple) = compute_directory_digests(dir)?;
    let manifest_bytes =
        read_regular_file(dir, Path::new(EXTENSION_MANIFEST_FILE), "manifest", None)?;
    let manifest_digest = sha256_hex(&manifest_bytes);
    if canonical.eq_ignore_ascii_case(expected)
        || simple.eq_ignore_ascii_case(expected)
        || manifest_digest.eq_ignore_ascii_case(expected)
    {
        Ok(())
    } else {
        Err(ExtensionError::ChecksumMismatch(
            format!("directory {}", dir.display()),
            expected.to_string(),
            canonical,
        ))
    }
}

fn normalize_archive_entry_path(path: &Path) -> Result<Option<PathBuf>, ExtensionError> {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::Normal(part) => {
                let Some(text) = part.to_str() else {
                    return Err(ExtensionError::UnsafePath(format!(
                        "archive entry path {:?} contains non-UTF-8 bytes",
                        path.display()
                    )));
                };
                if text.contains('\\') || text.contains('\0') {
                    return Err(ExtensionError::UnsafePath(format!(
                        "archive entry path {:?} contains a forbidden character",
                        path.display()
                    )));
                }
                normalized.push(part);
            }
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(ExtensionError::UnsafePath(format!(
                    "archive entry path {:?} is unsafe",
                    path.display()
                )));
            }
        }
    }
    if normalized.as_os_str().is_empty() {
        Ok(None)
    } else {
        Ok(Some(normalized))
    }
}

fn extract_tar_gz_safely(archive_bytes: &[u8], dest: &Path) -> Result<(), ExtensionError> {
    let decoder = GzDecoder::new(archive_bytes);
    let mut archive = tar::Archive::new(decoder);
    let entries = archive
        .entries()
        .map_err(|err| ExtensionError::Message(format!("invalid tar.gz archive: {err}")))?;
    let mut total_bytes: u64 = 0;
    let mut entry_count = 0_usize;
    for entry in entries {
        let mut entry =
            entry.map_err(|err| ExtensionError::Message(format!("invalid tar.gz entry: {err}")))?;
        entry_count += 1;
        if entry_count > MAX_ARCHIVE_ENTRIES {
            return Err(ExtensionError::TooLarge(format!(
                "archive has more than {MAX_ARCHIVE_ENTRIES} entries"
            )));
        }
        let entry_type = entry.header().entry_type();
        let raw_path = entry
            .path()
            .map_err(|err| {
                ExtensionError::UnsafePath(format!("invalid archive entry path: {err}"))
            })?
            .into_owned();
        let Some(normalized) = normalize_archive_entry_path(&raw_path)? else {
            if entry_type.is_dir() {
                continue;
            }
            return Err(ExtensionError::UnsafePath(
                "archive contains a file with an empty path".to_string(),
            ));
        };
        if !matches!(
            entry_type,
            tar::EntryType::Regular | tar::EntryType::Continuous | tar::EntryType::Directory
        ) {
            return Err(ExtensionError::UnsafePath(format!(
                "archive entry {} has an unsupported type (symlinks, hardlinks and special files are rejected)",
                normalized.display()
            )));
        }
        let target = dest.join(&normalized);
        if entry_type.is_dir() {
            fs::create_dir_all(&target)?;
            continue;
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        let declared_size = entry.size();
        let remaining = MAX_EXTRACTED_BYTES.saturating_sub(total_bytes);
        if declared_size > remaining {
            return Err(ExtensionError::TooLarge(format!(
                "archive exceeds the {MAX_EXTRACTED_BYTES}-byte extracted size limit"
            )));
        }
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut output = options.open(&target).map_err(|err| {
            if err.kind() == std::io::ErrorKind::AlreadyExists {
                ExtensionError::UnsafePath(format!(
                    "archive contains duplicate entry {}",
                    normalized.display()
                ))
            } else {
                ExtensionError::Io(err)
            }
        })?;
        let copied = {
            let mut limited = (&mut entry).take(remaining.saturating_add(1));
            std::io::copy(&mut limited, &mut output)?
        };
        if copied > remaining {
            return Err(ExtensionError::TooLarge(format!(
                "archive exceeds the {MAX_EXTRACTED_BYTES}-byte extracted size limit"
            )));
        }
        if copied != declared_size {
            return Err(ExtensionError::Message(format!(
                "archive entry {} is truncated",
                normalized.display()
            )));
        }
        total_bytes += copied;
    }
    Ok(())
}

fn extracted_source_root(root: &Path) -> PathBuf {
    if root.join(EXTENSION_MANIFEST_FILE).is_file() {
        return root.to_path_buf();
    }
    let Ok(entries) = fs::read_dir(root) else {
        return root.to_path_buf();
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    paths.sort();
    if paths.len() == 1 && paths[0].is_dir() && paths[0].join(EXTENSION_MANIFEST_FILE).is_file() {
        paths.remove(0)
    } else {
        root.to_path_buf()
    }
}

fn is_http_url(source: &str) -> bool {
    let lower = source.to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

fn fetch_archive(url: &str) -> Result<Vec<u8>, ExtensionError> {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(15))
        .timeout_read(Duration::from_secs(30))
        .timeout_write(Duration::from_secs(30))
        .build();
    let response = agent.get(url).call().map_err(|err| {
        ExtensionError::Message(format!("failed to fetch catalog source {url:?}: {err}"))
    })?;
    let mut bytes = Vec::new();
    response
        .into_reader()
        .take((MAX_CATALOG_ARCHIVE_BYTES as u64) + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_CATALOG_ARCHIVE_BYTES {
        return Err(ExtensionError::TooLarge(format!(
            "catalog source archive from {url:?} exceeds the {MAX_CATALOG_ARCHIVE_BYTES}-byte limit"
        )));
    }
    Ok(bytes)
}

fn read_local_archive(path: &Path) -> Result<Vec<u8>, ExtensionError> {
    let metadata = fs::metadata(path)?;
    if !metadata.is_file() {
        return Err(ExtensionError::Message(format!(
            "catalog source {} is not a regular file",
            path.display()
        )));
    }
    if metadata.len() > MAX_CATALOG_ARCHIVE_BYTES as u64 {
        return Err(ExtensionError::TooLarge(format!(
            "catalog source archive {} exceeds the {MAX_CATALOG_ARCHIVE_BYTES}-byte limit",
            path.display()
        )));
    }
    let bytes = fs::read(path)?;
    if bytes.len() > MAX_CATALOG_ARCHIVE_BYTES {
        return Err(ExtensionError::TooLarge(format!(
            "catalog source archive {} exceeds the {MAX_CATALOG_ARCHIVE_BYTES}-byte limit",
            path.display()
        )));
    }
    Ok(bytes)
}

impl ExtensionRegistry {
    /// Verify an installed extension's manifest signature against any trusted
    /// public key.
    pub fn verify_installed_signature(&self, name: &str) -> Result<(), ExtensionError> {
        validate_extension_name(name)?;
        let dir = self.root().join(name);
        let manifest = read_manifest_file(&dir)?;
        if manifest.name != name {
            return Err(ExtensionError::InvalidManifest(format!(
                "manifest name {:?} does not match directory {name:?}",
                manifest.name
            )));
        }
        if manifest.signature.is_none() {
            return Err(ExtensionError::MissingSignature);
        }
        let keys = load_trusted_keys()?;
        verify_with_trusted_keys(&dir, &manifest, &keys, None)
    }

    /// Install from a source directory, optionally requiring a valid manifest
    /// signature under a trusted public key.
    pub fn install_from_dir_verified(
        &self,
        src: &Path,
        require_signature: bool,
    ) -> Result<InstalledExtension, ExtensionError> {
        if require_signature {
            let manifest = read_manifest_file(src)?;
            if manifest.signature.is_none() {
                return Err(ExtensionError::MissingSignature);
            }
            let keys = load_trusted_keys()?;
            verify_with_trusted_keys(src, &manifest, &keys, None)?;
        }
        self.install_from_dir(src)
    }

    /// Find `name` in the catalog at `catalog_path` and install it.
    ///
    /// Local `source` paths are resolved relative to the catalog file. Remote
    /// `http(s)` sources are fetched as `.tar.gz` and extracted safely into a
    /// temporary directory. When `entry.signature` is present and trusted keys
    /// are configured, the manifest is verified against those keys. When
    /// `FREELENS_REQUIRE_SIGNED_EXTENSIONS=1`, a manifest signature verified
    /// by a trusted key is mandatory; otherwise unsigned catalog entries
    /// delegate to [`ExtensionRegistry::install_from_dir`] checksums.
    pub fn install_from_catalog(
        &self,
        catalog_path: &Path,
        name: &str,
    ) -> Result<InstalledExtension, ExtensionError> {
        let catalog = load_catalog(catalog_path)?;
        let entry = catalog
            .entries
            .iter()
            .find(|entry| entry.name == name)
            .ok_or_else(|| {
                ExtensionError::NotFound(format!(
                    "catalog entry {name:?} in {}",
                    catalog_path.display()
                ))
            })?;
        let catalog_dir = catalog_path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let raw_source = entry.source.trim();
        let mut temp_guard: Option<tempfile::TempDir> = None;
        let source_dir: PathBuf;

        if is_http_url(raw_source) {
            let archive = fetch_archive(raw_source)?;
            if let Some(expected) = &entry.sha256 {
                let actual = sha256_hex(&archive);
                if !actual.eq_ignore_ascii_case(expected.trim()) {
                    return Err(ExtensionError::ChecksumMismatch(
                        entry.source.clone(),
                        expected.clone(),
                        actual,
                    ));
                }
            }
            let temp = tempfile::tempdir()?;
            extract_tar_gz_safely(&archive, temp.path())?;
            source_dir = extracted_source_root(temp.path());
            temp_guard = Some(temp);
        } else {
            let source_path = PathBuf::from(raw_source);
            let resolved = if source_path.is_absolute() {
                source_path
            } else {
                catalog_dir.join(source_path)
            };
            let metadata = fs::metadata(&resolved).map_err(|err| {
                if err.kind() == std::io::ErrorKind::NotFound {
                    ExtensionError::NotFound(format!(
                        "catalog source {} not found",
                        resolved.display()
                    ))
                } else {
                    ExtensionError::Io(err)
                }
            })?;
            if metadata.is_dir() {
                if let Some(expected) = &entry.sha256 {
                    verify_local_source_checksum(&resolved, expected)?;
                }
                source_dir = resolved;
            } else if metadata.is_file() {
                let archive = read_local_archive(&resolved)?;
                if let Some(expected) = &entry.sha256 {
                    let actual = sha256_hex(&archive);
                    if !actual.eq_ignore_ascii_case(expected.trim()) {
                        return Err(ExtensionError::ChecksumMismatch(
                            entry.source.clone(),
                            expected.clone(),
                            actual,
                        ));
                    }
                }
                let temp = tempfile::tempdir()?;
                extract_tar_gz_safely(&archive, temp.path())?;
                source_dir = extracted_source_root(temp.path());
                temp_guard = Some(temp);
            } else {
                return Err(ExtensionError::Message(format!(
                    "catalog source {} is not a directory or archive",
                    resolved.display()
                )));
            }
        }

        let manifest = read_manifest_file(&source_dir)?;
        if manifest.name != entry.name {
            return Err(ExtensionError::InvalidManifest(format!(
                "catalog entry {:?} does not match manifest name {:?}",
                entry.name, manifest.name
            )));
        }
        if manifest.version != entry.version {
            return Err(ExtensionError::InvalidManifest(format!(
                "catalog entry {:?} version {:?} does not match manifest version {:?}",
                entry.name, entry.version, manifest.version
            )));
        }

        let strict = require_signed_extensions();
        let keys = if strict || entry.signature.is_some() {
            load_trusted_keys()?
        } else {
            Vec::new()
        };
        if let Some(entry_signature) = &entry.signature {
            if keys.is_empty() {
                if strict {
                    return Err(ExtensionError::InvalidSignature(format!(
                        "extension {:?} requires a trusted signature but no trusted public keys are configured",
                        entry.name
                    )));
                }
            } else {
                verify_with_trusted_keys(&source_dir, &manifest, &keys, Some(entry_signature))?;
            }
        }
        if strict {
            if manifest.signature.is_none() {
                return Err(ExtensionError::MissingSignature);
            }
            if keys.is_empty() {
                return Err(ExtensionError::InvalidSignature(format!(
                    "extension {:?} requires a trusted signature but no trusted public keys are configured",
                    entry.name
                )));
            }
            verify_with_trusted_keys(&source_dir, &manifest, &keys, None)?;
        }

        let installed = self.install_from_dir(&source_dir)?;
        drop(temp_guard);
        Ok(installed)
    }
}

fn read_manifest_file(dir: &Path) -> Result<ExtensionManifest, ExtensionError> {
    let bytes = read_regular_file(dir, Path::new(EXTENSION_MANIFEST_FILE), "manifest", None)?;
    let manifest: ExtensionManifest = serde_json::from_slice(&bytes).map_err(|err| {
        ExtensionError::InvalidManifest(format!("{EXTENSION_MANIFEST_FILE}: {err}"))
    })?;
    validate_manifest(&manifest)?;
    Ok(manifest)
}
