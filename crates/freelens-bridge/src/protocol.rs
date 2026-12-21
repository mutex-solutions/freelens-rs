//! Wire envelopes, bridge events, errors and shared NDJSON framing helpers.

use chrono::{SecondsFormat, Utc};
use freelens_core::CoreError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

/// Maximum size of one NDJSON request or response line (1 MiB).
pub const MAX_MESSAGE_BYTES: usize = 1024 * 1024;

/// Methods exposed by the `freelens.bridge/v1` server.
pub const METHODS: &[&str] = &[
    "hello",
    "capabilities",
    "health",
    "contexts.list",
    "cluster.summary",
    "actions.plan",
    "approvals.list",
    "approvals.get",
    "approvals.decide",
    "approvals.wait",
    "actions.execute",
    "audit.query",
    "events.subscribe",
];

/// Event broadcast by the server (and streamed by `events.subscribe`).
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq)]
pub struct BridgeEvent {
    pub ts: String,
    pub kind: String,
    pub data: Value,
}

impl BridgeEvent {
    #[must_use]
    pub fn new(kind: impl Into<String>, data: Value) -> Self {
        Self {
            ts: now_ts(),
            kind: kind.into(),
            data,
        }
    }
}

/// Error payload carried in `{ok:false,error:{...}}` responses.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WireError {
    pub code: String,
    pub message: String,
    pub reason: String,
}

/// Request envelope accepted by the server.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RequestEnvelope {
    pub protocol: String,
    pub id: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

#[derive(Debug, Serialize)]
pub(crate) struct OkResponse<'a> {
    pub protocol: &'static str,
    pub id: &'a Value,
    pub ok: bool,
    pub data: &'a Value,
}

#[derive(Debug, Serialize)]
pub(crate) struct ErrResponse<'a> {
    pub protocol: &'static str,
    pub id: &'a Value,
    pub ok: bool,
    pub error: &'a WireError,
}

#[derive(Debug, Serialize)]
pub(crate) struct EventEnvelope<'a> {
    pub protocol: &'static str,
    pub event: &'static str,
    pub data: &'a BridgeEvent,
}

/// Client and server errors for the bridge.
#[derive(Debug, Clone, Error, PartialEq, Eq)]
pub enum BridgeError {
    #[error("io error: {0}")]
    Io(String),

    #[error("json error: {0}")]
    Json(String),

    #[error("bridge already running at {0}")]
    AlreadyRunning(String),

    #[error("invalid request: {0}")]
    InvalidRequest(String),

    #[error("protocol error: {0}")]
    Protocol(String),

    #[error("unauthorized: {0}")]
    Unauthorized(String),

    #[error("invalid params: {0}")]
    InvalidParams(String),

    #[error("method not found: {0}")]
    MethodNotFound(String),

    #[error("timeout: {0}")]
    Timeout(String),

    #[error("not found: {0}")]
    NotFound(String),

    #[error("{message}")]
    Remote {
        code: String,
        message: String,
        reason: String,
    },

    #[error("{0}")]
    Other(String),
}

impl BridgeError {
    /// Construct a remote/wire error with explicit code, message and reason.
    #[must_use]
    pub fn remote(
        code: impl Into<String>,
        message: impl Into<String>,
        reason: impl Into<String>,
    ) -> Self {
        Self::Remote {
            code: code.into(),
            message: message.into(),
            reason: reason.into(),
        }
    }

    /// Machine-readable error code used on the wire.
    #[must_use]
    pub fn code(&self) -> &str {
        match self {
            Self::Io(_) => "io_error",
            Self::Json(_) => "json_error",
            Self::AlreadyRunning(_) => "already_running",
            Self::InvalidRequest(_) => "invalid_request",
            Self::Protocol(_) => "protocol_mismatch",
            Self::Unauthorized(_) => "unauthorized",
            Self::InvalidParams(_) => "invalid_params",
            Self::MethodNotFound(_) => "method_not_found",
            Self::Timeout(_) => "timeout",
            Self::NotFound(_) => "not_found",
            Self::Remote { code, .. } => code.as_str(),
            Self::Other(_) => "internal_error",
        }
    }

    /// Stable category for the wire `reason` field.
    #[must_use]
    pub fn reason(&self) -> &str {
        match self {
            Self::Io(_) => "IoError",
            Self::Json(_) => "JsonError",
            Self::AlreadyRunning(_) => "AlreadyRunning",
            Self::InvalidRequest(_) => "InvalidRequest",
            Self::Protocol(_) => "ProtocolMismatch",
            Self::Unauthorized(_) => "Unauthorized",
            Self::InvalidParams(_) => "InvalidParams",
            Self::MethodNotFound(_) => "MethodNotFound",
            Self::Timeout(_) => "Timeout",
            Self::NotFound(_) => "NotFound",
            Self::Remote { reason, .. } => reason.as_str(),
            Self::Other(_) => "Error",
        }
    }

    /// CLI exit code contract.
    #[must_use]
    pub fn exit_code(&self) -> i32 {
        match self {
            Self::InvalidRequest(_)
            | Self::Protocol(_)
            | Self::InvalidParams(_)
            | Self::MethodNotFound(_)
            | Self::Json(_) => 2,
            Self::Unauthorized(_) => 3,
            Self::NotFound(_) => 4,
            Self::AlreadyRunning(_) => 5,
            Self::Remote { code, reason, .. } => exit_code_for_wire(code, reason),
            Self::Io(_) | Self::Timeout(_) | Self::Other(_) => 1,
        }
    }

    /// Convert to the serializable wire error object.
    #[must_use]
    pub fn wire(&self) -> WireError {
        let message = match self {
            Self::Remote { message, .. } => message.clone(),
            other => other.to_string(),
        };
        WireError {
            code: self.code().to_string(),
            message,
            reason: self.reason().to_string(),
        }
    }
}

impl From<CoreError> for BridgeError {
    fn from(err: CoreError) -> Self {
        let reason = err.reason();
        Self::Remote {
            code: reason.clone(),
            message: err.to_string(),
            reason,
        }
    }
}

impl From<WireError> for BridgeError {
    fn from(error: WireError) -> Self {
        Self::Remote {
            code: error.code,
            message: error.message,
            reason: error.reason,
        }
    }
}

impl Serialize for BridgeError {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        self.wire().serialize(serializer)
    }
}

fn exit_code_for_wire(code: &str, reason: &str) -> i32 {
    let code = code.to_ascii_lowercase();
    let reason = reason.to_ascii_lowercase();
    if code == "not_found" || reason == "notfound" {
        4
    } else if code == "conflict" || reason == "conflict" {
        5
    } else if matches!(
        code.as_str(),
        "approval_required" | "approvalrequired" | "approval"
    ) || reason == "approvalrequired"
    {
        6
    } else if matches!(
        code.as_str(),
        "invalid_params"
            | "invalid_request"
            | "method_not_found"
            | "protocol_mismatch"
            | "invalidargument"
            | "kubeconfigerror"
    ) || matches!(reason.as_str(), "invalidargument" | "kubeconfigerror")
    {
        2
    } else if code == "unauthorized" || matches!(reason.as_str(), "unauthorized" | "forbidden") {
        3
    } else {
        1
    }
}

/// Constant-time-ish string comparison for bearer tokens.
pub(crate) fn token_matches(expected: &str, provided: &str) -> bool {
    let expected = expected.as_bytes();
    let provided = provided.as_bytes();
    if expected.len() != provided.len() {
        return false;
    }
    let mut diff = 0u8;
    for (a, b) in expected.iter().zip(provided.iter()) {
        diff |= a ^ b;
    }
    diff == 0
}

/// Read one newline-delimited frame without buffering more than `limit` bytes.
pub(crate) async fn read_line_bounded<R: tokio::io::AsyncBufRead + Unpin>(
    reader: &mut R,
    limit: usize,
) -> std::io::Result<Option<Vec<u8>>> {
    use tokio::io::AsyncBufReadExt;

    let mut buf = Vec::new();
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            return if buf.is_empty() {
                Ok(None)
            } else {
                Ok(Some(buf))
            };
        }
        if let Some(pos) = available.iter().position(|byte| *byte == b'\n') {
            if buf.len() + pos > limit {
                reader.consume(pos + 1);
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("message exceeds {limit} bytes"),
                ));
            }
            buf.extend_from_slice(&available[..pos]);
            reader.consume(pos + 1);
            if buf.last() == Some(&b'\r') {
                buf.pop();
            }
            return Ok(Some(buf));
        }
        let len = available.len();
        if buf.len() + len > limit {
            reader.consume(len);
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("message exceeds {limit} bytes"),
            ));
        }
        buf.extend_from_slice(available);
        reader.consume(len);
    }
}

pub(crate) fn now_ts() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}
