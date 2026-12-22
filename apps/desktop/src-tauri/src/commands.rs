//! Tauri 2 command surface for Freelens Rust.
//!
//! Every command is a thin adapter over `freelens-core`; `tauri` types never
//! leak into the shared core. Mutations only happen through the core
//! plan -> approval -> execute pipeline with `decided_by = "desktop-ui"`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use chrono::Utc;
use freelens_bridge::{BridgeConfig, BridgeError, BridgeEvent, BridgeHandle};
use freelens_core::{
    ActionExecution, ActionPlan, AuditEvent, ChangeRequest, ConnectOptions, ContextInfo,
    CostOptions, EventQuery, LogOptions, PlanApproval, PlanStatus, ResourceCatalog,
    ResourceDescriptor, ResourceQuery, Session, StatePaths, append_audit,
    approve_plan as core_approve_plan, cluster_summary, cost_estimate as core_cost_estimate,
    deny_plan as core_deny_plan, diagnose_workload as core_diagnose_workload, events_for_object,
    execute_plan as core_execute_plan, format_cpu_millicores, format_memory_mib,
    gateway_status as core_gateway_status, get_resource as core_get_resource,
    gitops_status as core_gitops_status, list_contexts as core_list_contexts,
    list_events as core_list_events, list_plans as core_list_plans, list_releases,
    list_resources as core_list_resources, load_kubeconfig, load_plan, parse_manifests,
    plan_change as core_plan_change, pod_containers, pod_logs, read_audit, redact_for_agent,
    redact_text, resolve_single_container, security_summary as core_security_summary,
    summarize_resource, top_nodes as core_top_nodes, top_pods as core_top_pods, truncate_log_text,
    value_to_yaml,
};
use freelens_extensions::{
    BrokerContext, EXTENSION_MANIFEST_FILE, ExtensionError, ExtensionManifest, ExtensionRegistry,
    InstalledExtension, PluginManifest, PluginRegistry, handle_broker_request, render_plugin_args,
    run_plugin,
};
use serde::Serialize;
use serde_json::{Value, json};
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::sync::broadcast;

pub mod assistant;
pub mod assistant_llm;
pub mod helm_ext;
pub mod interface;
pub mod kubeconfig_saved;
pub mod logs_stream;
pub mod marketplace;
pub mod node_debug;
pub mod port_forward;
pub mod preferences;
pub mod templates;
pub mod terminal;
pub mod themes;
pub mod update;
pub mod util;
pub mod watch;

/// Client name recorded on plans, approvals and audit events.
const CLIENT: &str = "desktop-ui";
/// Change plans expire after five minutes unless approved or denied.
const PLAN_TTL: Duration = Duration::from_secs(300);
/// Upper bound for log text returned to the webview (redacted first, then truncated).
const MAX_LOG_BYTES: usize = 512 * 1024;
const MAX_LOG_TAIL: i64 = 5000;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// Structured error returned to the frontend; keeps the core reason and exit code.
#[derive(Debug, Clone, Serialize)]
pub struct ApiError {
    pub message: String,
    pub reason: String,
    pub exit_code: i32,
}

impl From<freelens_core::CoreError> for ApiError {
    fn from(err: freelens_core::CoreError) -> Self {
        Self {
            message: err.to_string(),
            reason: err.reason(),
            exit_code: err.exit_code(),
        }
    }
}

impl From<serde_json::Error> for ApiError {
    fn from(err: serde_json::Error) -> Self {
        freelens_core::CoreError::from(err).into()
    }
}

impl From<std::io::Error> for ApiError {
    fn from(err: std::io::Error) -> Self {
        freelens_core::CoreError::from(err).into()
    }
}

impl From<BridgeError> for ApiError {
    fn from(err: BridgeError) -> Self {
        let message = match &err {
            BridgeError::Remote { message, .. } => message.clone(),
            other => other.to_string(),
        };
        Self {
            message,
            reason: err.reason().to_string(),
            exit_code: err.exit_code(),
        }
    }
}

impl From<ExtensionError> for ApiError {
    fn from(err: ExtensionError) -> Self {
        match err {
            ExtensionError::Core(core) => core.into(),
            other => {
                let (reason, exit_code) = match &other {
                    ExtensionError::NotFound(_) => ("NotFound", 4),
                    ExtensionError::PermissionDenied(_) => ("PermissionDenied", 3),
                    ExtensionError::Disabled(_) => ("Disabled", 5),
                    ExtensionError::UnknownMethod(_) => ("UnknownMethod", 2),
                    ExtensionError::InvalidManifest(_) => ("InvalidManifest", 2),
                    ExtensionError::InvalidPluginManifest(_) => ("InvalidPluginManifest", 2),
                    ExtensionError::UnsafePath(_) => ("UnsafePath", 2),
                    ExtensionError::TooLarge(_) => ("TooLarge", 2),
                    ExtensionError::MissingChecksum(_) => ("MissingChecksum", 5),
                    ExtensionError::ChecksumMismatch(..) => ("ChecksumMismatch", 5),
                    ExtensionError::MissingSignature => ("MissingSignature", 3),
                    ExtensionError::InvalidSignature(_) => ("InvalidSignature", 3),
                    ExtensionError::Message(_) | ExtensionError::Core(_) => ("Error", 1),
                    ExtensionError::Io(_) => ("IoError", 1),
                    ExtensionError::Json(_) => ("JsonError", 1),
                    ExtensionError::Yaml(_) => ("YamlError", 1),
                    ExtensionError::Wasm(_) => ("WasmError", 1),
                };
                Self {
                    message: other.to_string(),
                    reason: reason.to_string(),
                    exit_code,
                }
            }
        }
    }
}

pub(crate) type ApiResult<T> = Result<T, ApiError>;

pub(crate) fn non_empty(value: Option<String>) -> Option<String> {
    value
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

pub(crate) fn state_paths() -> StatePaths {
    StatePaths::default()
}

// ---------------------------------------------------------------------------
// Bridge daemon lifecycle
// ---------------------------------------------------------------------------

struct BridgeRuntime {
    /// Handle to the in-process bridge daemon, when this process owns it.
    handle: Option<BridgeHandle>,
    /// True when a healthy headless bridge daemon was already running at startup.
    external: bool,
    socket_path: PathBuf,
    token_path: PathBuf,
    state: StatePaths,
    error: Option<String>,
}

/// Managed Tauri state for the bridge daemon. Holds the in-process
/// handle when the desktop owns the server, or records an already-running
/// external daemon discovered at startup.
pub struct BridgeState {
    inner: Mutex<BridgeRuntime>,
}

impl BridgeState {
    /// Stop an in-process bridge daemon and remove its socket/token files.
    pub(crate) fn shutdown(&self) {
        let handle = match self.inner.lock() {
            Ok(mut guard) => guard.handle.take(),
            Err(poisoned) => poisoned.into_inner().handle.take(),
        };
        if let Some(handle) = handle {
            tauri::async_runtime::block_on(handle.shutdown());
        }
    }

    /// Best-effort synchronous cleanup for exits outside the Tauri event loop
    /// (for example the Windows updater before `std::process::exit`).
    pub(crate) fn prepare_for_exit(&self) {
        let handle = match self.inner.lock() {
            Ok(mut guard) => guard.handle.take(),
            Err(poisoned) => poisoned.into_inner().handle.take(),
        };
        if let Some(handle) = handle {
            // Remove the socket/token while the lock is still held, then drop the handle
            // last so another process cannot claim the lock and have its files deleted.
            let _ = std::fs::remove_file(&handle.socket_path);
            let _ = std::fs::remove_file(&handle.token_path);
            drop(handle); // Drop signals the accept loop and releases the lock file.
        }
    }
}

async fn forward_bridge_events(app: AppHandle, mut receiver: broadcast::Receiver<BridgeEvent>) {
    loop {
        match receiver.recv().await {
            Ok(event) => {
                let _ = app.emit("bridge-event", &event);
            }
            Err(broadcast::error::RecvError::Lagged(_)) => continue,
            Err(broadcast::error::RecvError::Closed) => break,
        }
    }
}

/// Start the bridge daemon in-process during app setup and forward its events
/// to the frontend as the Tauri `bridge-event` event. An already-running
/// headless daemon is surfaced as `external: true` instead of failing startup.
pub(crate) fn init_bridge(app: &AppHandle) -> BridgeState {
    let config = BridgeConfig::default_paths();
    let socket_path = config.socket_path.clone();
    let token_path = config.token_path.clone();
    let state = config.state.clone();
    match tauri::async_runtime::block_on(freelens_bridge::start_server(config)) {
        Ok(handle) => {
            let receiver = handle.subscribe();
            let app_handle = app.clone();
            tauri::async_runtime::spawn(forward_bridge_events(app_handle, receiver));
            BridgeState {
                inner: Mutex::new(BridgeRuntime {
                    handle: Some(handle),
                    external: false,
                    socket_path,
                    token_path,
                    state: state.clone(),
                    error: None,
                }),
            }
        }
        Err(BridgeError::AlreadyRunning(_)) => BridgeState {
            inner: Mutex::new(BridgeRuntime {
                handle: None,
                external: true,
                socket_path,
                token_path,
                state,
                error: None,
            }),
        },
        Err(err) => BridgeState {
            inner: Mutex::new(BridgeRuntime {
                handle: None,
                external: false,
                socket_path,
                token_path,
                state,
                error: Some(err.to_string()),
            }),
        },
    }
}

/// Shut down the managed bridge daemon when the Tauri event loop exits.
pub(crate) fn shutdown_bridge(app: &AppHandle) {
    app.state::<BridgeState>().shutdown();
}

/// Synchronous exit cleanup for updater-driven exits that bypass RunEvent::Exit.
pub(crate) fn prepare_for_exit(app: &AppHandle) {
    app.state::<BridgeState>().prepare_for_exit();
    shutdown_sessions(app);
}

/// Register managed state for streaming and session features.
pub(crate) fn init_sessions(app: &AppHandle) {
    app.manage(watch::Watches::default());
    app.manage(logs_stream::LogStreams::default());
    app.manage(terminal::Terminals::default());
    app.manage(port_forward::PortForwards::default());
}

/// Stop all background streaming and session work when the Tauri event loop exits.
pub(crate) fn shutdown_sessions(app: &AppHandle) {
    watch::shutdown_all(&app.state::<watch::Watches>());
    logs_stream::shutdown_all(&app.state::<logs_stream::LogStreams>());
    terminal::shutdown_all(&app.state::<terminal::Terminals>());
    port_forward::shutdown_all(&app.state::<port_forward::PortForwards>());
}

fn pending_approval_count(paths: &StatePaths) -> usize {
    core_list_plans(paths, None)
        .map(|plans| {
            plans
                .iter()
                .filter(|plan| matches!(plan.status, PlanStatus::Pending))
                .count()
        })
        .unwrap_or(0)
}

async fn bridge_status_payload(
    owned: bool,
    external: bool,
    socket_path: &Path,
    token_path: &Path,
    paths: &StatePaths,
    error: Option<String>,
) -> Value {
    let mut pending = 0usize;
    let running = if owned {
        // The in-process server is healthy by construction. Reading local plans avoids
        // opening a health connection that would broadcast `client.connected` back to this
        // process and could re-enter `handleBridgeEvent` in a loop.
        pending = pending_approval_count(paths);
        true
    } else if external {
        match freelens_bridge::request_with_timeout(
            socket_path,
            token_path,
            "health",
            json!({}),
            Duration::from_millis(1500),
        )
        .await
        {
            Ok(health) if health.get("ok").and_then(Value::as_bool) == Some(true) => {
                pending = health
                    .get("pending_approvals")
                    .and_then(Value::as_u64)
                    .unwrap_or(0) as usize;
                true
            }
            _ => false,
        }
    } else {
        false
    };
    let error = match (error, external, running) {
        (Some(err), _, _) => Some(err),
        (None, true, false) => Some("external bridge is not responding".to_string()),
        (None, _, _) => None,
    };
    json!({
        "running": running,
        "external": external && running,
        "socket_path": socket_path.display().to_string(),
        "token_path": token_path.display().to_string(),
        "protocol": freelens_bridge::PROTOCOL,
        "pending": pending,
        "error": error,
    })
}

/// Report whether the bridge daemon is running (in-process or headless/external),
/// its socket/token paths and pending approval count.
#[tauri::command]
pub async fn bridge_status(state: State<'_, BridgeState>) -> ApiResult<Value> {
    let (owned, external, socket_path, token_path, paths, error) = match state.inner.lock() {
        Ok(guard) => (
            guard.handle.is_some(),
            guard.external,
            guard.socket_path.clone(),
            guard.token_path.clone(),
            guard.state.clone(),
            guard.error.clone(),
        ),
        Err(poisoned) => {
            let guard = poisoned.into_inner();
            (
                guard.handle.is_some(),
                guard.external,
                guard.socket_path.clone(),
                guard.token_path.clone(),
                guard.state.clone(),
                guard.error.clone(),
            )
        }
    };
    Ok(bridge_status_payload(owned, external, &socket_path, &token_path, &paths, error).await)
}

fn contexts_for(kubeconfig: Option<&str>) -> ApiResult<Vec<ContextInfo>> {
    if let Some(path) = kubeconfig {
        let loaded = load_kubeconfig(Some(Path::new(path)))?;
        return Ok(core_list_contexts(&loaded));
    }
    let root = state_paths().root;
    let managed = crate::commands::kubeconfig_saved::managed_contexts_in(&root);
    let mut contexts = Vec::new();
    match load_kubeconfig(None) {
        Ok(loaded) => {
            for context in core_list_contexts(&loaded) {
                if !crate::commands::kubeconfig_saved::is_reserved_managed_context(&context.name) {
                    contexts.push(context);
                }
            }
        }
        Err(err) => {
            if managed.is_empty() {
                return Err(err.into());
            }
        }
    }
    for context in managed {
        if !contexts
            .iter()
            .any(|existing| existing.name == context.name)
        {
            contexts.push(context);
        }
    }
    Ok(contexts)
}

pub(crate) fn resolve_kubeconfig_path(
    context: Option<&str>,
    kubeconfig: Option<String>,
) -> ApiResult<Option<PathBuf>> {
    if let Some(path) = non_empty(kubeconfig) {
        return Ok(Some(PathBuf::from(path)));
    }
    if let Some(context) = context.map(str::trim).filter(|value| !value.is_empty())
        && let Some(path) = crate::commands::kubeconfig_saved::resolve_managed_context_in(
            &state_paths().root,
            context,
        )?
    {
        return Ok(Some(path));
    }
    Ok(None)
}

pub(crate) fn resolve_kubectl_scope(
    context: Option<String>,
) -> ApiResult<(Option<PathBuf>, Option<String>)> {
    let context = non_empty(context);
    let path = resolve_kubeconfig_path(context.as_deref(), None)?;
    Ok((path, context))
}

/// Add global kubectl scope flags (`--kubeconfig` then `--context`).
pub(crate) fn push_kubectl_scope(
    args: &mut Vec<String>,
    context: Option<&str>,
    kubeconfig: Option<&str>,
) {
    if let Some(kubeconfig) = kubeconfig.map(str::trim).filter(|value| !value.is_empty()) {
        args.push("--kubeconfig".to_string());
        args.push(kubeconfig.to_string());
    }
    if let Some(context) = context.map(str::trim).filter(|value| !value.is_empty()) {
        args.push("--context".to_string());
        args.push(context.to_string());
    }
}

#[derive(Default)]
struct SessionCache {
    cells: std::collections::HashMap<String, std::sync::Arc<tokio::sync::OnceCell<Session>>>,
}

static SESSION_CACHE: std::sync::OnceLock<tokio::sync::Mutex<SessionCache>> =
    std::sync::OnceLock::new();

fn session_cache() -> &'static tokio::sync::Mutex<SessionCache> {
    SESSION_CACHE.get_or_init(|| tokio::sync::Mutex::new(SessionCache::default()))
}

/// Drop cached active-context sessions so the next command rebuilds them
/// (for example after completing an external SSO/CLI login or changing kubeconfig).
/// Clearing does not wait for an in-flight initialization.
#[tauri::command]
pub async fn clear_cluster_sessions() {
    session_cache().lock().await.cells.clear();
}

fn connect_options_for(context: Option<String>, kubeconfig: Option<PathBuf>) -> ConnectOptions {
    ConnectOptions {
        kubeconfig,
        context,
        request_timeout: Some(REQUEST_TIMEOUT),
        non_interactive_exec: true,
        ..ConnectOptions::default()
    }
}

fn desktop_connect_options(
    context: Option<String>,
    kubeconfig: Option<String>,
) -> ApiResult<ConnectOptions> {
    let context = non_empty(context);
    let resolved = resolve_kubeconfig_path(context.as_deref(), kubeconfig)?;
    Ok(connect_options_for(context, resolved))
}

/// Build a fresh session, bypassing the read-path session cache. Used for
/// planning/execution so kubeconfig changes between approval and execution
/// cannot reuse a stale cluster client and bypass drift preconditions.
pub(crate) async fn connect_uncached(
    context: Option<String>,
    kubeconfig: Option<String>,
) -> ApiResult<Session> {
    let options = desktop_connect_options(context, kubeconfig)?;
    Ok(Session::connect(&options).await?)
}

pub(crate) async fn connect(
    context: Option<String>,
    kubeconfig: Option<String>,
) -> ApiResult<Session> {
    let context = non_empty(context);
    let kubeconfig = non_empty(kubeconfig);
    let resolved = resolve_kubeconfig_path(context.as_deref(), kubeconfig)?;
    let key = format!(
        "{}|{}",
        resolved
            .as_ref()
            .map(|path| path.to_string_lossy().to_string())
            .unwrap_or_default(),
        context.as_deref().unwrap_or_default()
    );
    let cell = {
        let mut cache = session_cache().lock().await;
        if let Some(existing) = cache.cells.get(&key) {
            existing.clone()
        } else {
            // Keep only the active context cell; clearing does not wait for a
            // stalled plugin initialization in another context.
            cache.cells.clear();
            let cell = std::sync::Arc::new(tokio::sync::OnceCell::new());
            cache.cells.insert(key.clone(), cell.clone());
            cell
        }
    };
    let session = cell
        .get_or_try_init(|| async {
            let options = connect_options_for(context.clone(), resolved.clone());
            Session::connect(&options).await
        })
        .await;
    match session {
        Ok(session) => Ok(session.clone()),
        Err(err) => {
            let mut cache = session_cache().lock().await;
            if let Some(existing) = cache.cells.get(&key)
                && std::sync::Arc::ptr_eq(existing, &cell)
            {
                cache.cells.remove(&key);
            }
            Err(err.into())
        }
    }
}

/// The desktop application version compiled into this binary.
#[tauri::command]
pub fn app_version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

/// List kubeconfig contexts (no connection and no secrets).
#[tauri::command]
pub async fn list_contexts(kubeconfig: Option<String>) -> ApiResult<Vec<ContextInfo>> {
    contexts_for(non_empty(kubeconfig).as_deref())
}

/// Connect, enrich identity, discover the catalog and summarize cluster health.
#[tauri::command]
pub async fn cluster_overview(
    context: Option<String>,
    kubeconfig: Option<String>,
) -> ApiResult<Value> {
    let kubeconfig = non_empty(kubeconfig);
    let contexts = contexts_for(kubeconfig.as_deref())?;
    let mut session = connect(context, kubeconfig).await?;
    // Discover first so an authentication/exec-plugin failure stops after one
    // attempt instead of repeating for every enrichment request.
    let catalog = ResourceCatalog::discover(session.client()).await?;
    session.enrich_identity().await;
    let summary = cluster_summary(&session, &catalog).await?;
    Ok(json!({
        "identity": session.identity(),
        "contexts": contexts,
        "summary": summary,
        "resource_kinds": catalog.resources.len(),
    }))
}

/// List a resource kind and return compact summaries plus descriptor metadata.
#[tauri::command]
pub async fn list_resources(
    context: Option<String>,
    kind: String,
    namespace: Option<String>,
    all_namespaces: Option<bool>,
    field_selector: Option<String>,
) -> ApiResult<Value> {
    let session = connect(context, None).await?;
    let catalog = ResourceCatalog::discover(session.client()).await?;
    let descriptor = catalog.resolve(&kind)?;
    let namespace = non_empty(namespace);
    let all_namespaces = all_namespaces.unwrap_or(false);
    let effective_ns = if descriptor.namespaced {
        session.namespace_for(namespace.as_deref(), all_namespaces)
    } else {
        None
    };
    let field_selector = non_empty(field_selector);
    if field_selector
        .as_deref()
        .is_some_and(|value| value.len() > 1024)
    {
        return Err(util::invalid_argument(
            "field_selector must be at most 1024 characters",
        ));
    }
    let query = ResourceQuery {
        field_selector,
        ..ResourceQuery::default()
    };
    let listed =
        core_list_resources(&session, &descriptor, effective_ns.as_deref(), &query).await?;
    let now = Utc::now();
    let mut items = Vec::with_capacity(listed.items().len());
    for object in listed.items() {
        let value = serde_json::to_value(object)?;
        items.push(summarize_resource(&value, now));
    }
    Ok(json!({
        "context": session.identity(),
        "descriptor": descriptor,
        "namespace": effective_ns,
        "all_namespaces": all_namespaces,
        "count": items.len(),
        "items": items,
        "truncated": listed.truncated,
        "continue_token": listed.continue_token,
    }))
}

/// List all discovered resource kinds (built-ins and CRDs) for the generic browser.
#[tauri::command]
pub async fn list_resource_kinds(context: Option<String>) -> ApiResult<Vec<ResourceDescriptor>> {
    let session = connect(context, None).await?;
    let catalog = ResourceCatalog::discover(session.client()).await?;
    Ok(catalog.resources)
}

/// Fetch one resource: redacted object, YAML, summary and related events.
#[tauri::command]
pub async fn get_resource(
    context: Option<String>,
    kind: String,
    name: String,
    namespace: Option<String>,
) -> ApiResult<Value> {
    let session = connect(context, None).await?;
    let catalog = ResourceCatalog::discover(session.client()).await?;
    let descriptor = catalog.resolve(&kind)?;
    let effective_ns = if descriptor.namespaced {
        Some(non_empty(namespace).unwrap_or_else(|| session.default_namespace().to_string()))
    } else {
        None
    };
    let object =
        core_get_resource(&session, &descriptor, &name, effective_ns.as_deref(), false).await?;
    let value = serde_json::to_value(&object)?;
    let now = Utc::now();
    // Summaries only expose counts/statuses (never Secret payloads), so they can
    // be computed from the full object before redaction.
    let summary = summarize_resource(&value, now);
    let redacted = redact_for_agent(&value, true);
    let yaml = value_to_yaml(&redacted)?;

    let uid = redacted
        .pointer("/metadata/uid")
        .and_then(Value::as_str)
        .map(str::to_string);
    let (events, events_warning) = match core_list_events(
        &session,
        &catalog,
        &EventQuery {
            namespace: effective_ns.clone(),
            all_namespaces: !descriptor.namespaced,
            field_selector: None,
            warning_only: false,
            limit: Some(300),
        },
    )
    .await
    {
        Ok(all_events) => {
            let relevant: Vec<_> =
                events_for_object(&all_events, Some(&descriptor.kind), &name, uid.as_deref())
                    .into_iter()
                    .map(|event| summarize_resource(event, now))
                    .collect();
            (relevant, None)
        }
        Err(err) => (Vec::new(), Some(err.to_string())),
    };

    Ok(json!({
        "context": session.identity(),
        "descriptor": descriptor,
        "namespace": effective_ns,
        "summary": summary,
        "object": redacted,
        "yaml": yaml,
        "events": events,
        "events_warning": events_warning,
    }))
}

/// Fetch redacted, truncated pod logs after resolving the container.
#[tauri::command]
pub async fn get_logs(
    context: Option<String>,
    pod: String,
    namespace: Option<String>,
    container: Option<String>,
    tail_lines: Option<i64>,
) -> ApiResult<Value> {
    let session = connect(context, None).await?;
    let namespace = non_empty(namespace).unwrap_or_else(|| session.default_namespace().to_string());
    let container = non_empty(container);
    let (containers, init_containers) = pod_containers(&session, &namespace, &pod).await?;
    let resolved =
        resolve_single_container(&session, &namespace, &pod, container.as_deref()).await?;
    let tail = tail_lines.unwrap_or(200).clamp(1, MAX_LOG_TAIL);
    let options = LogOptions {
        container: resolved.clone(),
        tail_lines: Some(tail),
        ..LogOptions::default()
    };
    let raw = pod_logs(&session, &namespace, &pod, &options).await?;
    let redacted = redact_text(&raw);
    let (text, truncated, omitted_bytes) = truncate_log_text(&redacted, MAX_LOG_BYTES);
    Ok(json!({
        "context": session.identity(),
        "pod": pod,
        "namespace": namespace,
        "container": resolved,
        "containers": containers,
        "init_containers": init_containers,
        "tail_lines": tail,
        "text": text,
        "truncated": truncated,
        "omitted_bytes": omitted_bytes,
    }))
}

/// List events (newest first), optionally warnings only.
#[tauri::command]
pub async fn list_events(
    context: Option<String>,
    namespace: Option<String>,
    all_namespaces: Option<bool>,
    warning_only: Option<bool>,
) -> ApiResult<Value> {
    let session = connect(context, None).await?;
    let catalog = ResourceCatalog::discover(session.client()).await?;
    let events = core_list_events(
        &session,
        &catalog,
        &EventQuery {
            namespace: non_empty(namespace),
            all_namespaces: all_namespaces.unwrap_or(false),
            field_selector: None,
            warning_only: warning_only.unwrap_or(false),
            limit: Some(500),
        },
    )
    .await?;
    let now = Utc::now();
    let items: Vec<Value> = events
        .iter()
        .map(|event| {
            json!({
                "summary": summarize_resource(event, now),
                "event": redact_for_agent(event, false),
            })
        })
        .collect();
    Ok(json!({
        "context": session.identity(),
        "count": items.len(),
        "items": items,
    }))
}

/// Diagnose a workload (Pod, Deployment, StatefulSet, DaemonSet, Job, ReplicaSet, CronJob).
#[tauri::command]
pub async fn diagnose_workload(
    context: Option<String>,
    kind: String,
    name: String,
    namespace: Option<String>,
) -> ApiResult<Value> {
    let session = connect(context, None).await?;
    let catalog = ResourceCatalog::discover(session.client()).await?;
    let namespace = non_empty(namespace);
    let diagnosis = core_diagnose_workload(
        &session,
        &catalog,
        &kind,
        &name,
        namespace.as_deref(),
        false,
    )
    .await?;
    Ok(serde_json::to_value(&diagnosis)?)
}

/// List Helm releases via the core Helm wrapper.
#[tauri::command]
pub async fn list_helm_releases(
    context: Option<String>,
    namespace: Option<String>,
    all_namespaces: Option<bool>,
) -> ApiResult<Value> {
    let session = connect(context, None).await?;
    let namespace = non_empty(namespace);
    let all_namespaces = all_namespaces.unwrap_or(false);
    let releases = list_releases(&session, namespace.as_deref(), all_namespaces).await?;
    Ok(json!({
        "context": session.identity(),
        "count": releases.len(),
        "releases": releases,
    }))
}

/// Create a persisted change plan (no cluster mutation) for desktop approval.
#[tauri::command]
pub async fn plan_change(context: Option<String>, request: ChangeRequest) -> ApiResult<ActionPlan> {
    let session = connect_uncached(context, None).await?;
    let catalog = ResourceCatalog::discover(session.client()).await?;
    let plan = core_plan_change(
        &session,
        &catalog,
        &state_paths(),
        request,
        Some(CLIENT.to_string()),
        Some(PLAN_TTL),
        false,
    )
    .await?;
    Ok(plan)
}

/// Parse a single YAML/JSON manifest and create a persisted Apply change plan.
/// Only creates the plan; no cluster mutation happens here.
#[tauri::command]
pub async fn plan_apply_yaml(context: Option<String>, yaml: String) -> ApiResult<ActionPlan> {
    let mut manifests = parse_manifests(&yaml)?;
    if manifests.len() != 1 {
        return Err(freelens_core::CoreError::InvalidArgument(format!(
            "apply YAML requires exactly one manifest object, found {}",
            manifests.len()
        ))
        .into());
    }
    let manifest = manifests.remove(0);
    if !manifest.is_object() {
        return Err(freelens_core::CoreError::InvalidArgument(
            "apply YAML manifest must be a mapping/object".to_string(),
        )
        .into());
    }
    let session = connect_uncached(context, None).await?;
    let catalog = ResourceCatalog::discover(session.client()).await?;
    let plan = core_plan_change(
        &session,
        &catalog,
        &state_paths(),
        ChangeRequest::Apply { manifest },
        Some(CLIENT.to_string()),
        Some(PLAN_TTL),
        false,
    )
    .await?;
    Ok(plan)
}

/// Approve a pending plan; the desktop UI is the human approval surface.
#[tauri::command]
pub async fn approve_plan(plan_id: String) -> ApiResult<PlanApproval> {
    Ok(core_approve_plan(&state_paths(), &plan_id, CLIENT)?)
}

/// Deny a pending plan with an optional reason.
#[tauri::command]
pub async fn deny_plan(plan_id: String, reason: Option<String>) -> ApiResult<ActionPlan> {
    let reason = non_empty(reason);
    Ok(core_deny_plan(
        &state_paths(),
        &plan_id,
        CLIENT,
        reason.as_deref(),
    )?)
}

/// Execute an approved plan: reload it, connect to its pinned context, and run
/// the core executor with approval-hash binding and precondition checks.
#[tauri::command]
pub async fn execute_plan(plan_id: String, approval_id: String) -> ApiResult<ActionExecution> {
    let paths = state_paths();
    let plan = load_plan(&paths, &plan_id)?;
    let session = connect_uncached(Some(plan.context.context.clone()), None).await?;
    let catalog = ResourceCatalog::discover(session.client()).await?;
    let execution = core_execute_plan(
        &session,
        &catalog,
        &paths,
        &plan_id,
        &approval_id,
        Some(CLIENT),
    )
    .await?;
    Ok(execution)
}

/// List persisted plans, newest first.
#[tauri::command]
pub async fn list_plans() -> ApiResult<Vec<ActionPlan>> {
    Ok(core_list_plans(&state_paths(), Some(200))?)
}

/// Read the last `limit` redacted audit events.
#[tauri::command]
pub async fn audit_tail(limit: Option<usize>) -> ApiResult<Vec<AuditEvent>> {
    let limit = limit.unwrap_or(200).clamp(1, 2000);
    Ok(read_audit(&state_paths(), Some(limit))?)
}

/// Top pods by CPU/memory usage (requires metrics-server).
#[tauri::command]
pub async fn top_pods(
    context: Option<String>,
    namespace: Option<String>,
    all_namespaces: Option<bool>,
) -> ApiResult<Value> {
    let session = connect(context, None).await?;
    let namespace = non_empty(namespace);
    let pods = core_top_pods(
        &session,
        namespace.as_deref(),
        all_namespaces.unwrap_or(false),
    )
    .await?;
    let items: Vec<Value> = pods
        .iter()
        .map(|pod| {
            json!({
                "namespace": pod.namespace,
                "name": pod.name,
                "cpu_millicores": pod.cpu_millicores,
                "cpu": format_cpu_millicores(pod.cpu_millicores),
                "memory_bytes": pod.memory_bytes,
                "memory": format_memory_mib(pod.memory_bytes),
                "timestamp": pod.timestamp,
                "containers": pod.containers,
            })
        })
        .collect();
    Ok(json!({
        "context": session.identity(),
        "count": items.len(),
        "items": items,
    }))
}

/// Top nodes by CPU/memory usage (requires metrics-server).
#[tauri::command]
pub async fn top_nodes(context: Option<String>) -> ApiResult<Value> {
    let session = connect(context, None).await?;
    let nodes = core_top_nodes(&session).await?;
    let items: Vec<Value> = nodes
        .iter()
        .map(|node| {
            json!({
                "name": node.name,
                "cpu_millicores": node.cpu_millicores,
                "cpu": format_cpu_millicores(node.cpu_millicores),
                "memory_bytes": node.memory_bytes,
                "memory": format_memory_mib(node.memory_bytes),
                "timestamp": node.timestamp,
            })
        })
        .collect();
    Ok(json!({
        "context": session.identity(),
        "count": items.len(),
        "items": items,
    }))
}

// ---------------------------------------------------------------------------
// Read-only insights
// ---------------------------------------------------------------------------

/// Flux/Argo CD application status (read-only).
#[tauri::command]
pub async fn gitops_status(context: Option<String>) -> ApiResult<Value> {
    let session = connect(context, None).await?;
    let catalog = ResourceCatalog::discover(session.client()).await?;
    Ok(serde_json::to_value(
        core_gitops_status(&session, &catalog).await?,
    )?)
}

/// Gateway API gateways/routes status (read-only).
#[tauri::command]
pub async fn gateway_status(context: Option<String>) -> ApiResult<Value> {
    let session = connect(context, None).await?;
    let catalog = ResourceCatalog::discover(session.client()).await?;
    Ok(serde_json::to_value(
        core_gateway_status(&session, &catalog).await?,
    )?)
}

/// Trivy vulnerability summary + pod security posture (read-only).
#[tauri::command]
pub async fn security_summary(context: Option<String>) -> ApiResult<Value> {
    let session = connect(context, None).await?;
    let catalog = ResourceCatalog::discover(session.client()).await?;
    Ok(serde_json::to_value(
        core_security_summary(&session, &catalog).await?,
    )?)
}

/// Estimate monthly cost from pod requests; `namespace` None means all namespaces.
#[tauri::command]
pub async fn cost_estimate(
    context: Option<String>,
    namespace: Option<String>,
    hours: Option<f64>,
    cpu_price_hour: Option<f64>,
    memory_gib_hour: Option<f64>,
) -> ApiResult<Value> {
    let mut options = CostOptions::default();
    if let Some(hours) = hours {
        if !hours.is_finite() || hours <= 0.0 {
            return Err(freelens_core::CoreError::InvalidArgument(
                "hours must be a positive number".to_string(),
            )
            .into());
        }
        options.hours = hours;
    }
    if let Some(price) = cpu_price_hour {
        if !price.is_finite() || price < 0.0 {
            return Err(freelens_core::CoreError::InvalidArgument(
                "cpu_price_hour must be a non-negative number".to_string(),
            )
            .into());
        }
        options.cpu_core_hour_price = price;
    }
    if let Some(price) = memory_gib_hour {
        if !price.is_finite() || price < 0.0 {
            return Err(freelens_core::CoreError::InvalidArgument(
                "memory_gib_hour must be a non-negative number".to_string(),
            )
            .into());
        }
        options.memory_gib_hour_price = price;
    }
    let session = connect(context, None).await?;
    let catalog = ResourceCatalog::discover(session.client()).await?;
    let namespace = non_empty(namespace);
    let estimate = core_cost_estimate(&session, &catalog, &options, namespace.as_deref()).await?;
    Ok(serde_json::to_value(estimate)?)
}

// ---------------------------------------------------------------------------
// Sandboxed extensions + capability broker
// ---------------------------------------------------------------------------

fn extension_registry() -> ExtensionRegistry {
    ExtensionRegistry::default()
}

/// List installed sandboxed extensions.
#[tauri::command]
pub fn extension_list() -> ApiResult<Vec<InstalledExtension>> {
    Ok(extension_registry().list()?)
}

/// Validate and install an extension directory (manifest + checksummed files).
#[tauri::command]
pub fn extension_install(path: String) -> ApiResult<InstalledExtension> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return Err(freelens_core::CoreError::InvalidArgument(
            "extension path must not be empty".to_string(),
        )
        .into());
    }
    Ok(extension_registry().install_from_dir(Path::new(trimmed))?)
}

/// Remove an installed extension and its persisted enabled state.
#[tauri::command]
pub fn extension_remove(name: String) -> ApiResult<Value> {
    let registry = extension_registry();
    registry.remove(&name)?;
    Ok(json!({ "removed": name, "ok": true }))
}

/// Enable or disable an installed extension and return the updated metadata.
#[tauri::command]
pub fn extension_set_enabled(name: String, enabled: bool) -> ApiResult<InstalledExtension> {
    let registry = extension_registry();
    registry.set_enabled(&name, enabled)?;
    Ok(registry.get(&name)?)
}

/// Return extension UI HTML with the locked-down CSP injected (enabled + checksum verified).
#[tauri::command]
pub fn extension_read_ui(name: String) -> ApiResult<String> {
    Ok(extension_registry().read_ui_html(&name)?)
}

/// Dispatch one capability-broker request for an enabled extension.
#[tauri::command]
pub async fn extension_broker(name: String, method: String, params: Value) -> ApiResult<Value> {
    let registry = extension_registry();
    let installed = registry.get(&name)?;
    if !installed.enabled {
        return Err(ExtensionError::Disabled(name).into());
    }
    let manifest_path = installed.path.join(EXTENSION_MANIFEST_FILE);
    let bytes = std::fs::read(&manifest_path).map_err(ExtensionError::Io)?;
    let manifest: ExtensionManifest = serde_json::from_slice(&bytes).map_err(|err| {
        ExtensionError::InvalidManifest(format!("{EXTENSION_MANIFEST_FILE}: {err}"))
    })?;
    manifest.validate()?;
    let ctx = BrokerContext {
        state: StatePaths::default(),
        kubeconfig: None,
        client_label: format!("extension:{name}"),
    };
    Ok(handle_broker_request(&manifest, &method, params, &ctx).await?)
}

// ---------------------------------------------------------------------------
// CLI/TUI plugins (declarative manifests, shell-free argv execution)
// ---------------------------------------------------------------------------

/// List installed plugin manifests.
#[tauri::command]
pub fn plugin_list() -> ApiResult<Vec<PluginManifest>> {
    Ok(PluginRegistry::default().list()?)
}

async fn plugin_run_with(
    registry: &PluginRegistry,
    paths: &StatePaths,
    name: &str,
    args: &BTreeMap<String, String>,
    confirm: bool,
) -> ApiResult<Value> {
    let manifest = registry.get(name)?;
    if manifest.requires_confirmation() && !confirm {
        return Err(ApiError {
            message: format!("plugin {name:?} is mutating and requires explicit confirmation"),
            reason: "ApprovalRequired".to_string(),
            exit_code: 6,
        });
    }
    let rendered = render_plugin_args(&manifest, args)?;
    let result = run_plugin(&manifest, &rendered, Some(manifest.timeout())).await?;
    let mut event = AuditEvent::new("plugin_run");
    event.client = Some(CLIENT.to_string());
    event.action = Some("plugin".to_string());
    event.targets = vec![manifest.name.clone()];
    event.risk_class = Some(manifest.risk.as_str().to_string());
    event.outcome = Some(
        if result.timed_out {
            "timed_out"
        } else if result.exit_code == Some(0) {
            "executed"
        } else {
            "failed"
        }
        .to_string(),
    );
    event.detail = Some(format!(
        "plugin {} args_count={} exit_code={:?}",
        manifest.name,
        rendered.len(),
        result.exit_code
    ));
    let _ = append_audit(paths, &event);
    Ok(json!({
        "stdout": result.stdout,
        "stderr": result.stderr,
        "exit_code": result.exit_code,
        "timed_out": result.timed_out,
        "truncated": result.truncated,
        "omitted_bytes": result.omitted_bytes,
    }))
}

/// Render placeholders and run an installed plugin without a shell. Mutating
/// plugins require `confirm = true` or fail with `ApprovalRequired`.
#[tauri::command]
pub async fn plugin_run(
    name: String,
    args: BTreeMap<String, String>,
    confirm: bool,
) -> ApiResult<Value> {
    plugin_run_with(
        &PluginRegistry::default(),
        &state_paths(),
        &name,
        &args,
        confirm,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use freelens_core::ChangeRequest;

    fn parse(value: Value) -> ChangeRequest {
        match serde_json::from_value::<ChangeRequest>(value) {
            Ok(request) => request,
            Err(err) => panic!("ChangeRequest should deserialize: {err}"),
        }
    }

    #[test]
    fn ui_resource_action_requests_match_change_request_shape() {
        let delete = parse(json!({
            "action": "delete",
            "kind": "pods",
            "name": "crash-pod",
            "namespace": "freelens-demo",
            "force": false
        }));
        assert_eq!(delete.action_name(), "delete");
        assert!(delete.needs_approval());

        let scale = parse(json!({
            "action": "scale",
            "kind": "deployments",
            "name": "api",
            "namespace": "freelens-demo",
            "replicas": 5
        }));
        assert_eq!(scale.action_name(), "scale");

        let restart = parse(json!({
            "action": "restart",
            "kind": "deployments",
            "name": "api",
            "namespace": "freelens-demo"
        }));
        assert_eq!(restart.action_name(), "restart");
    }

    #[test]
    fn ui_node_and_pod_requests_match_change_request_shape() {
        let cordon = parse(json!({
            "action": "cordon",
            "node": "kind-control-plane",
            "unschedulable": true
        }));
        assert_eq!(cordon.action_name(), "cordon");

        let drain = parse(json!({
            "action": "drain",
            "node": "kind-control-plane",
            "ignore_daemonsets": true,
            "delete_emptydir_data": false,
            "force": false,
            "timeout_seconds": 120
        }));
        assert_eq!(drain.action_name(), "drain");

        let debug = parse(json!({
            "action": "debug",
            "pod": "crash-pod",
            "namespace": "freelens-demo",
            "container_name": null,
            "image": "busybox:1.36",
            "target": "app",
            "command": ["sh", "-c", "sleep 3600"]
        }));
        assert_eq!(debug.action_name(), "debug");
    }

    #[test]
    fn ui_helm_requests_match_change_request_shape() {
        for (operation, revision, chart) in [
            ("install", None, Some("bitnami/nginx")),
            ("upgrade", None, Some("bitnami/nginx")),
            ("rollback", Some(2), None),
            ("uninstall", None, None),
        ] {
            let request = parse(json!({
                "action": "helm",
                "operation": operation,
                "release": "demo",
                "namespace": "freelens-demo",
                "chart": chart,
                "version": null,
                "repo": null,
                "values_yaml": if operation == "install" { Some("replicaCount: 2") } else { None },
                "values_files": [],
                "set_values": [],
                "revision": revision,
                "wait": operation == "install",
                "create_namespace": operation == "install",
                "extra_args": []
            }));
            assert_eq!(request.action_name(), "helm");
            assert!(request.needs_approval());
        }
    }

    #[test]
    fn api_error_preserves_core_reason_and_exit_code() {
        let err: ApiError = freelens_core::CoreError::NotFound("plan_x".to_string()).into();
        assert_eq!(err.reason, "NotFound");
        assert_eq!(err.exit_code, 4);
        assert!(err.message.contains("plan_x"));
        let approval: ApiError = freelens_core::CoreError::Approval("pending".to_string()).into();
        assert_eq!(approval.reason, "ApprovalRequired");
        assert_eq!(approval.exit_code, 6);
    }

    fn temp_dir(label: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let path = std::env::temp_dir().join(format!(
            "freelens-desktop-{label}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path).expect("create temp dir");
        path
    }

    /// Unix domain socket paths are limited to ~104 bytes on macOS; keep the fixture short.
    fn short_temp_dir(label: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        #[cfg(unix)]
        let base = PathBuf::from("/tmp");
        #[cfg(not(unix))]
        let base = std::env::temp_dir();
        let path = base.join(format!("fl-{label}-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&path).expect("create short temp dir");
        path
    }

    #[test]
    fn ui_apply_and_exec_requests_match_change_request_shape() {
        let apply = parse(json!({
            "action": "apply",
            "manifest": {
                "apiVersion": "v1",
                "kind": "ConfigMap",
                "metadata": {"name": "demo", "namespace": "freelens-demo"},
                "data": {"key": "value"}
            }
        }));
        assert_eq!(apply.action_name(), "apply");
        assert!(apply.needs_approval());

        let exec = parse(json!({
            "action": "exec",
            "pod": "crash-pod",
            "namespace": "freelens-demo",
            "container": null,
            "argv": ["sh", "-c", "echo hello"],
            "timeout_seconds": 45,
            "max_output_bytes": 65536
        }));
        assert_eq!(exec.action_name(), "exec");
        assert!(exec.needs_approval());
    }

    #[test]
    fn api_error_maps_bridge_and_extension_errors() {
        let bridge: ApiError = BridgeError::AlreadyRunning("/tmp/agent.sock".to_string()).into();
        assert_eq!(bridge.reason, "AlreadyRunning");
        assert_eq!(bridge.exit_code, 5);
        let bridge: ApiError = BridgeError::InvalidParams("bad".to_string()).into();
        assert_eq!(bridge.reason, "InvalidParams");
        assert_eq!(bridge.exit_code, 2);
        let remote: ApiError = BridgeError::remote("not_found", "missing plan", "NotFound").into();
        assert_eq!(remote.reason, "NotFound");
        assert_eq!(remote.exit_code, 4);
        assert_eq!(remote.message, "missing plan");

        let disabled: ApiError = ExtensionError::Disabled("demo".to_string()).into();
        assert_eq!(disabled.reason, "Disabled");
        assert_eq!(disabled.exit_code, 5);
        let denied: ApiError =
            ExtensionError::PermissionDenied("resources.list".to_string()).into();
        assert_eq!(denied.reason, "PermissionDenied");
        assert_eq!(denied.exit_code, 3);
        let missing: ApiError = ExtensionError::NotFound("demo".to_string()).into();
        assert_eq!(missing.reason, "NotFound");
        assert_eq!(missing.exit_code, 4);
        let invalid: ApiError = ExtensionError::InvalidManifest("bad".to_string()).into();
        assert_eq!(invalid.reason, "InvalidManifest");
        assert_eq!(invalid.exit_code, 2);
        let core: ApiError =
            ExtensionError::Core(freelens_core::CoreError::NotFound("plan_x".to_string())).into();
        assert_eq!(core.reason, "NotFound");
        assert_eq!(core.exit_code, 4);
    }

    #[tokio::test]
    async fn plan_apply_yaml_requires_single_object_manifest() {
        let two = "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: a\n---\napiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: b\n";
        let err = match plan_apply_yaml(None, two.to_string()).await {
            Ok(_) => panic!("two manifests must be rejected"),
            Err(err) => err,
        };
        assert_eq!(err.reason, "InvalidArgument");
        assert!(err.message.contains("exactly one manifest object"));

        let err = match plan_apply_yaml(None, "just a scalar".to_string()).await {
            Ok(_) => panic!("non-object manifest must be rejected"),
            Err(err) => err,
        };
        assert_eq!(err.reason, "InvalidArgument");

        let err = match cost_estimate(None, None, Some(0.0), None, None).await {
            Ok(_) => panic!("zero hours must be rejected"),
            Err(err) => err,
        };
        assert_eq!(err.reason, "InvalidArgument");
    }

    #[tokio::test]
    async fn extension_registry_lifecycle_with_temp_dir() {
        let root = temp_dir("ext-registry");
        let ui_bytes = b"<!doctype html><html><head><title>Demo</title></head><body><h1>Demo UI</h1></body></html>";
        let ui_html = String::from_utf8(ui_bytes.to_vec()).expect("valid utf8");
        let checksum = freelens_extensions::sha256_hex(ui_bytes);
        let manifest = json!({
            "name": "demo-ext",
            "version": "1.0.0",
            "description": "Demo extension",
            "permissions": [],
            "ui": "ui/index.html",
            "checksums": {"ui/index.html": checksum}
        });
        let src = root.join("src");
        std::fs::create_dir_all(src.join("ui")).expect("create source dir");
        std::fs::write(
            src.join(EXTENSION_MANIFEST_FILE),
            serde_json::to_vec_pretty(&manifest).expect("serialize manifest"),
        )
        .expect("write manifest");
        std::fs::write(src.join("ui").join("index.html"), ui_html).expect("write ui");

        let registry = ExtensionRegistry::new(root.join("installed"));
        assert!(registry.list().expect("list empty").is_empty());
        let installed = registry.install_from_dir(&src).expect("install");
        assert_eq!(installed.name, "demo-ext");
        assert!(installed.enabled);
        assert!(installed.has_ui);
        assert!(installed.checksum_ok);
        assert_eq!(registry.list().expect("list").len(), 1);

        let html = registry.read_ui_html("demo-ext").expect("read ui");
        assert!(html.contains("default-src 'none'"));
        assert!(html.contains("Demo UI"));
        assert!(!html.contains("allow-same-origin"));

        registry
            .set_enabled("demo-ext", false)
            .expect("disable extension");
        assert!(!registry.get("demo-ext").expect("get").enabled);
        let err = registry.read_ui_html("demo-ext").expect_err("disabled ui");
        assert!(matches!(err, ExtensionError::Disabled(_)));

        registry
            .set_enabled("demo-ext", true)
            .expect("enable extension");
        let manifest_bytes =
            std::fs::read(installed.path.join(EXTENSION_MANIFEST_FILE)).expect("read manifest");
        let loaded: ExtensionManifest =
            serde_json::from_slice(&manifest_bytes).expect("parse manifest");
        assert_eq!(loaded.name, "demo-ext");
        let ctx = BrokerContext {
            state: StatePaths::new(root.join("state")),
            kubeconfig: None,
            client_label: "extension:demo-ext".to_string(),
        };
        let broker_err =
            handle_broker_request(&loaded, "resources.list", json!({"kind": "pods"}), &ctx)
                .await
                .expect_err("permission must be checked before cluster access");
        assert!(matches!(broker_err, ExtensionError::PermissionDenied(_)));

        registry.remove("demo-ext").expect("remove");
        assert!(registry.list().expect("list after remove").is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn plugin_run_requires_confirmation_and_is_shell_free() {
        let root = temp_dir("plugin-run");
        let registry = PluginRegistry::new(root.join("plugins"));
        let paths = StatePaths::new(root.join("state"));

        #[cfg(unix)]
        let (echo_cmd, echo_args, noop_cmd, noop_args) = (
            "/bin/echo",
            json!(["{message}"]),
            "/usr/bin/true",
            json!([]),
        );
        #[cfg(windows)]
        let (echo_cmd, echo_args, noop_cmd, noop_args) = (
            r"C:\Windows\System32\cmd.exe",
            json!(["/C", "echo", "{message}"]),
            r"C:\Windows\System32\cmd.exe",
            json!(["/C", "exit", "0"]),
        );

        let echo_manifest = json!({
            "name": "echo-demo",
            "description": "Print a value without a shell",
            "command": echo_cmd,
            "args": echo_args,
            "placeholders": [{"name": "message", "required": true}],
            "risk": "read_only"
        })
        .to_string();
        registry
            .install_manifest_str(&echo_manifest)
            .expect("install read-only plugin");
        let mut_manifest = json!({
            "name": "mut-demo",
            "description": "Mutating plugin",
            "command": noop_cmd,
            "args": noop_args,
            "placeholders": [],
            "risk": "mutating"
        })
        .to_string();
        registry
            .install_manifest_str(&mut_manifest)
            .expect("install mutating plugin");
        assert_eq!(
            PluginRegistry::new(root.join("plugins"))
                .list()
                .expect("list")
                .len(),
            2
        );

        let mut echo_args = BTreeMap::new();
        echo_args.insert(
            "message".to_string(),
            "hello world; echo injected".to_string(),
        );
        let output = plugin_run_with(&registry, &paths, "echo-demo", &echo_args, false)
            .await
            .expect("run read-only plugin");
        assert_eq!(output["exit_code"], json!(0));
        let stdout = output["stdout"].as_str().expect("stdout string");
        assert_eq!(
            stdout.trim().trim_matches('"'),
            "hello world; echo injected",
            "plugin arguments must not be interpreted by a shell"
        );
        assert_eq!(output["timed_out"], json!(false));
        assert_eq!(output["truncated"], json!(false));
        assert_eq!(output["omitted_bytes"], json!(0));

        let empty = BTreeMap::new();
        let err = match plugin_run_with(&registry, &paths, "mut-demo", &empty, false).await {
            Ok(_) => panic!("mutating plugin without confirmation must fail"),
            Err(err) => err,
        };
        assert_eq!(err.reason, "ApprovalRequired");
        assert_eq!(err.exit_code, 6);
        let confirmed = plugin_run_with(&registry, &paths, "mut-demo", &empty, true)
            .await
            .expect("confirmed mutating plugin runs");
        assert_eq!(confirmed["exit_code"], json!(0));

        let audit = read_audit(&paths, Some(10)).expect("read audit");
        assert!(audit.iter().any(|event| event.event == "plugin_run"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn bridge_status_shape_and_external_detection() {
        let root = short_temp_dir("bridge");
        let config = BridgeConfig::for_state_root(root.join("runtime"));
        let handle = freelens_bridge::start_server(config.clone())
            .await
            .expect("start bridge");
        let mut events = handle.subscribe();
        let value = bridge_status_payload(
            true,
            false,
            &handle.socket_path,
            &handle.token_path,
            &config.state,
            None,
        )
        .await;
        assert!(
            tokio::time::timeout(Duration::from_millis(250), events.recv())
                .await
                .is_err(),
            "status for an owned bridge must not probe the socket and emit client events"
        );
        assert_eq!(value["running"], json!(true));
        assert_eq!(value["external"], json!(false));
        assert_eq!(value["protocol"], json!("freelens.bridge/v1"));
        assert_eq!(value["pending"], json!(0));
        assert_eq!(
            value["socket_path"],
            json!(handle.socket_path.display().to_string())
        );
        assert_eq!(
            value["token_path"],
            json!(handle.token_path.display().to_string())
        );
        assert!(value["error"].is_null());

        let second = freelens_bridge::start_server(config.clone()).await;
        assert!(matches!(second, Err(BridgeError::AlreadyRunning(_))));

        let external = bridge_status_payload(
            false,
            true,
            &handle.socket_path,
            &handle.token_path,
            &config.state,
            None,
        )
        .await;
        assert_eq!(external["running"], json!(true));
        assert_eq!(external["external"], json!(true));

        handle.shutdown().await;
        let offline = bridge_status_payload(
            false,
            true,
            &config.socket_path,
            &config.token_path,
            &config.state,
            None,
        )
        .await;
        assert_eq!(offline["running"], json!(false));
        assert_eq!(offline["external"], json!(false));
        assert!(offline["error"].as_str().is_some());
        let _ = std::fs::remove_dir_all(&root);
    }
}
