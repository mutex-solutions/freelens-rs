//! Bridge server, connection lifecycle and event streaming.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use freelens_core::write_private_file;
use serde::Serialize;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt, BufReader, ReadHalf, WriteHalf};
use tokio::sync::{broadcast, oneshot, watch};
use tokio::task::JoinHandle;

use crate::PROTOCOL;
use crate::config::{BridgeConfig, generate_token};
use crate::lock::{LockGuard, acquire_lock};
use crate::methods::dispatch;
use crate::protocol::{
    BridgeError, BridgeEvent, ErrResponse, EventEnvelope, MAX_MESSAGE_BYTES, OkResponse,
    read_line_bounded, token_matches,
};
use crate::transport::{self, TransportStream};

/// Handle to a running bridge server. Dropping or calling [`shutdown`] stops it.
///
/// [`shutdown`]: BridgeHandle::shutdown
pub struct BridgeHandle {
    pub socket_path: PathBuf,
    pub token_path: PathBuf,
    pub protocol: &'static str,
    events: broadcast::Sender<BridgeEvent>,
    shutdown_tx: Option<oneshot::Sender<()>>,
    join: Option<JoinHandle<()>>,
    lock: LockGuard,
}

impl BridgeHandle {
    /// Subscribe to server events (`client.connected`, `plan.created`, ...).
    #[must_use]
    pub fn subscribe(&self) -> broadcast::Receiver<BridgeEvent> {
        self.events.subscribe()
    }

    /// Stop the server, wait for the accept loop and remove socket/token files.
    pub async fn shutdown(mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        if let Some(join) = self.join.take() {
            let _ = join.await;
        }
        let _ = std::fs::remove_file(&self.socket_path);
        let _ = std::fs::remove_file(&self.token_path);
        self.lock.release();
    }
}

impl Drop for BridgeHandle {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        self.lock.release();
    }
}

impl std::fmt::Debug for BridgeHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BridgeHandle")
            .field("socket_path", &self.socket_path)
            .field("token_path", &self.token_path)
            .field("protocol", &self.protocol)
            .finish_non_exhaustive()
    }
}

pub(crate) struct ServerState {
    pub(crate) config: BridgeConfig,
    pub(crate) token: String,
    pub(crate) started: Instant,
    pub(crate) events: broadcast::Sender<BridgeEvent>,
    pub(crate) active_clients: Arc<AtomicUsize>,
    pub(crate) shutdown_tx: watch::Sender<bool>,
    pub(crate) next_client_id: AtomicU64,
}

/// Start the bridge server on `config.socket_path` and return its handle.
pub async fn start_server(config: BridgeConfig) -> Result<BridgeHandle, BridgeError> {
    let socket_path = config.socket_path.clone();
    let token_path = config.token_path.clone();
    let lock_path = config.lock_path();

    prepare_parent_dir(&socket_path)?;
    let lock = acquire_lock(&lock_path, &socket_path)?;
    #[cfg(unix)]
    if std::fs::symlink_metadata(&socket_path).is_ok() {
        if probe_existing(&socket_path, &token_path).await {
            return Err(BridgeError::AlreadyRunning(
                socket_path.display().to_string(),
            ));
        }
        match std::fs::remove_file(&socket_path) {
            Ok(()) => {
                tracing::debug!(socket = %socket_path.display(), "removed stale bridge socket");
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => {
                return Err(BridgeError::Io(format!(
                    "remove stale socket {}: {err}",
                    socket_path.display()
                )));
            }
        }
    }

    let token = generate_token();
    write_private_file(&token_path, token.as_bytes()).map_err(|err| {
        BridgeError::Io(format!("write token file {}: {err}", token_path.display()))
    })?;
    let listener = match transport::bind(&socket_path) {
        Ok(listener) => listener,
        Err(err) => {
            let _ = std::fs::remove_file(&token_path);
            #[cfg(windows)]
            if is_pipe_conflict(&err) {
                return Err(BridgeError::AlreadyRunning(
                    socket_path.display().to_string(),
                ));
            }
            return Err(BridgeError::Io(format!(
                "bind {}: {err}",
                socket_path.display()
            )));
        }
    };
    #[cfg(unix)]
    if let Err(err) = set_mode(&socket_path, 0o600) {
        drop(listener);
        let _ = std::fs::remove_file(&socket_path);
        let _ = std::fs::remove_file(&token_path);
        return Err(err);
    }

    let (events_tx, _) = broadcast::channel(256);
    let (shutdown_tx, mut shutdown_rx) = oneshot::channel::<()>();
    let (shutdown_watch_tx, _) = watch::channel(false);
    let state = Arc::new(ServerState {
        config,
        token,
        started: Instant::now(),
        events: events_tx.clone(),
        active_clients: Arc::new(AtomicUsize::new(0)),
        shutdown_tx: shutdown_watch_tx,
        next_client_id: AtomicU64::new(0),
    });
    let loop_state = Arc::clone(&state);
    let join = tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = &mut shutdown_rx => break,
                accepted = listener.accept() => {
                    match accepted {
                        Ok((stream, peer_uid)) => {
                            let connection_state = Arc::clone(&loop_state);
                            tokio::spawn(async move {
                                handle_connection(stream, peer_uid, connection_state).await;
                            });
                        }
                        Err(err) => {
                            tracing::warn!(%err, "bridge accept failed");
                            tokio::time::sleep(Duration::from_millis(50)).await;
                        }
                    }
                }
            }
        }
        let _ = loop_state.shutdown_tx.send(true);
        #[cfg(unix)]
        let _ = std::fs::remove_file(&loop_state.config.socket_path);
        let _ = std::fs::remove_file(&loop_state.config.token_path);
        tracing::debug!("bridge server stopped");
    });

    tracing::debug!(socket = %socket_path.display(), "bridge listening");
    Ok(BridgeHandle {
        socket_path,
        token_path,
        protocol: PROTOCOL,
        events: events_tx,
        shutdown_tx: Some(shutdown_tx),
        join: Some(join),
        lock,
    })
}

fn prepare_parent_dir(path: &Path) -> Result<(), BridgeError> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)
            .map_err(|err| BridgeError::Io(format!("create {}: {err}", parent.display())))?;
        set_mode(parent, 0o700)?;
    }
    Ok(())
}

fn set_mode(path: &Path, mode: u32) -> Result<(), BridgeError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
            .map_err(|err| BridgeError::Io(format!("chmod {mode:o} {}: {err}", path.display())))
    }
    #[cfg(not(unix))]
    {
        let _ = (path, mode);
        Ok(())
    }
}

#[cfg(unix)]
async fn probe_existing(socket_path: &Path, token_path: &Path) -> bool {
    matches!(
        crate::client::request_with_timeout(
            socket_path,
            token_path,
            "health",
            json!({}),
            Duration::from_millis(1000),
        )
        .await,
        Ok(data) if data.get("ok").and_then(Value::as_bool) == Some(true)
    )
}

/// Broadcast a bridge event; ignored when no subscriber exists.
pub(crate) fn broadcast_event(events: &broadcast::Sender<BridgeEvent>, kind: &str, data: Value) {
    let _ = events.send(BridgeEvent::new(kind, data));
}

async fn handle_connection(
    stream: TransportStream,
    peer_uid: Option<u32>,
    state: Arc<ServerState>,
) {
    #[cfg(unix)]
    {
        let Some(peer_uid) = peer_uid else {
            tracing::warn!("cannot read bridge peer credentials");
            return;
        };
        let Some(own_uid) = current_uid() else {
            tracing::warn!("cannot determine current uid; rejecting bridge connection");
            return;
        };
        if peer_uid != own_uid {
            tracing::warn!(
                peer_uid,
                own_uid,
                "rejecting bridge connection from another user"
            );
            return;
        }
    }
    #[cfg(not(unix))]
    {
        // Windows named pipes do not expose Unix peer credentials; the
        // per-launch bearer token is the primary authentication check.
        let _ = peer_uid;
    }

    let client_id = state.next_client_id.fetch_add(1, Ordering::Relaxed) + 1;
    let connected = state.active_clients.fetch_add(1, Ordering::SeqCst) + 1;
    broadcast_event(
        &state.events,
        "client.connected",
        json!({"client_id": client_id, "clients": connected}),
    );

    let (read_half, mut writer) = tokio::io::split(stream);
    let mut reader = BufReader::new(read_half);
    loop {
        let line = match read_line_bounded(&mut reader, MAX_MESSAGE_BYTES).await {
            Ok(Some(line)) => line,
            Ok(None) => break,
            Err(err) if err.kind() == std::io::ErrorKind::InvalidData => {
                let error = BridgeError::InvalidRequest(err.to_string());
                let _ = send_error(&mut writer, &Value::Null, &error).await;
                break;
            }
            Err(err) => {
                tracing::debug!(%err, "bridge read failed");
                break;
            }
        };
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        match parse_request(&line, &state.token) {
            Err((id, error)) => {
                if send_error(&mut writer, &id, &error).await.is_err() {
                    break;
                }
            }
            Ok(request) => {
                if request.method == "events.subscribe" {
                    let receiver = state.events.subscribe();
                    let data = json!({"subscribed": true, "protocol": PROTOCOL});
                    if send_ok(&mut writer, &request.id, &data).await.is_err() {
                        break;
                    }
                    stream_events(&mut reader, &mut writer, &state, receiver).await;
                    break;
                }
                match dispatch(&state, &request.method, &request.params).await {
                    Ok(data) => {
                        if send_ok(&mut writer, &request.id, &data).await.is_err() {
                            break;
                        }
                    }
                    Err(error) => {
                        tracing::debug!(
                            method = %request.method,
                            code = error.code(),
                            "bridge method failed"
                        );
                        if send_error(&mut writer, &request.id, &error).await.is_err() {
                            break;
                        }
                    }
                }
            }
        }
    }

    let remaining = state
        .active_clients
        .fetch_sub(1, Ordering::SeqCst)
        .saturating_sub(1);
    broadcast_event(
        &state.events,
        "client.disconnected",
        json!({"client_id": client_id, "clients": remaining}),
    );
}

struct ParsedRequest {
    id: Value,
    method: String,
    params: Value,
}

fn parse_request(line: &[u8], expected_token: &str) -> Result<ParsedRequest, (Value, BridgeError)> {
    let value: Value = serde_json::from_slice(line).map_err(|err| {
        (
            Value::Null,
            BridgeError::InvalidRequest(format!("invalid JSON: {err}")),
        )
    })?;
    let Some(object) = value.as_object() else {
        return Err((
            Value::Null,
            BridgeError::InvalidRequest("request must be a JSON object".to_string()),
        ));
    };
    let id = object.get("id").cloned().unwrap_or(Value::Null);
    let protocol = object.get("protocol").and_then(Value::as_str);
    if protocol != Some(PROTOCOL) {
        let message = match protocol {
            Some(other) => format!("unsupported protocol {other:?}; expected {PROTOCOL}"),
            None => format!("missing protocol; expected {PROTOCOL}"),
        };
        return Err((id, BridgeError::Protocol(message)));
    }
    let provided_token = object.get("token").and_then(Value::as_str);
    if !provided_token.is_some_and(|token| token_matches(expected_token, token)) {
        return Err((
            id,
            BridgeError::Unauthorized("invalid or missing bridge token".to_string()),
        ));
    }
    let id_valid = match &id {
        Value::String(text) => !text.is_empty(),
        Value::Number(_) => true,
        _ => false,
    };
    if !id_valid {
        return Err((
            id,
            BridgeError::InvalidRequest("missing or invalid request id".to_string()),
        ));
    }
    let Some(method) = object
        .get("method")
        .and_then(Value::as_str)
        .filter(|method| !method.is_empty())
    else {
        return Err((
            id,
            BridgeError::InvalidRequest("missing request method".to_string()),
        ));
    };
    let params = match object.get("params") {
        None | Some(Value::Null) => json!({}),
        Some(value @ Value::Object(_)) => value.clone(),
        Some(_) => {
            return Err((
                id,
                BridgeError::InvalidParams("params must be a JSON object".to_string()),
            ));
        }
    };
    Ok(ParsedRequest {
        id,
        method: method.to_string(),
        params,
    })
}

async fn send_ok(
    writer: &mut WriteHalf<TransportStream>,
    id: &Value,
    data: &Value,
) -> std::io::Result<()> {
    let response = OkResponse {
        protocol: PROTOCOL,
        id,
        ok: true,
        data,
    };
    write_json_line(writer, &response).await
}

async fn send_error(
    writer: &mut WriteHalf<TransportStream>,
    id: &Value,
    error: &BridgeError,
) -> std::io::Result<()> {
    let wire = error.wire();
    let response = ErrResponse {
        protocol: PROTOCOL,
        id,
        ok: false,
        error: &wire,
    };
    write_json_line(writer, &response).await
}

async fn write_json_line<T: Serialize>(
    writer: &mut WriteHalf<TransportStream>,
    value: &T,
) -> std::io::Result<()> {
    let mut bytes = serde_json::to_vec(value)
        .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))?;
    bytes.push(b'\n');
    writer.write_all(&bytes).await?;
    writer.flush().await
}

async fn stream_events(
    reader: &mut BufReader<ReadHalf<TransportStream>>,
    writer: &mut WriteHalf<TransportStream>,
    state: &ServerState,
    mut receiver: broadcast::Receiver<BridgeEvent>,
) {
    let mut shutdown = state.shutdown_tx.subscribe();
    if *shutdown.borrow() {
        return;
    }
    let mut scratch = [0u8; 64];
    loop {
        tokio::select! {
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    break;
                }
            }
            received = receiver.recv() => {
                match received {
                    Ok(event) => {
                        let envelope = EventEnvelope {
                            protocol: PROTOCOL,
                            event: "bridge.event",
                            data: &event,
                        };
                        if write_json_line(writer, &envelope).await.is_err() {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(skipped)) => {
                        tracing::debug!(skipped, "bridge event subscriber lagged");
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
            read = reader.read(&mut scratch) => {
                match read {
                    Ok(0) => break,
                    Ok(_) => {}
                    Err(_) => break,
                }
            }
        }
    }
}

#[cfg(unix)]
fn current_uid() -> Option<u32> {
    // SAFETY: geteuid has no preconditions and cannot fail.
    Some(unsafe { libc::geteuid() })
}

#[cfg(windows)]
fn is_pipe_conflict(err: &std::io::Error) -> bool {
    matches!(
        err.kind(),
        std::io::ErrorKind::AlreadyExists | std::io::ErrorKind::PermissionDenied
    )
}
