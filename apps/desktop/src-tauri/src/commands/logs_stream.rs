//! streaming pod logs backed by `kubectl logs` (follow supported).

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use freelens_core::CoreError;
use serde_json::{Map, Value, json};
use tauri::{AppHandle, Emitter, State};
use uuid::Uuid;

use crate::commands::{ApiError, ApiResult, non_empty, util};

type SharedChild = Arc<Mutex<Child>>;

struct LogStreamHandle {
    child: SharedChild,
    cancelled: Arc<AtomicBool>,
}

/// Managed state for active log streams: stream_id -> child handle.
#[derive(Clone, Default)]
pub struct LogStreams {
    inner: Arc<Mutex<BTreeMap<String, LogStreamHandle>>>,
}

/// Build `kubectl logs` argv for the given stream options.
#[allow(clippy::too_many_arguments)]
pub(crate) fn logs_args(
    namespace: &str,
    pod: &str,
    context: Option<&str>,
    kubeconfig: Option<&str>,
    container: Option<&str>,
    tail_lines: Option<u32>,
    timestamps: bool,
    previous: bool,
    follow: bool,
) -> Vec<String> {
    let mut args = Vec::new();
    crate::commands::push_kubectl_scope(&mut args, context, kubeconfig);
    args.extend([
        "logs".to_string(),
        pod.to_string(),
        "-n".to_string(),
        namespace.to_string(),
    ]);
    if let Some(container) = container.map(str::trim).filter(|c| !c.is_empty()) {
        args.push("--container".to_string());
        args.push(container.to_string());
    }
    if let Some(tail_lines) = tail_lines {
        args.push(format!("--tail={tail_lines}"));
    }
    if timestamps {
        args.push("--timestamps".to_string());
    }
    if previous {
        args.push("--previous".to_string());
    }
    if follow {
        args.push("--follow".to_string());
    }
    args
}

fn logs_payload(
    stream_id: &str,
    chunk: Option<String>,
    done: bool,
    error: Option<String>,
) -> Value {
    let mut map = Map::new();
    map.insert(
        "stream_id".to_string(),
        Value::String(stream_id.to_string()),
    );
    if let Some(chunk) = chunk {
        map.insert("chunk".to_string(), Value::String(chunk));
    }
    map.insert("done".to_string(), Value::Bool(done));
    if let Some(error) = error {
        map.insert("error".to_string(), Value::String(error));
    }
    Value::Object(map)
}

fn read_stderr_capped<R: Read>(mut reader: R, limit: usize) -> String {
    let mut buf = [0u8; 1024];
    let mut collected: Vec<u8> = Vec::new();
    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if collected.len() < limit {
                    let take = (limit - collected.len()).min(n);
                    collected.extend_from_slice(&buf[..take]);
                }
            }
            Err(_) => break,
        }
    }
    String::from_utf8_lossy(&collected).to_string()
}

/// Start a `kubectl logs` stream and return its UUID stream id.
#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub fn logs_stream_start(
    app: AppHandle,
    state: State<'_, LogStreams>,
    context: Option<String>,
    namespace: String,
    pod: String,
    container: Option<String>,
    tail_lines: Option<u32>,
    timestamps: bool,
    previous: bool,
    follow: bool,
) -> ApiResult<String> {
    let namespace = util::validate_token_arg(&namespace, "namespace")?;
    let pod = util::validate_token_arg(&pod, "pod")?;
    let (kubeconfig_path, context) = crate::commands::resolve_kubectl_scope(context)?;
    let kubeconfig = kubeconfig_path
        .as_ref()
        .map(|path| path.to_string_lossy().to_string());
    let container = non_empty(container);
    let binary = util::kubectl_binary();
    let args = logs_args(
        &namespace,
        &pod,
        context.as_deref(),
        kubeconfig.as_deref(),
        container.as_deref(),
        tail_lines,
        timestamps,
        previous,
        follow,
    );

    let mut command = Command::new(&binary);
    command
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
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
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| util::other("failed to capture kubectl logs stdout"))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| util::other("failed to capture kubectl logs stderr"))?;

    let stream_id = Uuid::new_v4().to_string();
    let child = Arc::new(Mutex::new(child));
    let cancelled = Arc::new(AtomicBool::new(false));
    {
        let mut map = state
            .inner
            .lock()
            .map_err(|_| util::other("log stream state lock poisoned"))?;
        map.insert(
            stream_id.clone(),
            LogStreamHandle {
                child: child.clone(),
                cancelled: cancelled.clone(),
            },
        );
    }

    let stderr_handle = std::thread::spawn(move || read_stderr_capped(stderr, 8192));
    let app_handle = app.clone();
    let stream_id_thread = stream_id.clone();
    let child_for_thread = child;
    let cancelled_for_thread = cancelled;
    let state_inner = state.inner.clone();
    let _ = std::thread::Builder::new()
        .name(format!("freelens-logs-{stream_id}"))
        .spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut buf = Vec::new();
            let mut read_error: Option<String> = None;
            loop {
                buf.clear();
                match reader.read_until(b'\n', &mut buf) {
                    Ok(0) => break,
                    Ok(_) => {
                        let text = String::from_utf8_lossy(&buf);
                        let redacted = freelens_core::redact_text(&text);
                        let _ = app_handle.emit(
                            "logs-stream",
                            logs_payload(&stream_id_thread, Some(redacted), false, None),
                        );
                    }
                    Err(err) => {
                        read_error = Some(format!("failed reading kubectl logs output: {err}"));
                        break;
                    }
                }
            }

            let status = loop {
                let polled = {
                    let mut guard = match child_for_thread.lock() {
                        Ok(guard) => guard,
                        Err(poisoned) => poisoned.into_inner(),
                    };
                    guard.try_wait()
                };
                match polled {
                    Ok(Some(status)) => break Ok(status),
                    Ok(None) => std::thread::sleep(Duration::from_millis(25)),
                    Err(err) => break Err(err),
                }
            };

            let stderr_text = stderr_handle.join().unwrap_or_default();
            let mut error = read_error;
            match status {
                Ok(status) => {
                    if !status.success() && !cancelled_for_thread.load(Ordering::Relaxed) {
                        let detail = if stderr_text.trim().is_empty() {
                            format!("kubectl logs exited with status {status}")
                        } else {
                            stderr_text.trim().to_string()
                        };
                        error.get_or_insert_with(|| freelens_core::redact_text(&detail));
                    }
                }
                Err(err) => {
                    error.get_or_insert_with(|| format!("failed waiting for kubectl logs: {err}"));
                }
            }

            let _ = app_handle.emit(
                "logs-stream",
                logs_payload(&stream_id_thread, None, true, error),
            );
            if let Ok(mut map) = state_inner.lock() {
                map.remove(&stream_id_thread);
            }
        });

    Ok(stream_id)
}

/// Stop a running log stream by killing its kubectl child.
#[tauri::command]
pub fn logs_stream_stop(state: State<'_, LogStreams>, stream_id: String) -> ApiResult<Value> {
    let id = util::require_non_empty(&stream_id, "stream_id")?;
    let removed = state.inner.lock().ok().and_then(|mut map| map.remove(&id));
    let mut stopped = false;
    if let Some(handle) = removed {
        handle.cancelled.store(true, Ordering::Relaxed);
        let mut guard = match handle.child.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        stopped = guard.kill().is_ok();
        if !stopped && let Ok(Some(_)) = guard.try_wait() {
            stopped = true;
        }
    }
    Ok(json!({ "stream_id": id, "stopped": stopped }))
}

pub(crate) fn shutdown_all(state: &LogStreams) {
    let drained_map = match state.inner.lock() {
        Ok(mut map) => std::mem::take(&mut *map),
        Err(poisoned) => {
            let mut guard = poisoned.into_inner();
            std::mem::take(&mut *guard)
        }
    };
    for handle in drained_map.into_values() {
        handle.cancelled.store(true, Ordering::Relaxed);
        let mut guard = match handle.child.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        let _ = guard.kill();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_kubectl_logs_args_in_contract_order() {
        assert_eq!(
            logs_args("shop", "api-1", None, None, None, None, false, false, false),
            vec!["logs", "api-1", "-n", "shop"]
        );
        assert_eq!(
            logs_args(
                "shop",
                "api-1",
                Some("kind-dev"),
                Some("/state/kubeconfigs/abc.yaml"),
                Some("app"),
                Some(200),
                true,
                true,
                true,
            ),
            vec![
                "--kubeconfig",
                "/state/kubeconfigs/abc.yaml",
                "--context",
                "kind-dev",
                "logs",
                "api-1",
                "-n",
                "shop",
                "--container",
                "app",
                "--tail=200",
                "--timestamps",
                "--previous",
                "--follow",
            ]
        );
        // Blank optional values are omitted.
        assert_eq!(
            logs_args(
                "default",
                "pod",
                Some("  "),
                Some(" "),
                Some(""),
                Some(0),
                false,
                false,
                true
            ),
            vec!["logs", "pod", "-n", "default", "--tail=0", "--follow"]
        );
    }

    #[test]
    fn payload_shape_has_optional_fields_only_when_present() {
        let chunk = logs_payload("s1", Some("hello\n".to_string()), false, None);
        assert_eq!(chunk["stream_id"], json!("s1"));
        assert_eq!(chunk["chunk"], json!("hello\n"));
        assert_eq!(chunk["done"], json!(false));
        assert!(chunk.get("error").is_none());

        let done = logs_payload("s1", None, true, Some("boom".to_string()));
        assert_eq!(done["done"], json!(true));
        assert_eq!(done["error"], json!("boom"));
        assert!(done.get("chunk").is_none());
    }
}
