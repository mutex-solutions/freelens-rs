//! Sandboxed extension manifest (`freelens-extension.json`) and permission model.

use std::collections::BTreeMap;
use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::ExtensionError;
use crate::util::validate_relative_path;

/// File name of the extension manifest at the root of an extension directory.
pub const EXTENSION_MANIFEST_FILE: &str = "freelens-extension.json";

/// Maximum size of an extension UI HTML file (2 MiB).
pub const MAX_UI_HTML_BYTES: usize = 2 * 1024 * 1024;

/// Capability granted to an extension by its manifest and enforced by the broker.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
pub enum Permission {
    #[serde(rename = "cluster.read")]
    ClusterRead,
    #[serde(rename = "resources.read")]
    ResourcesRead,
    #[serde(rename = "logs.read")]
    LogsRead,
    #[serde(rename = "events.read")]
    EventsRead,
    #[serde(rename = "metrics.read")]
    MetricsRead,
    #[serde(rename = "actions.plan")]
    ActionsPlan,
    #[serde(rename = "audit.read")]
    AuditRead,
}

impl Permission {
    #[must_use]
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::ClusterRead => "cluster.read",
            Self::ResourcesRead => "resources.read",
            Self::LogsRead => "logs.read",
            Self::EventsRead => "events.read",
            Self::MetricsRead => "metrics.read",
            Self::ActionsPlan => "actions.plan",
            Self::AuditRead => "audit.read",
        }
    }

    /// Every permission understood by this host, in stable order.
    #[must_use]
    pub fn all() -> Vec<Permission> {
        vec![
            Self::ClusterRead,
            Self::ResourcesRead,
            Self::LogsRead,
            Self::EventsRead,
            Self::MetricsRead,
            Self::ActionsPlan,
            Self::AuditRead,
        ]
    }
}

impl fmt::Display for Permission {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// New sandboxed extension manifest. This is not a Freelens v2 `package.json`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ExtensionManifest {
    pub name: String,
    pub version: String,
    pub description: String,
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub homepage: Option<String>,
    pub permissions: Vec<Permission>,
    #[serde(default)]
    pub ui: Option<String>,
    #[serde(default)]
    pub wasm: Option<String>,
    #[serde(default)]
    pub checksums: BTreeMap<String, String>,
    #[serde(default)]
    pub signature: Option<String>,
}

impl ExtensionManifest {
    #[must_use]
    pub fn has_permission(&self, permission: Permission) -> bool {
        self.permissions.contains(&permission)
    }

    /// Verify all listed files and declared UI/WASM entries are covered by checksums.
    pub fn validate(&self) -> Result<(), ExtensionError> {
        validate_manifest(self)
    }
}

/// Validate an extension/plugin name: `[a-z0-9][a-z0-9-]{0,63}`.
pub fn validate_extension_name(name: &str) -> Result<(), ExtensionError> {
    let chars: Vec<char> = name.chars().collect();
    if chars.is_empty() || chars.len() > 64 {
        return Err(ExtensionError::InvalidManifest(format!(
            "invalid name {name:?}: must match [a-z0-9][a-z0-9-]{{0,63}}"
        )));
    }
    let first = chars[0];
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return Err(ExtensionError::InvalidManifest(format!(
            "invalid name {name:?}: must match [a-z0-9][a-z0-9-]{{0,63}}"
        )));
    }
    if chars
        .iter()
        .any(|ch| !(ch.is_ascii_lowercase() || ch.is_ascii_digit() || *ch == '-'))
    {
        return Err(ExtensionError::InvalidManifest(format!(
            "invalid name {name:?}: must match [a-z0-9][a-z0-9-]{{0,63}}"
        )));
    }
    Ok(())
}

/// Validate manifest fields, relative paths, checksum format and UI/WASM coverage.
pub fn validate_manifest(manifest: &ExtensionManifest) -> Result<(), ExtensionError> {
    validate_extension_name(&manifest.name)?;
    if manifest.version.trim().is_empty() {
        return Err(ExtensionError::InvalidManifest(
            "version must not be empty".to_string(),
        ));
    }
    if manifest.version.len() > 128 {
        return Err(ExtensionError::InvalidManifest(
            "version is too long".to_string(),
        ));
    }
    if let Some(ui) = &manifest.ui {
        validate_relative_path(ui, "ui")?;
    }
    if let Some(wasm) = &manifest.wasm {
        validate_relative_path(wasm, "wasm")?;
    }
    for (path, checksum) in &manifest.checksums {
        validate_relative_path(path, "checksum")?;
        if checksum.len() != 64 || !checksum.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(ExtensionError::InvalidManifest(format!(
                "checksum for {path:?} must be a 64-character hex sha256"
            )));
        }
    }
    if let Some(ui) = &manifest.ui
        && !manifest.checksums.contains_key(ui)
    {
        return Err(ExtensionError::MissingChecksum(ui.clone()));
    }
    if let Some(wasm) = &manifest.wasm
        && !manifest.checksums.contains_key(wasm)
    {
        return Err(ExtensionError::MissingChecksum(wasm.clone()));
    }
    Ok(())
}
