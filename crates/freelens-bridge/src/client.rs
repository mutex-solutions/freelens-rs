//! Typed client helpers for talking to a running bridge over its socket/pipe.

use std::path::Path;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncWriteExt, BufReader};
use uuid::Uuid;

use crate::PROTOCOL;
use crate::config::{default_socket_path, default_token_path};
use crate::protocol::{BridgeError, MAX_MESSAGE_BYTES, WireError, read_line_bounded};

/// Default timeout for a single request/response round trip.
pub const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(120);

/// Send one request and wait for its response using the default timeout.
pub async fn request(
    socket_path: &Path,
    token_path: &Path,
    method: &str,
    params: Value,
) -> Result<Value, BridgeError> {
    request_with_timeout(
        socket_path,
        token_path,
        method,
        params,
        DEFAULT_REQUEST_TIMEOUT,
    )
    .await
}

/// Send one request using the default socket/token paths from the environment.
pub async fn request_default(method: &str, params: Value) -> Result<Value, BridgeError> {
    request(
        &default_socket_path(),
        &default_token_path(),
        method,
        params,
    )
    .await
}

/// Send one request with an explicit overall timeout for connect/write/read.
pub async fn request_with_timeout(
    socket_path: &Path,
    token_path: &Path,
    method: &str,
    params: Value,
    timeout: Duration,
) -> Result<Value, BridgeError> {
    let token = tokio::fs::read_to_string(token_path)
        .await
        .map_err(|err| BridgeError::Io(format!("read token {}: {err}", token_path.display())))?;
    let token = token.trim();
    if token.is_empty() {
        return Err(BridgeError::Unauthorized(format!(
            "bridge token file {} is empty",
            token_path.display()
        )));
    }
    let id = format!("req_{}", Uuid::new_v4().simple());
    let envelope = json!({
        "protocol": PROTOCOL,
        "id": id,
        "token": token,
        "method": method,
        "params": params,
    });
    let mut line =
        serde_json::to_vec(&envelope).map_err(|err| BridgeError::Json(err.to_string()))?;
    line.push(b'\n');

    let exchange = async {
        let mut stream = crate::transport::connect(socket_path)
            .await
            .map_err(|err| BridgeError::Io(format!("connect {}: {err}", socket_path.display())))?;
        stream
            .write_all(&line)
            .await
            .map_err(|err| BridgeError::Io(format!("write request: {err}")))?;
        stream
            .flush()
            .await
            .map_err(|err| BridgeError::Io(format!("flush request: {err}")))?;
        let mut reader = BufReader::new(stream);
        let response_line = read_line_bounded(&mut reader, MAX_MESSAGE_BYTES)
            .await
            .map_err(|err| BridgeError::Io(format!("read response: {err}")))?;
        let Some(response_line) = response_line else {
            return Err(BridgeError::Protocol(
                "bridge closed connection without a response".to_string(),
            ));
        };
        parse_response(&response_line, &id)
    };

    match tokio::time::timeout(timeout, exchange).await {
        Ok(result) => result,
        Err(_) => Err(BridgeError::Timeout(format!(
            "request `{method}` timed out after {} ms",
            timeout.as_millis()
        ))),
    }
}

/// Whether a healthy bridge is listening at the given socket with this token.
pub async fn is_running(socket_path: &Path, token_path: &Path) -> bool {
    matches!(
        request_with_timeout(
            socket_path,
            token_path,
            "health",
            json!({}),
            Duration::from_millis(1500),
        )
        .await,
        Ok(data) if data.get("ok").and_then(Value::as_bool) == Some(true)
    )
}

/// Whether a healthy bridge is running at the default environment paths.
pub async fn is_running_default() -> bool {
    is_running(&default_socket_path(), &default_token_path()).await
}

/// Wait for a plan approval using default paths and `approvals.wait`.
///
/// The request timeout is `timeout_secs + 5` seconds so the server-side poll
/// deadline reports the structured `timeout` error first.
pub async fn wait_for_approval(plan_id: &str, timeout_secs: u64) -> Result<Value, BridgeError> {
    let socket_path = default_socket_path();
    let token_path = default_token_path();
    let timeout = Duration::from_secs(timeout_secs.saturating_add(5));
    request_with_timeout(
        &socket_path,
        &token_path,
        "approvals.wait",
        json!({
            "plan_id": plan_id,
            "timeout_seconds": timeout_secs,
        }),
        timeout,
    )
    .await
}

fn parse_response(line: &[u8], expected_id: &str) -> Result<Value, BridgeError> {
    let response: Value = serde_json::from_slice(line)
        .map_err(|err| BridgeError::Protocol(format!("invalid JSON response: {err}")))?;
    let Some(object) = response.as_object() else {
        return Err(BridgeError::Protocol(
            "response is not a JSON object".to_string(),
        ));
    };
    let protocol = object.get("protocol").and_then(Value::as_str);
    if protocol != Some(PROTOCOL) {
        return Err(BridgeError::Protocol(format!(
            "unexpected response protocol {protocol:?}"
        )));
    }
    let response_id = object.get("id").and_then(Value::as_str);
    if response_id != Some(expected_id) {
        return Err(BridgeError::Protocol(format!(
            "response id mismatch: expected {expected_id:?}, got {response_id:?}"
        )));
    }
    let ok = object
        .get("ok")
        .and_then(Value::as_bool)
        .ok_or_else(|| BridgeError::Protocol("response is missing boolean `ok`".to_string()))?;
    if ok {
        Ok(object.get("data").cloned().unwrap_or(Value::Null))
    } else {
        let error = object.get("error").cloned().unwrap_or(Value::Null);
        let wire: WireError = serde_json::from_value(error)
            .map_err(|err| BridgeError::Protocol(format!("invalid error payload: {err}")))?;
        Err(BridgeError::from(wire))
    }
}
