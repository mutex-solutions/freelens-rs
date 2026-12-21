//! Error types and CLI exit-code mapping shared by every Freelens surface.

use thiserror::Error;

/// Unified error type for the Freelens core.
#[derive(Debug, Error)]
pub enum CoreError {
    #[error("kubeconfig error: {0}")]
    Kubeconfig(#[from] kube::config::KubeconfigError),

    #[error("kubernetes error: {0}")]
    Kube(#[from] kube::Error),

    #[error("not found: {0}")]
    NotFound(String),

    #[error("invalid argument: {0}")]
    InvalidArgument(String),

    #[error("unsupported: {0}")]
    Unsupported(String),

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("yaml error: {0}")]
    Yaml(#[from] serde_yaml_ng::Error),

    #[error("timeout: {0}")]
    Timeout(String),

    #[error("approval required or denied: {0}")]
    Approval(String),

    #[error("conflict: {0}")]
    Conflict(String),

    #[error("{0}")]
    Other(String),
}

pub type Result<T> = std::result::Result<T, CoreError>;

impl CoreError {
    /// Exit code contract for the CLI and workflow tools.
    ///
    /// 0 success; 1 general/runtime; 2 usage/config; 3 authn/authz;
    /// 4 not found; 5 conflict/precondition; 6 approval required/denied;
    /// 7 partial/truncated; 8 outcome unknown.
    pub fn exit_code(&self) -> i32 {
        match self {
            Self::InvalidArgument(_) | Self::Kubeconfig(_) => 2,
            Self::NotFound(_) => 4,
            Self::Approval(_) => 6,
            Self::Conflict(_) => 5,
            Self::Kube(kube::Error::Api(status)) => status_exit_code(status),
            Self::Kube(_) => 1,
            Self::Timeout(_) => 1,
            Self::Unsupported(_) => 1,
            Self::Io(_) | Self::Json(_) | Self::Yaml(_) | Self::Other(_) => 1,
        }
    }

    /// Machine-readable error reason used in structured envelopes.
    pub fn reason(&self) -> String {
        match self {
            Self::InvalidArgument(_) | Self::Kubeconfig(_) => "InvalidArgument".to_string(),
            Self::NotFound(_) => "NotFound".to_string(),
            Self::Approval(_) => "ApprovalRequired".to_string(),
            Self::Conflict(_) => "Conflict".to_string(),
            Self::Timeout(_) => "Timeout".to_string(),
            Self::Unsupported(_) => "Unsupported".to_string(),
            Self::Kube(kube::Error::Api(status)) => {
                if !status.reason.is_empty() {
                    status.reason.clone()
                } else {
                    format!("KubernetesStatus{}", status.code)
                }
            }
            Self::Kube(_) => "KubernetesClientError".to_string(),
            Self::Io(_) => "IoError".to_string(),
            Self::Json(_) => "JsonError".to_string(),
            Self::Yaml(_) => "YamlError".to_string(),
            Self::Other(_) => "Error".to_string(),
        }
    }

    /// Whether the error is worth retrying (used by MCP tools to set hints).
    pub fn is_transient(&self) -> bool {
        matches!(self, Self::Kube(_) | Self::Timeout(_) | Self::Io(_))
    }
}

fn status_exit_code(status: &kube::core::Status) -> i32 {
    if status.is_forbidden() || status.code == 401 || status.code == 403 {
        return 3;
    }
    if status.is_not_found() || status.code == 404 {
        return 4;
    }
    if status.is_conflict() || status.code == 409 {
        return 5;
    }
    if status.is_invalid() || status.code == 400 || status.code == 422 {
        return 2;
    }
    1
}
