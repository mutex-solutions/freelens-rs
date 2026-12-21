//! PTY terminal sessions (local shell or `kubectl exec -it`).

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use serde_json::{Map, Value, json};
use tauri::{AppHandle, Emitter, State};
use uuid::Uuid;

use crate::commands::{ApiResult, non_empty, util};

type PtyChild = Box<dyn Child + Send + Sync>;
type SharedPtyChild = Arc<Mutex<PtyChild>>;

struct PtySession {
    master: Box<dyn MasterPty + Send>,
    writer: Box<dyn Write + Send>,
    child: SharedPtyChild,
}

/// Managed state for active PTY sessions: terminal_id -> session.
#[derive(Clone, Default)]
pub struct Terminals {
    inner: Arc<Mutex<BTreeMap<String, PtySession>>>,
}

/// Choose the local shell program: explicit arg, then `$SHELL`, then
/// `/bin/bash` when present, otherwise `/bin/sh`.
pub(crate) fn choose_local_shell(
    explicit: Option<&str>,
    env_shell: Option<&str>,
    bash_exists: bool,
) -> String {
    if let Some(shell) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        return shell.to_string();
    }
    if let Some(shell) = env_shell.map(str::trim).filter(|s| !s.is_empty()) {
        return shell.to_string();
    }
    if bash_exists {
        "/bin/bash".to_string()
    } else {
        "/bin/sh".to_string()
    }
}

/// Build `kubectl ... exec -it` argv (shell-free, one argv element per token).
pub(crate) fn pod_exec_argv(
    context: Option<&str>,
    namespace: Option<&str>,
    pod: &str,
    container: Option<&str>,
    shell: Option<&str>,
) -> Vec<String> {
    let mut args = Vec::new();
    if let Some(context) = context.map(str::trim).filter(|c| !c.is_empty()) {
        args.push("--context".to_string());
        args.push(context.to_string());
    }
    if let Some(namespace) = namespace.map(str::trim).filter(|n| !n.is_empty()) {
        args.push("-n".to_string());
        args.push(namespace.to_string());
    }
    args.push("exec".to_string());
    args.push("-it".to_string());
    args.push(pod.to_string());
    if let Some(container) = container.map(str::trim).filter(|c| !c.is_empty()) {
        args.push("-c".to_string());
        args.push(container.to_string());
    }
    args.push("--".to_string());
    let shell = shell
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("sh");
    args.push(shell.to_string());
    args
}

fn terminal_payload(
    terminal_id: &str,
    data: Option<String>,
    done: bool,
    exit_code: Option<i32>,
    error: Option<String>,
) -> Value {
    let mut map = Map::new();
    map.insert(
        "terminal_id".to_string(),
        Value::String(terminal_id.to_string()),
    );
    if let Some(data) = data {
        map.insert("data".to_string(), Value::String(data));
    }
    map.insert("done".to_string(), Value::Bool(done));
    if let Some(exit_code) = exit_code {
        map.insert("exit_code".to_string(), Value::Number(exit_code.into()));
    }
    if let Some(error) = error {
        map.insert("error".to_string(), Value::String(error));
    }
    Value::Object(map)
}

fn spawn_reader_thread(
    app: AppHandle,
    sessions: Arc<Mutex<BTreeMap<String, PtySession>>>,
    terminal_id: String,
    mut reader: Box<dyn Read + Send>,
    child: SharedPtyChild,
) {
    let _ = std::thread::Builder::new()
        .name(format!("freelens-pty-{terminal_id}"))
        .spawn(move || {
            let mut buf = [0u8; 8192];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        let data = String::from_utf8_lossy(&buf[..n]).to_string();
                        let _ = app.emit(
                            "terminal-output",
                            terminal_payload(&terminal_id, Some(data), false, None, None),
                        );
                    }
                    Err(_) => break,
                }
            }

            let status_result = loop {
                let polled = {
                    let mut guard = match child.lock() {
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
            let (exit_code, error) = match status_result {
                Ok(status) => (Some(status.exit_code() as i32), None),
                Err(err) => (
                    None,
                    Some(format!("failed waiting for terminal process: {err}")),
                ),
            };
            let _ = app.emit(
                "terminal-output",
                terminal_payload(&terminal_id, None, true, exit_code, error),
            );
            if let Ok(mut map) = sessions.lock() {
                map.remove(&terminal_id);
            }
        });
}

/// Create a PTY terminal (local shell, or kubectl exec into a pod).
#[tauri::command]
pub fn terminal_create(
    app: AppHandle,
    state: State<'_, Terminals>,
    context: Option<String>,
    namespace: Option<String>,
    pod: Option<String>,
    container: Option<String>,
    shell: Option<String>,
) -> ApiResult<String> {
    let context = non_empty(context);
    let namespace = non_empty(namespace);
    let container = non_empty(container);
    let shell = non_empty(shell);
    let pod = non_empty(pod);

    let (program, args) = if let Some(pod_name) = pod.as_deref() {
        let pod_name = util::validate_token_arg(pod_name, "pod")?;
        let namespace_name = namespace
            .as_deref()
            .map(|ns| util::validate_token_arg(ns, "namespace"))
            .transpose()?;
        let container_name = container
            .as_deref()
            .map(|name| util::validate_token_arg(name, "container"))
            .transpose()?;
        let shell_token = match shell.as_deref() {
            Some(shell) => util::validate_token_arg(shell, "shell")?,
            None => "sh".to_string(),
        };
        let binary = util::kubectl_binary();
        let args = pod_exec_argv(
            context.as_deref(),
            namespace_name.as_deref(),
            &pod_name,
            container_name.as_deref(),
            Some(&shell_token),
        );
        (binary, args)
    } else {
        let env_shell = std::env::var("SHELL").ok();
        let bash_exists = std::path::Path::new("/bin/bash").exists();
        let program = choose_local_shell(shell.as_deref(), env_shell.as_deref(), bash_exists);
        (program, Vec::new())
    };

    let pty_system = native_pty_system();
    let pair = pty_system
        .openpty(PtySize {
            rows: 24,
            cols: 80,
            pixel_width: 0,
            pixel_height: 0,
        })
        .map_err(|err| util::other(format!("failed to open pty: {err}")))?;

    let mut command = CommandBuilder::new(&program);
    command.args(&args);
    command.env("TERM", "xterm-256color");
    let child = pair.slave.spawn_command(command).map_err(|err| {
        if pod.is_some() {
            util::other(format!(
                "failed to spawn {program:?} {}: {err}",
                args.join(" ")
            ))
        } else {
            util::other(format!("failed to spawn terminal shell {program:?}: {err}"))
        }
    })?;
    drop(pair.slave);

    let master = pair.master;
    let reader = master
        .try_clone_reader()
        .map_err(|err| util::other(format!("failed to open pty reader: {err}")))?;
    let writer = master
        .take_writer()
        .map_err(|err| util::other(format!("failed to open pty writer: {err}")))?;

    let terminal_id = Uuid::new_v4().to_string();
    let child: SharedPtyChild = Arc::new(Mutex::new(child));
    {
        let mut map = state
            .inner
            .lock()
            .map_err(|_| util::other("terminal state lock poisoned"))?;
        map.insert(
            terminal_id.clone(),
            PtySession {
                master,
                writer,
                child: child.clone(),
            },
        );
    }
    spawn_reader_thread(app, state.inner.clone(), terminal_id.clone(), reader, child);
    Ok(terminal_id)
}

/// Write input bytes to a PTY terminal.
#[tauri::command]
pub fn terminal_write(
    state: State<'_, Terminals>,
    terminal_id: String,
    data: String,
) -> ApiResult<Value> {
    let id = util::require_non_empty(&terminal_id, "terminal_id")?;
    let mut map = state
        .inner
        .lock()
        .map_err(|_| util::other("terminal state lock poisoned"))?;
    let session = map
        .get_mut(&id)
        .ok_or_else(|| util::not_found(format!("terminal {id:?}")))?;
    session.writer.write_all(data.as_bytes())?;
    session.writer.flush()?;
    Ok(json!({ "terminal_id": id, "written": data.len() }))
}

/// Resize a PTY terminal.
#[tauri::command]
pub fn terminal_resize(
    state: State<'_, Terminals>,
    terminal_id: String,
    cols: u16,
    rows: u16,
) -> ApiResult<Value> {
    let id = util::require_non_empty(&terminal_id, "terminal_id")?;
    if cols == 0 || rows == 0 {
        return Err(util::invalid_argument(
            "terminal cols and rows must be greater than zero",
        ));
    }
    let map = state
        .inner
        .lock()
        .map_err(|_| util::other("terminal state lock poisoned"))?;
    let session = map
        .get(&id)
        .ok_or_else(|| util::not_found(format!("terminal {id:?}")))?;
    session
        .master
        .resize(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        })
        .map_err(|err| util::other(format!("failed to resize terminal: {err}")))?;
    Ok(json!({ "terminal_id": id, "cols": cols, "rows": rows, "ok": true }))
}

/// Close a PTY terminal, killing its child process.
#[tauri::command]
pub fn terminal_close(state: State<'_, Terminals>, terminal_id: String) -> ApiResult<Value> {
    let id = util::require_non_empty(&terminal_id, "terminal_id")?;
    let removed = state.inner.lock().ok().and_then(|mut map| map.remove(&id));
    let closed = if let Some(session) = removed {
        {
            let mut child = match session.child.lock() {
                Ok(child) => child,
                Err(poisoned) => poisoned.into_inner(),
            };
            let _ = child.kill();
        }
        drop(session);
        true
    } else {
        false
    };
    Ok(json!({ "terminal_id": id, "closed": closed }))
}

pub(crate) fn shutdown_all(state: &Terminals) {
    let drained_map = match state.inner.lock() {
        Ok(mut map) => std::mem::take(&mut *map),
        Err(poisoned) => {
            let mut guard = poisoned.into_inner();
            std::mem::take(&mut *guard)
        }
    };
    for session in drained_map.into_values() {
        let mut child = match session.child.lock() {
            Ok(child) => child,
            Err(poisoned) => poisoned.into_inner(),
        };
        let _ = child.kill();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chooses_local_shell_in_priority_order() {
        assert_eq!(
            choose_local_shell(Some("/bin/zsh"), Some("/bin/bash"), true),
            "/bin/zsh"
        );
        assert_eq!(
            choose_local_shell(Some("  "), Some("/usr/bin/fish"), true),
            "/usr/bin/fish"
        );
        assert_eq!(choose_local_shell(None, None, true), "/bin/bash");
        assert_eq!(choose_local_shell(None, Some(""), true), "/bin/bash");
        assert_eq!(choose_local_shell(None, None, false), "/bin/sh");
    }

    #[test]
    fn builds_pod_exec_argv_without_shell_interpolation() {
        assert_eq!(
            pod_exec_argv(Some("kind-dev"), Some("shop"), "api-1", Some("app"), None),
            vec![
                "--context",
                "kind-dev",
                "-n",
                "shop",
                "exec",
                "-it",
                "api-1",
                "-c",
                "app",
                "--",
                "sh",
            ]
        );
        assert_eq!(
            pod_exec_argv(None, None, "api-1", None, Some("/bin/bash")),
            vec!["exec", "-it", "api-1", "--", "/bin/bash"]
        );
        // A shell string stays a single argv token (no splitting on spaces).
        assert_eq!(
            pod_exec_argv(None, Some("ns"), "pod", None, Some("sh -c id")),
            vec!["-n", "ns", "exec", "-it", "pod", "--", "sh -c id"]
        );
    }

    #[test]
    fn payload_shape_includes_optional_fields_when_present() {
        let data = terminal_payload("t1", Some("hi".to_string()), false, None, None);
        assert_eq!(data["terminal_id"], json!("t1"));
        assert_eq!(data["data"], json!("hi"));
        assert_eq!(data["done"], json!(false));
        assert!(data.get("exit_code").is_none());

        let done = terminal_payload("t1", None, true, Some(0), None);
        assert_eq!(done["done"], json!(true));
        assert_eq!(done["exit_code"], json!(0));
        assert!(done.get("data").is_none());

        let errored = terminal_payload("t1", None, true, None, Some("bad".to_string()));
        assert_eq!(errored["error"], json!("bad"));
    }
}
