//! Filesystem, path-safety and hashing helpers shared by the extension and plugin subsystems.

use std::fs;
use std::io::Write;
use std::path::{Component, Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::error::ExtensionError;

/// Hex-encoded SHA-256 digest of `bytes`.
#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

/// Resolve the default data directory for an extension/plugin registry.
pub(crate) fn default_data_root(env_override: &str, leaf: &str) -> PathBuf {
    if let Some(dir) = std::env::var_os(env_override).filter(|value| !value.is_empty()) {
        return PathBuf::from(dir);
    }
    if let Some(dir) = std::env::var_os("XDG_DATA_HOME").filter(|value| !value.is_empty()) {
        return PathBuf::from(dir).join("freelens").join(leaf);
    }
    if let Some(home) = std::env::var_os("HOME").filter(|value| !value.is_empty()) {
        return PathBuf::from(home)
            .join(".local")
            .join("share")
            .join("freelens")
            .join(leaf);
    }
    std::env::temp_dir().join("freelens").join(leaf)
}

/// Validate a manifest/reference path as a relative, normalized, component-only
/// path. Rejects absolute paths, `.`/`..`, empty segments, NUL and backslashes.
pub(crate) fn validate_relative_path(raw: &str, label: &str) -> Result<PathBuf, ExtensionError> {
    if raw.is_empty() {
        return Err(ExtensionError::UnsafePath(format!(
            "{label} path must not be empty"
        )));
    }
    if raw.len() > 4096 {
        return Err(ExtensionError::UnsafePath(format!(
            "{label} path is too long"
        )));
    }
    if raw.contains('\0') || raw.contains('\\') {
        return Err(ExtensionError::UnsafePath(format!(
            "{label} path {raw:?} contains a forbidden character"
        )));
    }
    if raw.starts_with('/') {
        return Err(ExtensionError::UnsafePath(format!(
            "{label} path {raw:?} must be relative"
        )));
    }
    let mut path = PathBuf::new();
    for segment in raw.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err(ExtensionError::UnsafePath(format!(
                "{label} path {raw:?} contains a forbidden path segment"
            )));
        }
        path.push(segment);
    }
    for component in path.components() {
        if !matches!(component, Component::Normal(_)) {
            return Err(ExtensionError::UnsafePath(format!(
                "{label} path {raw:?} must contain only normal relative components"
            )));
        }
    }
    Ok(path)
}

/// Walk `rel` below `root`, requiring every component to exist and to be a
/// non-symlink. Returns the resolved path below `root`.
pub(crate) fn resolve_no_symlink(
    root: &Path,
    rel: &Path,
    label: &str,
) -> Result<PathBuf, ExtensionError> {
    let mut current = root.to_path_buf();
    let mut components = rel.components().peekable();
    if components.peek().is_none() {
        return Err(ExtensionError::UnsafePath(format!(
            "{label} path must not be empty"
        )));
    }
    while let Some(component) = components.next() {
        let Component::Normal(part) = component else {
            return Err(ExtensionError::UnsafePath(format!(
                "{label} path {} is not a safe relative path",
                rel.display()
            )));
        };
        current.push(part);
        let metadata = fs::symlink_metadata(&current).map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                ExtensionError::NotFound(format!("{label} file {} not found", rel.display()))
            } else {
                ExtensionError::Io(err)
            }
        })?;
        if metadata.file_type().is_symlink() {
            return Err(ExtensionError::UnsafePath(format!(
                "{label} path {} is a symlink",
                rel.display()
            )));
        }
        if components.peek().is_some() && !metadata.is_dir() {
            return Err(ExtensionError::NotFound(format!(
                "{label} directory {} not found",
                rel.display()
            )));
        }
    }
    Ok(current)
}

/// Read a regular, non-symlink file below `root`, optionally enforcing a byte cap.
pub(crate) fn read_regular_file(
    root: &Path,
    rel: &Path,
    label: &str,
    max_bytes: Option<usize>,
) -> Result<Vec<u8>, ExtensionError> {
    let path = resolve_no_symlink(root, rel, label)?;
    let metadata = fs::symlink_metadata(&path)?;
    if !metadata.is_file() {
        return Err(ExtensionError::Message(format!(
            "{label} {} is not a regular file",
            rel.display()
        )));
    }
    if let Some(max) = max_bytes
        && metadata.len() > max as u64
    {
        return Err(ExtensionError::TooLarge(format!(
            "{label} {} exceeds the {max}-byte limit",
            rel.display()
        )));
    }
    let bytes = fs::read(&path)?;
    if let Some(max) = max_bytes
        && bytes.len() > max
    {
        return Err(ExtensionError::TooLarge(format!(
            "{label} {} exceeds the {max}-byte limit",
            rel.display()
        )));
    }
    Ok(bytes)
}

/// Create a directory tree with private (0700) permissions on Unix.
pub(crate) fn ensure_private_dir(path: &Path) -> Result<(), ExtensionError> {
    fs::create_dir_all(path)?;
    restrict_dir(path)?;
    Ok(())
}

pub(crate) fn restrict_dir(path: &Path) -> Result<(), ExtensionError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let metadata = fs::metadata(path)?;
        let mut permissions = metadata.permissions();
        if permissions.mode() & 0o777 != 0o700 {
            permissions.set_mode(0o700);
            fs::set_permissions(path, permissions)?;
        }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}

/// Create/truncate a private (0600) regular file inside a freshly staged tree.
pub(crate) fn write_private_file_bytes(path: &Path, bytes: &[u8]) -> Result<(), ExtensionError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
        restrict_dir(parent)?;
    }
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = file.metadata()?.permissions();
        if permissions.mode() & 0o777 != 0o600 {
            permissions.set_mode(0o600);
            fs::set_permissions(path, permissions)?;
        }
    }
    Ok(())
}

/// Remove a file, symlink or directory tree without following symlinks.
pub(crate) fn remove_path_any(path: &Path) -> Result<(), ExtensionError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() || metadata.is_file() {
                fs::remove_file(path)?;
            } else if metadata.is_dir() {
                fs::remove_dir_all(path)?;
            }
            Ok(())
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(ExtensionError::Io(err)),
    }
}
