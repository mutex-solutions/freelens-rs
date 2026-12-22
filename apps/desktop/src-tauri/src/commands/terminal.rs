//! PTY terminal sessions (local shell or `kubectl exec -it`).

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use serde_json::{Map, Value, json};
use tauri::{AppHandle, Emitter, State};
use uuid::Uuid;

use crate::commands::{ApiResult, connect_uncached, non_empty, util};
use k8s_openapi::api::core::v1::Pod;
use kube::api::Api;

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
    kubeconfig: Option<&str>,
    namespace: Option<&str>,
    pod: &str,
    container: Option<&str>,
    shell: Option<&str>,
) -> Vec<String> {
    let mut args = Vec::new();
    crate::commands::push_kubectl_scope(&mut args, context, kubeconfig);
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

/// Build a fixed `kubectl exec -it ... -- nsenter ... /bin/sh` argv for an
/// approved node debug pod. All tokens are validated before this is called.
pub(crate) fn node_host_shell_argv(
    context: Option<&str>,
    kubeconfig: Option<&str>,
    namespace: Option<&str>,
    pod: &str,
    container: Option<&str>,
) -> Vec<String> {
    let mut args = Vec::new();
    crate::commands::push_kubectl_scope(&mut args, context, kubeconfig);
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
    args.extend(
        [
            "nsenter", "-t", "1", "-m", "-u", "-i", "-n", "-p", "--", "/bin/sh",
        ]
        .iter()
        .map(|value| (*value).to_string()),
    );
    args
}

pub(crate) const POD_SHELL_CANDIDATES: &[&str] =
    &["/bin/bash", "/bin/sh", "/bin/ash", "/usr/bin/bash", "sh"];

/// Build a bounded, non-interactive kubectl exec probe argv for one shell candidate.
pub(crate) fn pod_probe_argv(
    context: Option<&str>,
    kubeconfig: Option<&str>,
    namespace: Option<&str>,
    pod: &str,
    container: Option<&str>,
    candidate: &str,
) -> Vec<String> {
    let mut args = vec!["--request-timeout=8s".to_string()];
    crate::commands::push_kubectl_scope(&mut args, context, kubeconfig);
    if let Some(namespace) = namespace.map(str::trim).filter(|n| !n.is_empty()) {
        args.push("-n".to_string());
        args.push(namespace.to_string());
    }
    args.push("exec".to_string());
    args.push(pod.to_string());
    if let Some(container) = container.map(str::trim).filter(|c| !c.is_empty()) {
        args.push("-c".to_string());
        args.push(container.to_string());
    }
    args.push("--".to_string());
    args.push(candidate.to_string());
    args.push("-c".to_string());
    args.push("exit 0".to_string());
    args
}

fn candidate_missing(stderr: &str) -> bool {
    let lower = stderr.to_ascii_lowercase();
    lower.contains("executable file not found")
        || (lower.contains("exec: \"") && lower.contains("not found"))
        || lower.contains("no such file or directory")
        || lower.contains("command terminated with exit code 127")
}

/// Resolve the first usable shell in a pod using bounded probes. Only explicit
/// "candidate executable missing" errors fall through; auth/RBAC/transport,
/// missing pod/container and timeouts fail immediately.
fn resolve_pod_shell(
    binary: &str,
    context: Option<&str>,
    kubeconfig: Option<&str>,
    namespace: Option<&str>,
    pod: &str,
    container: Option<&str>,
) -> ApiResult<String> {
    for candidate in POD_SHELL_CANDIDATES {
        let args = pod_probe_argv(context, kubeconfig, namespace, pod, container, candidate);
        let mut command = std::process::Command::new(binary);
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
        let output = command.output().map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                util::command_not_found("kubectl", "KUBECTL_BIN")
            } else {
                util::other(format!("failed to probe pod shell: {err}"))
            }
        })?;
        if output.status.success() {
            return Ok((*candidate).to_string());
        }
        let stderr = String::from_utf8_lossy(&output.stderr);
        if candidate_missing(&stderr) {
            continue;
        }
        let detail = stderr
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .unwrap_or("kubectl exec failed");
        return Err(util::other(format!(
            "could not start a shell in pod {pod}: {detail}"
        )));
    }
    Err(util::other(format!(
        "no supported shell found in pod {pod} (tried {}). The container may be distroless; use Run command or Debug pod instead.",
        POD_SHELL_CANDIDATES.join(", ")
    )))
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
/// Pod shells default to Auto, probing common shells and using the first one
/// that exists in the container.
#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub async fn terminal_create(
    app: AppHandle,
    state: State<'_, Terminals>,
    context: Option<String>,
    namespace: Option<String>,
    pod: Option<String>,
    container: Option<String>,
    shell: Option<String>,
    host: Option<bool>,
    host_uid: Option<String>,
    host_node: Option<String>,
) -> ApiResult<String> {
    let context = non_empty(context);
    let namespace = non_empty(namespace);
    let container = non_empty(container);
    let shell = non_empty(shell);
    let pod = non_empty(pod);
    let host = host.unwrap_or(false);
    if host && pod.is_none() {
        return Err(util::invalid_argument(
            "host shell mode requires a debug pod",
        ));
    }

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
        let binary = util::kubectl_binary();
        let (kubeconfig_path, scoped_context) =
            crate::commands::resolve_kubectl_scope(context.clone())?;
        let kubeconfig = kubeconfig_path
            .as_ref()
            .map(|path| path.to_string_lossy().to_string());
        if host {
            let context_name = scoped_context
                .as_deref()
                .map(|value| util::validate_token_arg(value, "context"))
                .transpose()?;
            let Some(namespace_name) = namespace_name.as_deref() else {
                return Err(util::invalid_argument("host shell requires a namespace"));
            };
            let expected_uid = host_uid.as_deref().ok_or_else(|| {
                util::invalid_argument("host shell requires the approved pod uid")
            })?;
            let expected_uid = crate::commands::node_debug::validate_pod_uid(expected_uid)?;
            let expected_node = host_node
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| {
                    util::invalid_argument("host shell requires the approved node name")
                })?;
            let expected_node = util::validate_token_arg(expected_node, "node")?;
            let Some(container_name) = container_name.as_deref() else {
                return Err(util::invalid_argument(
                    "host shell requires the debug container name",
                ));
            };
            if container_name != "debug" {
                return Err(util::invalid_argument(
                    "host shell is only allowed for the debug container",
                ));
            }
            // Host nsenter mode is only allowed for the exact approved
            // node-debug Pod (labels + UID + node + privileged debug container).
            let session = connect_uncached(scoped_context.clone(), kubeconfig.clone()).await?;
            let pods: Api<Pod> = Api::namespaced(session.client().clone(), namespace_name);
            let pod_object = pods
                .get_opt(&pod_name)
                .await
                .map_err(|err| {
                    crate::commands::ApiError::from(freelens_core::CoreError::from(err))
                })?
                .ok_or_else(|| util::not_found(format!("pod {namespace_name}/{pod_name}")))?;
            if !crate::commands::node_debug::pod_matches_node_debug_identity(
                &pod_object,
                &expected_uid,
                &expected_node,
                container_name,
            ) {
                return Err(util::invalid_argument(
                    "refusing host shell: pod identity does not match the approved Freelens node-debug Pod",
                ));
            }
            let args = node_host_shell_argv(
                context_name.as_deref(),
                kubeconfig.as_deref(),
                Some(namespace_name),
                &pod_name,
                Some(container_name),
            );
            (binary, args)
        } else {
            let shell_token = match shell.as_deref() {
                Some(shell) if !shell.eq_ignore_ascii_case("auto") => {
                    util::validate_token_arg(shell, "shell")?
                }
                _ => {
                    let probe_binary = binary.clone();
                    let probe_context = scoped_context.clone();
                    let probe_kubeconfig = kubeconfig.clone();
                    let probe_namespace = namespace_name.clone();
                    let probe_pod = pod_name.clone();
                    let probe_container = container_name.clone();
                    tokio::task::spawn_blocking(move || {
                        resolve_pod_shell(
                            &probe_binary,
                            probe_context.as_deref(),
                            probe_kubeconfig.as_deref(),
                            probe_namespace.as_deref(),
                            &probe_pod,
                            probe_container.as_deref(),
                        )
                    })
                    .await
                    .map_err(|err| util::other(format!("shell detection task failed: {err}")))??
                }
            };
            let args = pod_exec_argv(
                scoped_context.as_deref(),
                kubeconfig.as_deref(),
                namespace_name.as_deref(),
                &pod_name,
                container_name.as_deref(),
                Some(&shell_token),
            );
            (binary, args)
        }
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
    fn node_host_shell_argv_is_fixed() {
        let args = node_host_shell_argv(
            Some("dev"),
            Some("/state/kubeconfigs/abc.yaml"),
            Some("default"),
            "freelens-node-debug-1",
            Some("debug"),
        );
        assert_eq!(
            args,
            vec![
                "--kubeconfig",
                "/state/kubeconfigs/abc.yaml",
                "--context",
                "dev",
                "-n",
                "default",
                "exec",
                "-it",
                "freelens-node-debug-1",
                "-c",
                "debug",
                "--",
                "nsenter",
                "-t",
                "1",
                "-m",
                "-u",
                "-i",
                "-n",
                "-p",
                "--",
                "/bin/sh"
            ]
        );
    }

    #[test]
    fn probe_argv_is_bounded_and_shell_free() {
        let args = pod_probe_argv(
            Some("dev"),
            Some("/state/kubeconfigs/abc.yaml"),
            Some("shop"),
            "api-1",
            Some("app"),
            "/bin/bash",
        );
        assert_eq!(
            args,
            vec![
                "--request-timeout=8s",
                "--kubeconfig",
                "/state/kubeconfigs/abc.yaml",
                "--context",
                "dev",
                "-n",
                "shop",
                "exec",
                "api-1",
                "-c",
                "app",
                "--",
                "/bin/bash",
                "-c",
                "exit 0"
            ]
        );
        assert!(candidate_missing(
            "OCI runtime exec failed: exec failed: unable to start container process: exec: \"/bin/bash\": executable file not found in $PATH"
        ));
        assert!(!candidate_missing(
            "Error from server (Forbidden): pods \"api-1\" is forbidden"
        ));
    }

    #[test]
    fn builds_pod_exec_argv_without_shell_interpolation() {
        assert_eq!(
            pod_exec_argv(
                Some("kind-dev"),
                Some("/state/kubeconfigs/abc.yaml"),
                Some("shop"),
                "api-1",
                Some("app"),
                None,
            ),
            vec![
                "--kubeconfig",
                "/state/kubeconfigs/abc.yaml",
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
            pod_exec_argv(None, None, None, "api-1", None, Some("/bin/bash")),
            vec!["exec", "-it", "api-1", "--", "/bin/bash"]
        );
        // A shell string stays a single argv token (no splitting on spaces).
        assert_eq!(
            pod_exec_argv(None, None, Some("ns"), "pod", None, Some("sh -c id")),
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
