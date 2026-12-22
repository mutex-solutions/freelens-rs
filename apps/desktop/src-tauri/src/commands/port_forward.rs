//! port-forward manager backed by `kubectl port-forward`.

use std::collections::BTreeMap;
use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use freelens_core::CoreError;
use serde_json::{Map, Value, json};
use tauri::{AppHandle, Emitter, State};
use uuid::Uuid;

use crate::commands::{ApiError, ApiResult, util};

struct ForwardRecord {
    id: String,
    local_port: u16,
    remote_port: u16,
    namespace: String,
    kind: String,
    name: String,
    context: Option<String>,
    status: String,
    message: Option<String>,
    child: Arc<Mutex<Child>>,
    stderr: Arc<Mutex<String>>,
}

/// Managed state for active port-forwards.
#[derive(Clone, Default)]
pub struct PortForwards {
    inner: Arc<Mutex<BTreeMap<String, Arc<Mutex<ForwardRecord>>>>>,
}

/// Build `kubectl [--context ...] -n ns port-forward --address 127.0.0.1 ...`.
pub(crate) fn port_forward_args(
    context: Option<&str>,
    kubeconfig: Option<&str>,
    namespace: &str,
    kind: &str,
    name: &str,
    local_port: u16,
    remote_port: u16,
) -> Vec<String> {
    let mut args = Vec::new();
    crate::commands::push_kubectl_scope(&mut args, context, kubeconfig);
    args.push("-n".to_string());
    args.push(namespace.to_string());
    args.push("port-forward".to_string());
    args.push("--address".to_string());
    args.push("127.0.0.1".to_string());
    args.push(format!("{kind}/{name}"));
    args.push(format!("{local_port}:{remote_port}"));
    args
}

fn forward_value(record: &ForwardRecord) -> Value {
    json!({
        "id": record.id,
        "local_port": record.local_port,
        "remote_port": record.remote_port,
        "namespace": record.namespace,
        "kind": record.kind,
        "name": record.name,
        "context": record.context,
        "status": record.status,
    })
}

fn forward_payload(id: &str, status: &str, message: Option<String>) -> Value {
    let mut map = Map::new();
    map.insert("id".to_string(), Value::String(id.to_string()));
    map.insert("status".to_string(), Value::String(status.to_string()));
    if let Some(message) = message {
        map.insert("message".to_string(), Value::String(message));
    }
    Value::Object(map)
}

fn emit_forward(app: &AppHandle, id: &str, status: &str, message: Option<String>) {
    let _ = app.emit("port-forward-event", forward_payload(id, status, message));
}

fn pick_free_local_port() -> Result<u16, crate::commands::ApiError> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    Ok(port)
}

fn tcp_port_open(port: u16) -> bool {
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(150)).is_ok()
}

fn lock_record(
    record: &Arc<Mutex<ForwardRecord>>,
) -> Result<std::sync::MutexGuard<'_, ForwardRecord>, crate::commands::ApiError> {
    record
        .lock()
        .map_err(|_| util::other("port-forward record lock poisoned"))
}

fn drain_stderr(stderr: std::process::ChildStderr, buffer: Arc<Mutex<String>>) {
    let mut reader = std::io::BufReader::new(stderr);
    let mut buf = [0u8; 1024];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if let Ok(mut text) = buffer.lock()
                    && text.len() < 8192
                {
                    let take = (8192 - text.len()).min(n);
                    text.push_str(&String::from_utf8_lossy(&buf[..take]));
                }
            }
            Err(_) => break,
        }
    }
}

fn stderr_text(record: &ForwardRecord) -> String {
    record
        .stderr
        .lock()
        .map(|text| text.trim().to_string())
        .unwrap_or_default()
}

/// Start a port-forward and wait up to ~8 seconds for it to accept TCP connections.
#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub async fn port_forward_start(
    app: AppHandle,
    state: State<'_, PortForwards>,
    context: Option<String>,
    namespace: String,
    kind: String,
    name: String,
    local_port: Option<u16>,
    remote_port: u16,
) -> ApiResult<Value> {
    let namespace = util::validate_token_arg(&namespace, "namespace")?;
    let kind = util::validate_token_arg(&kind, "kind")?;
    let name = util::validate_token_arg(&name, "name")?;
    if remote_port == 0 {
        return Err(util::invalid_argument(
            "remote_port must be between 1 and 65535",
        ));
    }
    let (kubeconfig_path, context) = crate::commands::resolve_kubectl_scope(context)?;
    let kubeconfig = kubeconfig_path
        .as_ref()
        .map(|path| path.to_string_lossy().to_string());
    let local_port = match local_port {
        Some(port) if port > 0 => port,
        _ => pick_free_local_port()?,
    };
    let binary = util::kubectl_binary();
    let args = port_forward_args(
        context.as_deref(),
        kubeconfig.as_deref(),
        &namespace,
        &kind,
        &name,
        local_port,
        remote_port,
    );

    let mut command = Command::new(&binary);
    command
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    let mut child = command.spawn().map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            util::command_not_found(&binary, "KUBECTL_BIN")
        } else {
            ApiError::from(CoreError::Io(err))
        }
    })?;
    let stderr_buffer = Arc::new(Mutex::new(String::new()));
    if let Some(stderr) = child.stderr.take() {
        let buffer = stderr_buffer.clone();
        let _ = std::thread::Builder::new()
            .name("freelens-port-forward-stderr".to_string())
            .spawn(move || drain_stderr(stderr, buffer));
    }

    let id = Uuid::new_v4().to_string();
    let record = Arc::new(Mutex::new(ForwardRecord {
        id: id.clone(),
        local_port,
        remote_port,
        namespace,
        kind,
        name,
        context,
        status: "starting".to_string(),
        message: None,
        child: Arc::new(Mutex::new(child)),
        stderr: stderr_buffer,
    }));
    {
        let mut map = state
            .inner
            .lock()
            .map_err(|_| util::other("port-forward state lock poisoned"))?;
        map.insert(id.clone(), record.clone());
    }
    emit_forward(&app, &id, "starting", None);

    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    loop {
        let exited = {
            let rec = lock_record(&record)?;
            let mut child = match rec.child.lock() {
                Ok(child) => child,
                Err(poisoned) => poisoned.into_inner(),
            };
            match child.try_wait() {
                Ok(Some(status)) => Some(Ok(status)),
                Ok(None) => None,
                Err(err) => Some(Err(err)),
            }
        };
        if let Some(result) = exited {
            let message = {
                let rec = lock_record(&record)?;
                let detail = stderr_text(&rec);
                match result {
                    Ok(status) => {
                        if detail.is_empty() {
                            format!("kubectl port-forward exited with {status}")
                        } else {
                            format!("kubectl port-forward exited with {status}: {detail}")
                        }
                    }
                    Err(err) => format!("kubectl port-forward failed: {err}"),
                }
            };
            let message = freelens_core::redact_text(&message);
            {
                let mut rec = lock_record(&record)?;
                rec.status = "error".to_string();
                rec.message = Some(message.clone());
            }
            emit_forward(&app, &id, "error", Some(message));
            let rec = lock_record(&record)?;
            return Ok(forward_value(&rec));
        }
        if tcp_port_open(local_port) {
            {
                let mut rec = lock_record(&record)?;
                rec.status = "running".to_string();
                rec.message = None;
            }
            emit_forward(&app, &id, "running", None);
            let rec = lock_record(&record)?;
            return Ok(forward_value(&rec));
        }
        if tokio::time::Instant::now() >= deadline {
            let message =
                "timed out waiting for kubectl port-forward to start listening".to_string();
            {
                let mut rec = lock_record(&record)?;
                if let Ok(mut child) = rec.child.lock() {
                    let _ = child.kill();
                }
                rec.status = "error".to_string();
                rec.message = Some(message.clone());
            }
            emit_forward(&app, &id, "error", Some(message));
            let rec = lock_record(&record)?;
            return Ok(forward_value(&rec));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Stop a port-forward and kill its kubectl child.
#[tauri::command]
pub fn port_forward_stop(
    app: AppHandle,
    state: State<'_, PortForwards>,
    id: String,
) -> ApiResult<Value> {
    let id = util::require_non_empty(&id, "id")?;
    let removed = state.inner.lock().ok().and_then(|mut map| map.remove(&id));
    let stopped = if let Some(record) = removed {
        let rec = lock_record(&record)?;
        if let Ok(mut child) = rec.child.lock() {
            let _ = child.kill();
            let _ = child.wait();
        }
        true
    } else {
        false
    };
    if stopped {
        emit_forward(&app, &id, "stopped", None);
    }
    Ok(json!({ "id": id, "stopped": stopped }))
}

/// List tracked port-forwards with their current status.
#[tauri::command]
pub fn port_forward_list(state: State<'_, PortForwards>) -> ApiResult<Vec<Value>> {
    let records: Vec<Arc<Mutex<ForwardRecord>>> = {
        let map = state
            .inner
            .lock()
            .map_err(|_| util::other("port-forward state lock poisoned"))?;
        map.values().cloned().collect()
    };
    let mut out = Vec::with_capacity(records.len());
    for record in records {
        let mut rec = lock_record(&record)?;
        if rec.status == "running" || rec.status == "starting" {
            let exited = match rec.child.lock() {
                Ok(mut child) => child.try_wait(),
                Err(poisoned) => poisoned.into_inner().try_wait(),
            };
            if let Ok(Some(status)) = exited {
                rec.status = "error".to_string();
                rec.message = Some(format!("kubectl port-forward exited with {status}"));
            }
        }
        out.push(forward_value(&rec));
    }
    Ok(out)
}

pub(crate) fn shutdown_all(state: &PortForwards) {
    let drained_map = match state.inner.lock() {
        Ok(mut map) => std::mem::take(&mut *map),
        Err(poisoned) => {
            let mut guard = poisoned.into_inner();
            std::mem::take(&mut *guard)
        }
    };
    for record in drained_map.into_values() {
        let rec = match record.lock() {
            Ok(rec) => rec,
            Err(poisoned) => poisoned.into_inner(),
        };
        if let Ok(mut child) = rec.child.lock() {
            let _ = child.kill();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_port_forward_args_with_context() {
        assert_eq!(
            port_forward_args(
                Some("kind-dev"),
                Some("/state/kubeconfigs/abc.yaml"),
                "shop",
                "pod",
                "api-1",
                8080,
                80
            ),
            vec![
                "--kubeconfig",
                "/state/kubeconfigs/abc.yaml",
                "--context",
                "kind-dev",
                "-n",
                "shop",
                "port-forward",
                "--address",
                "127.0.0.1",
                "pod/api-1",
                "8080:80",
            ]
        );
        assert_eq!(
            port_forward_args(None, None, "default", "svc", "web", 9000, 8080),
            vec![
                "-n",
                "default",
                "port-forward",
                "--address",
                "127.0.0.1",
                "svc/web",
                "9000:8080",
            ]
        );
        assert_eq!(
            port_forward_args(Some("  "), Some(" "), "ns", "deployment", "api", 1, 2),
            vec![
                "-n",
                "ns",
                "port-forward",
                "--address",
                "127.0.0.1",
                "deployment/api",
                "1:2",
            ]
        );
    }

    #[test]
    fn payload_and_value_shapes_match_contract() {
        let record = ForwardRecord {
            id: "pf1".to_string(),
            local_port: 18080,
            remote_port: 80,
            namespace: "shop".to_string(),
            kind: "pod".to_string(),
            name: "api-1".to_string(),
            context: Some("kind-dev".to_string()),
            status: "running".to_string(),
            message: None,
            child: Arc::new(Mutex::new(
                Command::new("true")
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .expect("spawn true"),
            )),
            stderr: Arc::new(Mutex::new(String::new())),
        };
        let value = forward_value(&record);
        assert_eq!(value["id"], json!("pf1"));
        assert_eq!(value["local_port"], json!(18080));
        assert_eq!(value["remote_port"], json!(80));
        assert_eq!(value["namespace"], json!("shop"));
        assert_eq!(value["kind"], json!("pod"));
        assert_eq!(value["name"], json!("api-1"));
        assert_eq!(value["context"], json!("kind-dev"));
        assert_eq!(value["status"], json!("running"));
        assert_eq!(value.as_object().map(Map::len), Some(8));

        let event = forward_payload("pf1", "error", Some("boom".to_string()));
        assert_eq!(event["status"], json!("error"));
        assert_eq!(event["message"], json!("boom"));
        let plain = forward_payload("pf1", "running", None);
        assert!(plain.get("message").is_none());

        drop(record);
    }

    #[test]
    fn picks_a_free_local_port() {
        let port = pick_free_local_port().expect("free port");
        assert!(port > 0);
    }
}
