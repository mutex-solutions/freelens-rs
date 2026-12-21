//! Remote pod operations: exec, attach, file copy and port-forward.

use std::io::{Cursor, IsTerminal};
use std::net::SocketAddr;
use std::path::Path;
use std::time::Duration;

use futures::SinkExt;
use k8s_openapi::api::core::v1::Pod;
use kube::api::{Api, AttachParams};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::oneshot;

use crate::catalog::ResourceCatalog;
use crate::error::{CoreError, Result};
use crate::logs::resolve_single_container;
use crate::resources::{ResourceQuery, get_resource, list_resources};
use crate::session::Session;

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ExecOptions {
    pub container: Option<String>,
    pub timeout: Option<Duration>,
    pub max_output_bytes: usize,
}

impl Default for ExecOptions {
    fn default() -> Self {
        Self {
            container: None,
            timeout: Some(Duration::from_secs(45)),
            max_output_bytes: 64 * 1024,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ExecResult {
    pub pod: String,
    pub namespace: String,
    pub container: Option<String>,
    pub stdout: String,
    pub stderr: String,
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub truncated: bool,
    pub omitted_bytes: usize,
}

async fn read_capped<R: AsyncRead + Unpin>(
    mut reader: R,
    max_bytes: usize,
) -> (Vec<u8>, bool, usize) {
    let mut buf = vec![0u8; 8192];
    let mut head = Vec::new();
    let mut omitted = 0usize;
    let mut truncated = false;
    loop {
        match reader.read(&mut buf).await {
            Ok(0) => break,
            Ok(n) => {
                if head.len() < max_bytes {
                    let take = (max_bytes - head.len()).min(n);
                    head.extend_from_slice(&buf[..take]);
                    if take < n {
                        omitted += n - take;
                        truncated = true;
                    }
                } else {
                    omitted += n;
                    truncated = true;
                }
            }
            Err(err) => {
                tracing::debug!(%err, "remote output reader ended with error");
                break;
            }
        }
    }
    (head, truncated, omitted)
}

fn status_exit_code(
    status: Option<k8s_openapi::apimachinery::pkg::apis::meta::v1::Status>,
) -> Option<i32> {
    let Some(status) = status else {
        return Some(0);
    };
    if status.status.as_deref() == Some("Success") {
        return Some(0);
    }
    if let Some(message) = status.message.as_deref()
        && let Some(rest) = message.rsplit("exit code").next()
        && let Ok(code) = rest
            .trim()
            .trim_end_matches('.')
            .split_whitespace()
            .next()
            .unwrap_or("")
            .parse::<i32>()
    {
        return Some(code);
    }
    Some(1)
}

async fn wait_interactive(
    session: &Session,
    namespace: &str,
    pod: &str,
    container: Option<String>,
    argv: Option<Vec<String>>,
    tty: bool,
) -> Result<i32> {
    let mut attach = if tty {
        AttachParams::interactive_tty()
    } else {
        AttachParams {
            stdin: true,
            stdout: true,
            stderr: true,
            tty: false,
            ..AttachParams::default()
        }
    };
    attach.container = container;
    let api: Api<Pod> = Api::namespaced(session.client().clone(), namespace);
    let mut process = match argv {
        Some(argv) => api.exec(pod, argv, &attach).await?,
        None => api.attach(pod, &attach).await?,
    };
    let status_fut = process.take_status();
    if tty
        && let Some(mut resize) = process.terminal_size()
        && let Ok((width, height)) = crossterm::terminal::size()
    {
        let _ = resize.send(kube::api::TerminalSize { width, height }).await;
    }
    let stdin_writer = process.stdin();
    let stdout_reader = process.stdout();
    let stderr_reader = process.stderr();

    let raw_guard = if tty && std::io::stdin().is_terminal() && std::io::stdout().is_terminal() {
        Some(RawModeGuard::enable())
    } else {
        None
    };

    let stdin_task = tokio::spawn(async move {
        if let Some(mut writer) = stdin_writer {
            let mut reader = tokio::io::stdin();
            let _ = tokio::io::copy(&mut reader, &mut writer).await;
            let _ = writer.shutdown().await;
        }
    });
    let stdout_task = tokio::spawn(async move {
        if let Some(mut reader) = stdout_reader {
            let mut writer = tokio::io::stdout();
            let _ = tokio::io::copy(&mut reader, &mut writer).await;
            let _ = writer.flush().await;
        }
    });
    let stderr_task = tokio::spawn(async move {
        if let Some(mut reader) = stderr_reader {
            let mut writer = tokio::io::stderr();
            let _ = tokio::io::copy(&mut reader, &mut writer).await;
            let _ = writer.flush().await;
        }
    });

    let join_result = process.join().await;
    stdin_task.abort();
    let _ = stdout_task.await;
    let _ = stderr_task.await;
    drop(raw_guard);
    join_result.map_err(|err| CoreError::Other(format!("attached process error: {err}")))?;
    let status = match status_fut {
        Some(fut) => fut.await,
        None => None,
    };
    Ok(status_exit_code(status).unwrap_or(0))
}

struct RawModeGuard;

impl RawModeGuard {
    fn enable() -> Self {
        let _ = crossterm::terminal::enable_raw_mode();
        Self
    }
}

impl Drop for RawModeGuard {
    fn drop(&mut self) {
        let _ = crossterm::terminal::disable_raw_mode();
    }
}

/// Interactive exec into a pod container (wires stdin/stdout/stderr and raw TTY mode).
pub async fn exec_interactive(
    session: &Session,
    namespace: &str,
    pod: &str,
    container: Option<&str>,
    argv: Vec<String>,
    tty: bool,
) -> Result<i32> {
    let container = resolve_single_container(session, namespace, pod, container).await?;
    wait_interactive(session, namespace, pod, container, Some(argv), tty).await
}

/// Interactive attach to a pod container.
pub async fn attach_interactive(
    session: &Session,
    namespace: &str,
    pod: &str,
    container: Option<&str>,
    tty: bool,
) -> Result<i32> {
    let container = resolve_single_container(session, namespace, pod, container).await?;
    wait_interactive(session, namespace, pod, container, None, tty).await
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal exec helper carries all attach/timeout options"
)]
async fn exec_capture_bytes(
    session: &Session,
    namespace: &str,
    pod: &str,
    container: Option<String>,
    argv: Vec<String>,
    input: Option<Vec<u8>>,
    timeout: Option<Duration>,
    max_output_bytes: usize,
) -> Result<(Vec<u8>, Vec<u8>, Option<i32>, bool, bool, usize)> {
    let mut attach = AttachParams {
        container,
        stdin: input.is_some(),
        stdout: true,
        stderr: true,
        tty: false,
        max_stdin_buf_size: Some(64 * 1024),
        max_stdout_buf_size: Some(64 * 1024),
        max_stderr_buf_size: Some(64 * 1024),
    };
    if attach.max_stdout_buf_size.is_none() {
        attach.max_stdout_buf_size = Some(64 * 1024);
    }
    let api: Api<Pod> = Api::namespaced(session.client().clone(), namespace);
    let mut process = api.exec(pod, argv, &attach).await?;
    let status_fut = process.take_status();
    let stdin_writer = process.stdin();
    let stdout_reader = process.stdout();
    let stderr_reader = process.stderr();
    let cap = max_output_bytes.max(1024);

    let stdin_task = tokio::spawn(async move {
        if let (Some(mut writer), Some(input)) = (stdin_writer, input) {
            if let Err(err) = writer.write_all(&input).await {
                tracing::debug!(%err, "exec stdin write failed");
            }
            let _ = writer.shutdown().await;
        }
    });

    let run = async move {
        let stdout_fut = async {
            match stdout_reader {
                Some(reader) => read_capped(reader, cap).await,
                None => (Vec::new(), false, 0),
            }
        };
        let stderr_fut = async {
            match stderr_reader {
                Some(reader) => read_capped(reader, cap).await,
                None => (Vec::new(), false, 0),
            }
        };
        let (stdout, stderr, join_result) = tokio::join!(stdout_fut, stderr_fut, process.join());
        (stdout, stderr, join_result)
    };
    let result = match timeout {
        Some(timeout) => tokio::time::timeout(timeout, run).await.ok(),
        None => Some(run.await),
    };
    let Some((stdout, stderr, join_result)) = result else {
        stdin_task.abort();
        return Ok((Vec::new(), Vec::new(), None, true, false, 0));
    };
    stdin_task.abort();
    join_result.map_err(|err| CoreError::Other(format!("attached process error: {err}")))?;
    let status = match status_fut {
        Some(fut) => fut.await,
        None => None,
    };
    let exit_code = status_exit_code(status);
    let truncated = stdout.1 || stderr.1;
    let omitted = stdout.2 + stderr.2;
    let timed_out = false;
    Ok((stdout.0, stderr.0, exit_code, timed_out, truncated, omitted))
}

/// Non-interactive exec with optional timeout and bounded output.
pub async fn exec_non_interactive(
    session: &Session,
    namespace: &str,
    pod: &str,
    argv: Vec<String>,
    options: &ExecOptions,
) -> Result<ExecResult> {
    if argv.is_empty() {
        return Err(CoreError::InvalidArgument(
            "exec requires a command after `--`".to_string(),
        ));
    }
    if !argv.iter().any(|arg| !arg.is_empty()) {
        return Err(CoreError::InvalidArgument(
            "exec command cannot be empty".to_string(),
        ));
    }
    let container =
        resolve_single_container(session, namespace, pod, options.container.as_deref()).await?;
    let (stdout, stderr, exit_code, timed_out, truncated, omitted) = exec_capture_bytes(
        session,
        namespace,
        pod,
        container.clone(),
        argv,
        None,
        options.timeout,
        options.max_output_bytes,
    )
    .await?;
    Ok(ExecResult {
        pod: pod.to_string(),
        namespace: namespace.to_string(),
        container,
        stdout: String::from_utf8_lossy(&stdout).to_string(),
        stderr: String::from_utf8_lossy(&stderr).to_string(),
        exit_code,
        timed_out,
        truncated,
        omitted_bytes: omitted,
    })
}

/// Handle to a running port-forward listener and its background task.
pub struct PortForwardHandle {
    pub local_addr: SocketAddr,
    pub pod_name: String,
    pub pod_namespace: String,
    pub remote_port: u16,
    shutdown: Option<oneshot::Sender<()>>,
    task: Option<tokio::task::JoinHandle<()>>,
}

impl PortForwardHandle {
    pub async fn stop(mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
        if let Some(task) = self.task.take() {
            let _ = tokio::time::timeout(Duration::from_secs(2), task).await;
        }
    }
}

fn selector_from_match_labels(value: &serde_json::Value, path: &[&str]) -> Option<String> {
    let mut current = value;
    for segment in path {
        current = current.get(*segment)?;
    }
    let object = current.as_object()?;
    if object.is_empty() {
        return None;
    }
    Some(
        object
            .iter()
            .filter_map(|(k, v)| v.as_str().map(|v| format!("{k}={v}")))
            .collect::<Vec<_>>()
            .join(","),
    )
}

async fn choose_pod_by_selector(
    session: &Session,
    catalog: &ResourceCatalog,
    namespace: &str,
    selector: &str,
) -> Result<(String, String)> {
    let pods_desc = catalog.resolve("pods")?;
    let query = ResourceQuery {
        label_selector: Some(selector.to_string()),
        ..ResourceQuery::default()
    };
    let listed = list_resources(session, &pods_desc, Some(namespace), &query).await?;
    let mut candidates: Vec<(String, String, bool)> = Vec::new();
    for pod in listed.items() {
        let value = serde_json::to_value(pod)?;
        let name = pod.metadata.name.clone().unwrap_or_default();
        let ns = pod
            .metadata
            .namespace
            .clone()
            .unwrap_or_else(|| namespace.to_string());
        let phase = value
            .get("status")
            .and_then(|s| s.get("phase"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        candidates.push((name, ns, phase == "Running"));
    }
    candidates.sort_by_key(|(_, _, running)| std::cmp::Reverse(*running));
    candidates
        .into_iter()
        .next()
        .map(|(name, ns, _)| (name, ns))
        .ok_or_else(|| CoreError::NotFound(format!("no pods found for selector {selector:?}")))
}

async fn resolve_forward_target(
    session: &Session,
    catalog: &ResourceCatalog,
    resource_query: &str,
    name: &str,
    namespace: Option<&str>,
    remote_port: u16,
) -> Result<(String, String, u16)> {
    let descriptor = catalog.resolve(resource_query)?;
    let namespace = if descriptor.namespaced {
        session.namespace_for(namespace, false)
    } else {
        None
    };
    match descriptor.kind.as_str() {
        "Pod" => {
            let pod = get_resource(session, &descriptor, name, namespace.as_deref(), false).await?;
            let ns = pod
                .metadata
                .namespace
                .clone()
                .or(namespace)
                .unwrap_or_else(|| session.default_namespace().to_string());
            Ok((name.to_string(), ns, remote_port))
        }
        "Service" => {
            let service =
                get_resource(session, &descriptor, name, namespace.as_deref(), false).await?;
            let value = serde_json::to_value(&service)?;
            let selector =
                selector_from_match_labels(&value, &["spec", "selector"]).ok_or_else(|| {
                    CoreError::InvalidArgument("service has no pod selector".to_string())
                })?;
            let ns = service
                .metadata
                .namespace
                .clone()
                .or(namespace)
                .unwrap_or_else(|| session.default_namespace().to_string());
            let (pod, pod_ns) = choose_pod_by_selector(session, catalog, &ns, &selector).await?;
            let mut resolved_port = remote_port;
            if let Some(ports) = value
                .get("spec")
                .and_then(|s| s.get("ports"))
                .and_then(serde_json::Value::as_array)
            {
                let service_port = ports.iter().find(|port| {
                    port.get("port").and_then(serde_json::Value::as_u64)
                        == Some(u64::from(remote_port))
                });
                if let Some(service_port) = service_port
                    && let Some(target) = service_port.get("targetPort")
                {
                    if let Some(port) = target.as_u64() {
                        resolved_port = port as u16;
                    } else if let Some(port_name) = target.as_str() {
                        let pod_obj: Api<Pod> = Api::namespaced(session.client().clone(), &pod_ns);
                        if let Ok(pod_object) = pod_obj.get(&pod).await
                            && let Some(spec) = pod_object.spec
                        {
                            for container in spec.containers {
                                if let Some(cports) = container.ports
                                    && let Some(cport) = cports
                                        .iter()
                                        .find(|cp| cp.name.as_deref() == Some(port_name))
                                {
                                    resolved_port = cport.container_port as u16;
                                    break;
                                }
                            }
                        }
                    }
                }
            }
            Ok((pod, pod_ns, resolved_port))
        }
        _ => {
            let object =
                get_resource(session, &descriptor, name, namespace.as_deref(), false).await?;
            let value = serde_json::to_value(&object)?;
            let selector = selector_from_match_labels(&value, &["spec", "selector", "matchLabels"])
                .ok_or_else(|| {
                    CoreError::InvalidArgument(format!("{} has no label selector", descriptor.kind))
                })?;
            let ns = object
                .metadata
                .namespace
                .clone()
                .or(namespace)
                .unwrap_or_else(|| session.default_namespace().to_string());
            let (pod, pod_ns) = choose_pod_by_selector(session, catalog, &ns, &selector).await?;
            Ok((pod, pod_ns, remote_port))
        }
    }
}

/// Start forwarding a local TCP port to a pod (or service/workload resolved to a pod).
#[expect(
    clippy::too_many_arguments,
    reason = "public port-forward API mirrors CLI arguments"
)]
pub async fn start_port_forward(
    session: &Session,
    catalog: &ResourceCatalog,
    resource_query: &str,
    name: &str,
    namespace: Option<&str>,
    local_port: u16,
    remote_port: u16,
    address: &str,
) -> Result<PortForwardHandle> {
    let (pod_name, pod_namespace, resolved_remote) = resolve_forward_target(
        session,
        catalog,
        resource_query,
        name,
        namespace,
        remote_port,
    )
    .await?;
    let listener = TcpListener::bind(format!("{address}:{local_port}"))
        .await
        .map_err(CoreError::Io)?;
    let local_addr = listener.local_addr().map_err(CoreError::Io)?;
    let (shutdown_tx, mut shutdown_rx) = oneshot::channel::<()>();
    let client = session.client().clone();
    let pod_for_task = pod_name.clone();
    let ns_for_task = pod_namespace.clone();
    let task = tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = &mut shutdown_rx => break,
                accepted = listener.accept() => {
                    match accepted {
                        Ok((mut tcp, _peer)) => {
                            let api: Api<Pod> = Api::namespaced(client.clone(), &ns_for_task);
                            let pod = pod_for_task.clone();
                            tokio::spawn(async move {
                                match api.portforward(&pod, &[resolved_remote]).await {
                                    Ok(mut forwarder) => {
                                        if let Some(mut stream) = forwarder.take_stream(resolved_remote) {
                                            let _ = tokio::io::copy_bidirectional(&mut tcp, &mut stream).await;
                                        }
                                    }
                                    Err(err) => {
                                        tracing::debug!(%err, "port-forward stream failed");
                                    }
                                }
                            });
                        }
                        Err(err) => {
                            tracing::debug!(%err, "port-forward accept failed");
                            break;
                        }
                    }
                }
            }
        }
    });
    Ok(PortForwardHandle {
        local_addr,
        pod_name,
        pod_namespace,
        remote_port: resolved_remote,
        shutdown: Some(shutdown_tx),
        task: Some(task),
    })
}

fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn split_remote_path(remote_path: &str) -> (String, String) {
    let trimmed = remote_path.trim_end_matches('/');
    let path = Path::new(trimmed);
    let parent = path
        .parent()
        .map(|p| p.to_string_lossy().to_string())
        .filter(|p| !p.is_empty())
        .unwrap_or_else(|| ".".to_string());
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "file".to_string());
    (parent, name)
}

/// Copy a local file or directory into a pod using tar over exec.
pub async fn copy_to_pod(
    session: &Session,
    namespace: &str,
    pod: &str,
    container: Option<&str>,
    local_path: &Path,
    remote_path: &str,
) -> Result<String> {
    if !local_path.exists() {
        return Err(CoreError::NotFound(format!(
            "local path {}",
            local_path.display()
        )));
    }
    let container = resolve_single_container(session, namespace, pod, container).await?;
    let mut builder = tar::Builder::new(Vec::new());
    let (parent, archive_base) = if local_path.is_dir() {
        let base = local_path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "dir".to_string());
        builder
            .append_dir_all(&base, local_path)
            .map_err(CoreError::Io)?;
        let parent = if remote_path.trim().is_empty() {
            ".".to_string()
        } else {
            remote_path.trim_end_matches('/').to_string()
        };
        (parent, base)
    } else {
        let (parent, remote_name) = if remote_path.ends_with('/') {
            let local_name = local_path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| "file".to_string());
            let parent = remote_path.trim_end_matches('/').to_string();
            (parent, local_name)
        } else {
            split_remote_path(remote_path)
        };
        builder
            .append_path_with_name(local_path, &remote_name)
            .map_err(CoreError::Io)?;
        (parent, remote_name)
    };
    let archive = builder.into_inner().map_err(CoreError::Io)?;
    let script = format!(
        "mkdir -p {} && tar -xf - -C {}",
        shell_quote(&parent),
        shell_quote(&parent)
    );
    let argv = vec!["sh".to_string(), "-c".to_string(), script];
    let (_stdout, stderr, exit_code, timed_out, _truncated, _omitted) = exec_capture_bytes(
        session,
        namespace,
        pod,
        container,
        argv,
        Some(archive),
        Some(Duration::from_secs(120)),
        64 * 1024,
    )
    .await?;
    if timed_out {
        return Err(CoreError::Timeout("copy to pod timed out".to_string()));
    }
    if exit_code.unwrap_or(1) != 0 {
        return Err(CoreError::Other(format!(
            "cp to pod failed (exit {:?}): {}",
            exit_code,
            String::from_utf8_lossy(&stderr).trim()
        )));
    }
    Ok(format!(
        "copied {} to {pod}:{} ({archive_base})",
        local_path.display(),
        if parent == "." {
            archive_base.clone()
        } else {
            format!("{parent}/{archive_base}")
        }
    ))
}

/// Copy a remote file or directory out of a pod into a local path using tar over exec.
pub async fn copy_from_pod(
    session: &Session,
    namespace: &str,
    pod: &str,
    container: Option<&str>,
    remote_path: &str,
    local_path: &Path,
) -> Result<String> {
    let container = resolve_single_container(session, namespace, pod, container).await?;
    let (parent, base) = split_remote_path(remote_path);
    let script = format!(
        "tar cf - -C {} {}",
        shell_quote(&parent),
        shell_quote(&base)
    );
    let argv = vec!["sh".to_string(), "-c".to_string(), script];
    let (stdout, stderr, exit_code, timed_out, _truncated, _omitted) = exec_capture_bytes(
        session,
        namespace,
        pod,
        container,
        argv,
        None,
        Some(Duration::from_secs(120)),
        usize::MAX,
    )
    .await?;
    if timed_out {
        return Err(CoreError::Timeout("copy from pod timed out".to_string()));
    }
    if exit_code.unwrap_or(1) != 0 {
        return Err(CoreError::Other(format!(
            "cp from pod failed (exit {:?}): {}",
            exit_code,
            String::from_utf8_lossy(&stderr).trim()
        )));
    }
    let mut archive = tar::Archive::new(Cursor::new(stdout));
    let entries = archive.entries().map_err(CoreError::Io)?;
    let mut files: Vec<(std::path::PathBuf, bool, Vec<u8>)> = Vec::new();
    for entry in entries {
        let mut entry = entry.map_err(CoreError::Io)?;
        let path = entry.path().map_err(CoreError::Io)?.into_owned();
        if path.is_absolute()
            || path.components().any(|c| {
                matches!(
                    c,
                    std::path::Component::ParentDir
                        | std::path::Component::RootDir
                        | std::path::Component::Prefix(_)
                )
            })
        {
            return Err(CoreError::Other(format!(
                "refusing unsafe archive entry {}",
                path.display()
            )));
        }
        let is_dir = entry.header().entry_type().is_dir();
        let mut bytes = Vec::new();
        if !is_dir {
            use std::io::Read;
            entry.read_to_end(&mut bytes).map_err(CoreError::Io)?;
        }
        files.push((path, is_dir, bytes));
    }
    if files.is_empty() {
        return Err(CoreError::NotFound(format!("remote path {remote_path:?}")));
    }
    let single_file = files.len() == 1 && !files[0].1;
    if single_file && !(local_path.exists() && local_path.is_dir()) {
        if let Some(parent) = local_path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(local_path, &files[0].2)?;
    } else {
        std::fs::create_dir_all(local_path)?;
        for (path, is_dir, bytes) in files {
            let relative = path
                .strip_prefix(&base)
                .map(|p| p.to_path_buf())
                .unwrap_or(path);
            if relative.as_os_str().is_empty() {
                continue;
            }
            let target = local_path.join(relative);
            if is_dir {
                std::fs::create_dir_all(&target)?;
            } else {
                if let Some(parent) = target.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                std::fs::write(&target, bytes)?;
            }
        }
    }
    Ok(format!(
        "copied {pod}:{remote_path} to {}",
        local_path.display()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_shell_paths() {
        assert_eq!(shell_quote("/tmp/a b"), "'/tmp/a b'");
        assert_eq!(shell_quote("it's"), "'it'\\''s'");
    }

    #[test]
    fn splits_remote_paths() {
        assert_eq!(
            split_remote_path("/tmp/file.txt"),
            ("/tmp".to_string(), "file.txt".to_string())
        );
        assert_eq!(
            split_remote_path("file.txt"),
            (".".to_string(), "file.txt".to_string())
        );
        assert_eq!(
            split_remote_path("/tmp/dir/"),
            ("/tmp".to_string(), "dir".to_string())
        );
    }

    #[test]
    fn parses_exit_code_from_status_message() {
        let status = k8s_openapi::apimachinery::pkg::apis::meta::v1::Status {
            status: Some("Failure".to_string()),
            message: Some(
                "command terminated with non-zero exit code: command terminated with exit code 42"
                    .to_string(),
            ),
            reason: Some("NonZeroExitCode".to_string()),
            code: Some(0),
            ..Default::default()
        };
        assert_eq!(status_exit_code(Some(status)), Some(42));
    }
}
