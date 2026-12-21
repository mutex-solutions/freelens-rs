//! Permissioned capability broker for sandboxed extensions.

use std::path::PathBuf;
use std::time::Duration;

use chrono::Utc;
use freelens_core::{
    ChangeRequest, ConnectOptions, EventQuery, LogOptions, ResourceCatalog, ResourceQuery,
    ResourceSummary, Session, StatePaths, cluster_summary, diagnose_workload, filter_log_lines,
    get_resource, list_contexts, list_events, list_resources, load_kubeconfig, plan_change,
    pod_logs, read_audit, redact_for_agent, redact_text, resolve_single_container, resource_value,
    summarize_resource, top_nodes, top_pods, truncate_log_text,
};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::error::ExtensionError;
use crate::manifest::{ExtensionManifest, Permission};

const DEFAULT_LOG_TAIL_LINES: u32 = 200;
const MAX_LOG_TAIL_LINES: u32 = 2000;
const DEFAULT_LOG_MAX_BYTES: u32 = 65_536;
const MAX_LOG_MAX_BYTES: u32 = 1_048_576;

/// Execution context for broker requests: local state, kubeconfig override and
/// a client label used only for local debug logging.
#[derive(Clone, Debug)]
pub struct BrokerContext {
    pub state: StatePaths,
    pub kubeconfig: Option<PathBuf>,
    pub client_label: String,
}

const P_CLUSTER: &[Permission] = &[Permission::ClusterRead];
const P_RESOURCES: &[Permission] = &[Permission::ResourcesRead];
const P_EVENTS: &[Permission] = &[Permission::EventsRead];
const P_LOGS: &[Permission] = &[Permission::LogsRead];
const P_METRICS: &[Permission] = &[Permission::MetricsRead];
const P_AUDIT: &[Permission] = &[Permission::AuditRead];
const P_PLAN: &[Permission] = &[Permission::ActionsPlan];
const P_DIAGNOSE: &[Permission] = &[
    Permission::ResourcesRead,
    Permission::LogsRead,
    Permission::EventsRead,
];

fn required_permissions(method: &str) -> Option<&'static [Permission]> {
    match method {
        "contexts.list" | "cluster.summary" => Some(P_CLUSTER),
        "resources.list" | "resources.get" => Some(P_RESOURCES),
        "events.list" => Some(P_EVENTS),
        "logs.get" => Some(P_LOGS),
        "metrics.top_pods" | "metrics.top_nodes" => Some(P_METRICS),
        "diagnose.workload" => Some(P_DIAGNOSE),
        "audit.tail" => Some(P_AUDIT),
        "plan.change" => Some(P_PLAN),
        _ => None,
    }
}

/// Dispatch one broker request. Permissions are enforced before any cluster
/// call; unknown methods are rejected; no shell/exec/arbitrary HTTP exists.
pub async fn handle_broker_request(
    manifest: &ExtensionManifest,
    method: &str,
    params: Value,
    ctx: &BrokerContext,
) -> Result<Value, ExtensionError> {
    let Some(required) = required_permissions(method) else {
        return Err(ExtensionError::UnknownMethod(method.to_string()));
    };
    for permission in required {
        if !manifest.has_permission(*permission) {
            return Err(ExtensionError::PermissionDenied(format!(
                "method {method} requires permission {}",
                permission.as_str()
            )));
        }
    }

    tracing::debug!(
        extension = %manifest.name,
        client = %ctx.client_label,
        method,
        "handling extension broker request"
    );

    let params = if params.is_null() { json!({}) } else { params };
    match method {
        "contexts.list" => broker_contexts_list(ctx),
        "cluster.summary" => {
            let params: ContextParams = parse_params(params)?;
            broker_cluster_summary(ctx, params).await
        }
        "resources.list" => {
            let params: ResourcesListParams = parse_params(params)?;
            broker_resources_list(ctx, params).await
        }
        "resources.get" => {
            let params: ResourcesGetParams = parse_params(params)?;
            broker_resources_get(ctx, params).await
        }
        "events.list" => {
            let params: EventsListParams = parse_params(params)?;
            broker_events_list(ctx, params).await
        }
        "logs.get" => {
            let params: LogsGetParams = parse_params(params)?;
            broker_logs_get(ctx, params).await
        }
        "metrics.top_pods" => {
            let params: TopPodsParams = parse_params(params)?;
            broker_top_pods(ctx, params).await
        }
        "metrics.top_nodes" => {
            let params: ContextParams = parse_params(params)?;
            broker_top_nodes(ctx, params).await
        }
        "diagnose.workload" => {
            let params: DiagnoseParams = parse_params(params)?;
            broker_diagnose_workload(ctx, params).await
        }
        "audit.tail" => {
            let params: AuditTailParams = parse_params(params)?;
            broker_audit_tail(ctx, params)
        }
        "plan.change" => {
            let params: PlanChangeParams = parse_params(params)?;
            broker_plan_change(ctx, manifest, params).await
        }
        _ => Err(ExtensionError::UnknownMethod(method.to_string())),
    }
}

fn parse_params<T: DeserializeOwned>(params: Value) -> Result<T, ExtensionError> {
    serde_json::from_value(params)
        .map_err(|err| ExtensionError::Message(format!("invalid params: {err}")))
}

fn non_empty(value: Option<String>) -> Option<String> {
    value.filter(|item| !item.is_empty())
}

fn required_arg(value: &str, field: &str) -> Result<String, ExtensionError> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(ExtensionError::Message(format!(
            "missing required parameter `{field}`"
        )));
    }
    Ok(trimmed.to_string())
}

async fn connect_session(
    ctx: &BrokerContext,
    context: Option<String>,
) -> Result<Session, ExtensionError> {
    let options = ConnectOptions {
        context: non_empty(context),
        kubeconfig: ctx.kubeconfig.clone(),
        ..ConnectOptions::default()
    };
    Session::connect(&options)
        .await
        .map_err(ExtensionError::Core)
}

async fn discover_catalog(session: &Session) -> Result<ResourceCatalog, ExtensionError> {
    ResourceCatalog::discover(session.client())
        .await
        .map_err(ExtensionError::Core)
}

fn sanitize_summary(mut summary: ResourceSummary) -> ResourceSummary {
    summary.columns = summary
        .columns
        .into_iter()
        .map(|(key, value)| (key, redact_text(&value)))
        .collect();
    summary
}

#[derive(Debug, Default, Deserialize)]
struct ContextParams {
    #[serde(default)]
    context: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct ResourcesListParams {
    #[serde(default)]
    context: Option<String>,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    namespace: Option<String>,
    #[serde(default)]
    all_namespaces: bool,
    #[serde(default)]
    label_selector: Option<String>,
    #[serde(default)]
    field_selector: Option<String>,
    #[serde(default)]
    limit: Option<u32>,
    #[serde(default)]
    continue_token: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct ResourcesGetParams {
    #[serde(default)]
    context: Option<String>,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    namespace: Option<String>,
    #[serde(default)]
    detail: Option<DetailParam>,
    #[serde(default)]
    detailed: Option<bool>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum DetailParam {
    Bool(bool),
    Text(String),
}

fn parse_detail(
    detail: Option<DetailParam>,
    detailed: Option<bool>,
) -> Result<bool, ExtensionError> {
    match detail {
        Some(DetailParam::Bool(value)) => Ok(value),
        Some(DetailParam::Text(text)) => match text.to_ascii_lowercase().as_str() {
            "detailed" | "detail" | "full" => Ok(true),
            "concise" | "summary" | "compact" | "brief" | "default" => Ok(false),
            other => Err(ExtensionError::Message(format!(
                "invalid detail {other:?}; expected \"concise\" or \"detailed\""
            ))),
        },
        None => Ok(detailed.unwrap_or(false)),
    }
}

#[derive(Debug, Default, Deserialize)]
struct EventsListParams {
    #[serde(default)]
    context: Option<String>,
    #[serde(default)]
    namespace: Option<String>,
    #[serde(default)]
    all_namespaces: bool,
    #[serde(default)]
    warning_only: bool,
    #[serde(default)]
    field_selector: Option<String>,
    #[serde(default)]
    limit: Option<u32>,
}

#[derive(Debug, Default, Deserialize)]
struct LogsGetParams {
    #[serde(default)]
    context: Option<String>,
    #[serde(default)]
    pod: String,
    #[serde(default)]
    namespace: Option<String>,
    #[serde(default)]
    container: Option<String>,
    #[serde(default)]
    previous: bool,
    #[serde(default)]
    tail_lines: Option<u32>,
    #[serde(default)]
    since_seconds: Option<i64>,
    #[serde(default)]
    grep: Option<String>,
    #[serde(default)]
    max_bytes: Option<u32>,
}

#[derive(Debug, Default, Deserialize)]
struct TopPodsParams {
    #[serde(default)]
    context: Option<String>,
    #[serde(default)]
    namespace: Option<String>,
    #[serde(default)]
    all_namespaces: bool,
}

#[derive(Debug, Default, Deserialize)]
struct DiagnoseParams {
    #[serde(default)]
    context: Option<String>,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    namespace: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct AuditTailParams {
    #[serde(default)]
    limit: Option<usize>,
}

#[derive(Debug, Deserialize)]
struct PlanChangeParams {
    #[serde(default)]
    context: Option<String>,
    request: ChangeRequest,
}

fn broker_contexts_list(ctx: &BrokerContext) -> Result<Value, ExtensionError> {
    let kubeconfig = load_kubeconfig(ctx.kubeconfig.as_deref())?;
    let contexts = list_contexts(&kubeconfig);
    Ok(serde_json::to_value(contexts)?)
}

async fn broker_cluster_summary(
    ctx: &BrokerContext,
    params: ContextParams,
) -> Result<Value, ExtensionError> {
    let mut session = connect_session(ctx, params.context).await?;
    session.enrich_identity().await;
    let catalog = discover_catalog(&session).await?;
    let summary = cluster_summary(&session, &catalog).await?;
    Ok(serde_json::to_value(summary)?)
}

async fn broker_resources_list(
    ctx: &BrokerContext,
    params: ResourcesListParams,
) -> Result<Value, ExtensionError> {
    let kind = required_arg(&params.kind, "kind")?;
    let session = connect_session(ctx, params.context).await?;
    let catalog = discover_catalog(&session).await?;
    let namespace_param = non_empty(params.namespace.map(|ns| ns.trim().to_string()));
    let (descriptor, namespace) = freelens_core::resolve_with_namespace(
        &session,
        &catalog,
        &kind,
        namespace_param.as_deref(),
        params.all_namespaces,
    )?;
    let query = ResourceQuery {
        label_selector: non_empty(params.label_selector),
        field_selector: non_empty(params.field_selector),
        limit: params.limit,
        continue_token: non_empty(params.continue_token),
    };
    let listed = list_resources(&session, &descriptor, namespace.as_deref(), &query).await?;
    let now = Utc::now();
    let mut items = Vec::with_capacity(listed.items().len());
    for item in listed.items() {
        let value = serde_json::to_value(item)?;
        items.push(sanitize_summary(summarize_resource(&value, now)));
    }
    Ok(json!({
        "context": session.identity(),
        "kind": descriptor.kind,
        "items": items,
        "truncated": listed.truncated,
        "continue_token": listed.continue_token,
    }))
}

async fn broker_resources_get(
    ctx: &BrokerContext,
    params: ResourcesGetParams,
) -> Result<Value, ExtensionError> {
    let kind = required_arg(&params.kind, "kind")?;
    let name = required_arg(&params.name, "name")?;
    let detailed = parse_detail(params.detail, params.detailed)?;
    let session = connect_session(ctx, params.context).await?;
    let catalog = discover_catalog(&session).await?;
    let descriptor = catalog.resolve(&kind)?;
    let namespace = non_empty(params.namespace.map(|ns| ns.trim().to_string()));
    let object = get_resource(&session, &descriptor, &name, namespace.as_deref(), false).await?;
    let value = resource_value(&object)?;
    let now = Utc::now();
    let summary = sanitize_summary(summarize_resource(&value, now));
    let resource = redact_for_agent(&value, detailed);
    Ok(json!({
        "context": session.identity(),
        "kind": descriptor.kind,
        "name": summary.name,
        "namespace": summary.namespace,
        "detail": if detailed { "detailed" } else { "concise" },
        "summary": summary,
        "resource": resource,
    }))
}

async fn broker_events_list(
    ctx: &BrokerContext,
    params: EventsListParams,
) -> Result<Value, ExtensionError> {
    let session = connect_session(ctx, params.context).await?;
    let catalog = discover_catalog(&session).await?;
    let query = EventQuery {
        namespace: non_empty(params.namespace.map(|ns| ns.trim().to_string())),
        all_namespaces: params.all_namespaces,
        field_selector: non_empty(params.field_selector),
        warning_only: params.warning_only,
        limit: params.limit,
    };
    let raw_events = list_events(&session, &catalog, &query).await?;
    let now = Utc::now();
    let events: Vec<ResourceSummary> = raw_events
        .iter()
        .map(|value| sanitize_summary(summarize_resource(value, now)))
        .collect();
    let truncated = params
        .limit
        .is_some_and(|limit| limit > 0 && events.len() >= limit as usize);
    Ok(json!({
        "context": session.identity(),
        "events": events,
        "count": events.len(),
        "truncated": truncated,
    }))
}

async fn broker_logs_get(
    ctx: &BrokerContext,
    params: LogsGetParams,
) -> Result<Value, ExtensionError> {
    let pod = required_arg(&params.pod, "pod")?;
    if let Some(seconds) = params.since_seconds
        && seconds <= 0
    {
        return Err(ExtensionError::Message(
            "`since_seconds` must be positive".to_string(),
        ));
    }
    let tail_lines = params
        .tail_lines
        .unwrap_or(DEFAULT_LOG_TAIL_LINES)
        .clamp(1, MAX_LOG_TAIL_LINES) as i64;
    let max_bytes = params
        .max_bytes
        .unwrap_or(DEFAULT_LOG_MAX_BYTES)
        .clamp(1, MAX_LOG_MAX_BYTES) as usize;
    let grep = non_empty(params.grep);
    let session = connect_session(ctx, params.context).await?;
    let namespace = non_empty(params.namespace.map(|ns| ns.trim().to_string()))
        .unwrap_or_else(|| session.default_namespace().to_string());
    let requested_container = params.container.filter(|value| !value.is_empty());
    let container =
        resolve_single_container(&session, &namespace, &pod, requested_container.as_deref())
            .await?;
    let options = LogOptions {
        container: container.clone(),
        previous: params.previous,
        timestamps: false,
        tail_lines: Some(tail_lines),
        since_seconds: params.since_seconds,
        limit_bytes: None,
        follow: false,
    };
    let raw = pod_logs(&session, &namespace, &pod, &options).await?;
    let filtered = filter_log_lines(&raw, grep.as_deref())?;
    let redacted = redact_text(&filtered);
    let (text, truncated, omitted) = truncate_log_text(&redacted, max_bytes);
    Ok(json!({
        "context": session.identity(),
        "pod": pod,
        "namespace": namespace,
        "container": container,
        "text": text,
        "truncated": truncated,
        "omitted": omitted,
    }))
}

async fn broker_top_pods(
    ctx: &BrokerContext,
    params: TopPodsParams,
) -> Result<Value, ExtensionError> {
    let session = connect_session(ctx, params.context).await?;
    let namespace = non_empty(params.namespace.map(|ns| ns.trim().to_string()));
    let pods = top_pods(&session, namespace.as_deref(), params.all_namespaces).await?;
    Ok(json!({
        "context": session.identity(),
        "pods": pods,
    }))
}

async fn broker_top_nodes(
    ctx: &BrokerContext,
    params: ContextParams,
) -> Result<Value, ExtensionError> {
    let session = connect_session(ctx, params.context).await?;
    let nodes = top_nodes(&session).await?;
    Ok(json!({
        "context": session.identity(),
        "nodes": nodes,
    }))
}

async fn broker_diagnose_workload(
    ctx: &BrokerContext,
    params: DiagnoseParams,
) -> Result<Value, ExtensionError> {
    let kind = required_arg(&params.kind, "kind")?;
    let name = required_arg(&params.name, "name")?;
    let namespace = non_empty(params.namespace.map(|ns| ns.trim().to_string()));
    let session = connect_session(ctx, params.context).await?;
    let catalog = discover_catalog(&session).await?;
    let diagnosis = diagnose_workload(
        &session,
        &catalog,
        &kind,
        &name,
        namespace.as_deref(),
        false,
    )
    .await?;
    Ok(serde_json::to_value(diagnosis)?)
}

fn broker_audit_tail(
    ctx: &BrokerContext,
    params: AuditTailParams,
) -> Result<Value, ExtensionError> {
    let events = read_audit(&ctx.state, params.limit)?;
    Ok(serde_json::to_value(events)?)
}

async fn broker_plan_change(
    ctx: &BrokerContext,
    manifest: &ExtensionManifest,
    params: PlanChangeParams,
) -> Result<Value, ExtensionError> {
    let session = connect_session(ctx, params.context).await?;
    let catalog = discover_catalog(&session).await?;
    let plan = plan_change(
        &session,
        &catalog,
        &ctx.state,
        params.request,
        Some(format!("extension:{}", manifest.name)),
        Some(Duration::from_secs(300)),
        false,
    )
    .await?;
    Ok(serde_json::to_value(plan)?)
}
