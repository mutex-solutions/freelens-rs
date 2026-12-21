//! Error type shared by the extension host, capability broker and plugin system.

use thiserror::Error;

use freelens_core::CoreError;

/// Errors returned by the freelens-extensions crate.
#[derive(Debug, Error)]
pub enum ExtensionError {
    #[error("core error: {0}")]
    Core(#[from] CoreError),

    #[error("{0}")]
    Message(String),

    #[error("invalid extension manifest: {0}")]
    InvalidManifest(String),

    #[error("invalid plugin manifest: {0}")]
    InvalidPluginManifest(String),

    #[error("permission denied: {0}")]
    PermissionDenied(String),

    #[error("unknown broker method: {0}")]
    UnknownMethod(String),

    #[error("unsafe path: {0}")]
    UnsafePath(String),

    #[error("file too large: {0}")]
    TooLarge(String),

    #[error("missing checksum for {0}")]
    MissingChecksum(String),

    #[error("checksum mismatch for {0}: expected {1}, got {2}")]
    ChecksumMismatch(String, String, String),

    #[error("manifest signature missing")]
    MissingSignature,

    #[error("invalid manifest signature: {0}")]
    InvalidSignature(String),

    #[error("not found: {0}")]
    NotFound(String),

    #[error("extension disabled: {0}")]
    Disabled(String),

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("yaml error: {0}")]
    Yaml(#[from] serde_yaml_ng::Error),

    #[error("wasm error: {0}")]
    Wasm(String),
}

pub type Result<T> = std::result::Result<T, ExtensionError>;
