//! RPC method handlers for `freelens.bridge/v1`.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use freelens_core::{
    ChangeRequest, ConnectOptions, CoreError, PlanStatus, ResourceCatalog, Session, approve_plan,
    cluster_summary, deny_plan, execute_plan, list_contexts, list_plans, load_kubeconfig,
    load_plan, plan_change, plan_is_expired, read_audit, redact_text,
};
use serde::Serialize;
use serde_json::{Value, json};

use crate::PROTOCOL;
use crate::protocol::{BridgeError, METHODS};
use crate::server::{ServerState, broadcast_event};

const DEFAULT_WAIT_SECONDS: u64 = 60;
const MAX_WAIT_SECONDS: u64 = 300;
const DEFAULT_POLL_MS: u64 = 200;

/// Dispatch one validated request to its method handler.
pub(crate) async fn dispatch(
    state: &ServerState,
    method: &str,
    params: &Value,
) -> Result<Value, BridgeError> {
    if !params.is_object() {
        return Err(BridgeError::InvalidParams(
            "params must be a JSON object".to_string(),
        ));
    }
    match method {
        "hello" | "capabilities" => Ok(hello(state)),
        "health" => handle_health(state),
        "contexts.list" => handle_contexts_list(state, params),
        "cluster.summary" => handle_cluster_summary(state, params).await,
        "actions.plan" => handle_actions_plan(state, params).await,
        "approvals.list" => handle_approvals_list(state, params),
        "approvals.get" => handle_approvals_get(state, params),
        "approvals.decide" => handle_approvals_decide(state, params),
        "approvals.wait" => handle_approvals_wait(state, params).await,
        "actions.execute" => handle_actions_execute(state, params).await,
        "audit.query" => handle_audit_query(state, params),
        other => Err(BridgeError::MethodNotFound(format!(
            "unknown method `{other}`"
        ))),
    }
}

fn hello(state: &ServerState) -> Value {
    json!({
        "protocol": PROTOCOL,
        "version": env!("CARGO_PKG_VERSION"),
        "bridge_pid": std::process::id(),
        "methods": METHODS,
        "state_dir": state.config.state.root.display().to_string(),
        "socket_path": state.config.socket_path.display().to_string(),
    })
}

fn handle_health(state: &ServerState) -> Result<Value, BridgeError> {
    let plans = list_plans(&state.config.state, None).map_err(BridgeError::from)?;
    let pending_approvals = plans
        .iter()
        .filter(|plan| matches!(plan.status, PlanStatus::Pending))
        .count();
    Ok(json!({
        "ok": true,
        "version": env!("CARGO_PKG_VERSION"),
        "uptime_ms": state.started.elapsed().as_millis() as u64,
        "pending_approvals": pending_approvals,
        "clients": state
            .active_clients
            .load(std::sync::atomic::Ordering::SeqCst),
    }))
}

fn handle_contexts_list(state: &ServerState, params: &Value) -> Result<Value, BridgeError> {
    let kubeconfig = resolve_kubeconfig(state, params)?;
    let loaded = load_kubeconfig(kubeconfig.as_deref()).map_err(BridgeError::from)?;
    to_json(&list_contexts(&loaded))
}

async fn handle_cluster_summary(state: &ServerState, params: &Value) -> Result<Value, BridgeError> {
    let context = optional_non_empty_string(params, "context")?;
    let kubeconfig = resolve_kubeconfig(state, params)?;
    let mut session = connect(context, kubeconfig).await?;
    session.enrich_identity().await;
    let catalog = ResourceCatalog::discover(session.client())
        .await
        .map_err(BridgeError::from)?;
    let summary = cluster_summary(&session, &catalog)
        .await
        .map_err(BridgeError::from)?;
    Ok(json!({
        "identity": session.identity(),
        "summary": summary,
    }))
}

async fn handle_actions_plan(state: &ServerState, params: &Value) -> Result<Value, BridgeError> {
    let context = optional_non_empty_string(params, "context")?;
    let kubeconfig = resolve_kubeconfig(state, params)?;
    let request_value = params
        .get("request")
        .filter(|value| !value.is_null())
        .ok_or_else(|| {
            BridgeError::InvalidParams("missing required parameter `request`".to_string())
        })?;
    let request: ChangeRequest = serde_json::from_value(request_value.clone())
        .map_err(|err| BridgeError::InvalidParams(format!("invalid `request`: {err}")))?;
    let client =
        optional_non_empty_string(params, "client")?.unwrap_or_else(|| "bridge".to_string());
    let expires_in = optional_u64(params, "expires_seconds")?.map(Duration::from_secs);
    let server_dry_run = optional_bool(params, "server_dry_run")?.unwrap_or(false);

    let mut session = connect(context, kubeconfig).await?;
    session.enrich_identity().await;
    let catalog = ResourceCatalog::discover(session.client())
        .await
        .map_err(BridgeError::from)?;
    let plan = plan_change(
        &session,
        &catalog,
        &state.config.state,
        request,
        Some(client),
        expires_in,
        server_dry_run,
    )
    .await
    .map_err(BridgeError::from)?;
    let data = to_json(&plan)?;
    broadcast_event(&state.events, "plan.created", data.clone());
    Ok(data)
}

fn handle_approvals_list(state: &ServerState, params: &Value) -> Result<Value, BridgeError> {
    let limit = optional_limit(params)?;
    let status =
        optional_non_empty_string(params, "status")?.map(|value| value.to_ascii_lowercase());
    let mut plans = list_plans(&state.config.state, None).map_err(BridgeError::from)?;
    if let Some(status) = status {
        plans.retain(|plan| plan_status_name(&plan.status) == status);
    }
    if let Some(limit) = limit {
        plans.truncate(limit);
    }
    to_json(&plans)
}

fn handle_approvals_get(state: &ServerState, params: &Value) -> Result<Value, BridgeError> {
    let plan_id = required_string(params, "plan_id")?;
    let plan = load_plan(&state.config.state, &plan_id).map_err(BridgeError::from)?;
    to_json(&plan)
}

fn handle_approvals_decide(state: &ServerState, params: &Value) -> Result<Value, BridgeError> {
    let plan_id = required_string(params, "plan_id")?;
    let decision = required_string(params, "decision")?.to_ascii_lowercase();
    let decided_by = optional_non_empty_string(params, "decided_by")?
        .unwrap_or_else(|| "desktop-ui".to_string());
    let reason = optional_non_empty_string(params, "reason")?;
    match decision.as_str() {
        "approve" => {
            let approval = approve_plan(&state.config.state, &plan_id, &decided_by)
                .map_err(BridgeError::from)?;
            let plan = load_plan(&state.config.state, &plan_id).map_err(BridgeError::from)?;
            let event_data = json!({
                "plan_id": &plan.plan_id,
                "decision": "approved",
                "decided_by": &decided_by,
                "approval": &approval,
                "plan": &plan,
            });
            broadcast_event(&state.events, "approval.decided", event_data);
            Ok(json!({"approval": &approval, "plan": &plan}))
        }
        "deny" => {
            let plan = deny_plan(
                &state.config.state,
                &plan_id,
                &decided_by,
                reason.as_deref(),
            )
            .map_err(BridgeError::from)?;
            let event_data = json!({
                "plan_id": &plan.plan_id,
                "decision": "denied",
                "decided_by": &decided_by,
                "reason": &reason,
                "plan": &plan,
            });
            broadcast_event(&state.events, "approval.decided", event_data);
            Ok(json!({"plan": &plan}))
        }
        other => Err(BridgeError::InvalidParams(format!(
            "`decision` must be \"approve\" or \"deny\", got {other:?}"
        ))),
    }
}

async fn handle_approvals_wait(state: &ServerState, params: &Value) -> Result<Value, BridgeError> {
    let plan_id = required_string(params, "plan_id")?;
    let timeout_secs = optional_u64(params, "timeout_seconds")?
        .unwrap_or(DEFAULT_WAIT_SECONDS)
        .min(MAX_WAIT_SECONDS);
    let poll_ms = optional_u64(params, "poll_ms")?
        .unwrap_or(DEFAULT_POLL_MS)
        .max(1);
    let deadline = Instant::now() + Duration::from_secs(timeout_secs);
    loop {
        match load_plan(&state.config.state, &plan_id) {
            Ok(plan) => {
                if plan.status != PlanStatus::Pending {
                    return to_json(&plan);
                }
                if plan_is_expired(&plan) {
                    return Err(BridgeError::remote("timeout", "plan expired", "Timeout"));
                }
            }
            Err(CoreError::NotFound(_)) => {
                return Err(BridgeError::remote(
                    "not_found",
                    format!("plan {plan_id} not found"),
                    "NotFound",
                ));
            }
            Err(err) => return Err(BridgeError::from(err)),
        }
        let now = Instant::now();
        if now >= deadline {
            return Err(BridgeError::remote(
                "timeout",
                format!("timed out waiting for approval of plan {plan_id}"),
                "Timeout",
            ));
        }
        let poll = Duration::from_millis(poll_ms).min(deadline - now);
        tokio::time::sleep(poll).await;
    }
}

async fn handle_actions_execute(state: &ServerState, params: &Value) -> Result<Value, BridgeError> {
    let plan_id = required_string(params, "plan_id")?;
    let approval_id = required_string(params, "approval_id")?;
    let client =
        optional_non_empty_string(params, "client")?.unwrap_or_else(|| "bridge".to_string());
    let kubeconfig = resolve_kubeconfig(state, params)?;
    let plan = load_plan(&state.config.state, &plan_id).map_err(BridgeError::from)?;
    let mut session = connect(Some(plan.context.context.clone()), kubeconfig).await?;
    session.enrich_identity().await;
    let catalog = ResourceCatalog::discover(session.client())
        .await
        .map_err(BridgeError::from)?;
    match execute_plan(
        &session,
        &catalog,
        &state.config.state,
        &plan_id,
        &approval_id,
        Some(client.as_str()),
    )
    .await
    {
        Ok(execution) => {
            let data = to_json(&execution)?;
            broadcast_event(&state.events, "action.executed", data.clone());
            Ok(data)
        }
        Err(err) => {
            let reason = err.reason();
            let message = redact_text(&err.to_string());
            broadcast_event(
                &state.events,
                "action.failed",
                json!({
                    "plan_id": &plan_id,
                    "approval_id": &approval_id,
                    "client": &client,
                    "code": &reason,
                    "message": &message,
                }),
            );
            Err(BridgeError::from(err))
        }
    }
}

fn handle_audit_query(state: &ServerState, params: &Value) -> Result<Value, BridgeError> {
    let limit = optional_limit(params)?;
    let events = read_audit(&state.config.state, limit).map_err(BridgeError::from)?;
    to_json(&events)
}

async fn connect(
    context: Option<String>,
    kubeconfig: Option<PathBuf>,
) -> Result<Session, BridgeError> {
    Session::connect(&ConnectOptions {
        context,
        kubeconfig,
        ..ConnectOptions::default()
    })
    .await
    .map_err(BridgeError::from)
}

fn resolve_kubeconfig(state: &ServerState, params: &Value) -> Result<Option<PathBuf>, BridgeError> {
    Ok(optional_non_empty_string(params, "kubeconfig")?
        .map(PathBuf::from)
        .or_else(|| state.config.kubeconfig.clone()))
}

fn to_json<T: Serialize>(value: &T) -> Result<Value, BridgeError> {
    serde_json::to_value(value).map_err(|err| BridgeError::Json(err.to_string()))
}

fn plan_status_name(status: &PlanStatus) -> String {
    format!("{status:?}").to_ascii_lowercase()
}

fn optional_string(params: &Value, key: &str) -> Result<Option<String>, BridgeError> {
    match params.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => Ok(Some(value.clone())),
        Some(_) => Err(BridgeError::InvalidParams(format!(
            "`{key}` must be a string"
        ))),
    }
}

fn optional_non_empty_string(params: &Value, key: &str) -> Result<Option<String>, BridgeError> {
    Ok(optional_string(params, key)?.filter(|value| !value.is_empty()))
}

fn required_string(params: &Value, key: &str) -> Result<String, BridgeError> {
    match optional_string(params, key)? {
        Some(value) if !value.is_empty() => Ok(value),
        Some(_) => Err(BridgeError::InvalidParams(format!(
            "`{key}` must not be empty"
        ))),
        None => Err(BridgeError::InvalidParams(format!(
            "missing required parameter `{key}`"
        ))),
    }
}

fn optional_u64(params: &Value, key: &str) -> Result<Option<u64>, BridgeError> {
    match params.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value.as_u64().map(Some).ok_or_else(|| {
            BridgeError::InvalidParams(format!("`{key}` must be a non-negative integer"))
        }),
    }
}

fn optional_bool(params: &Value, key: &str) -> Result<Option<bool>, BridgeError> {
    match params.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(value)) => Ok(Some(*value)),
        Some(_) => Err(BridgeError::InvalidParams(format!(
            "`{key}` must be a boolean"
        ))),
    }
}

fn optional_limit(params: &Value) -> Result<Option<usize>, BridgeError> {
    optional_u64(params, "limit")?
        .map(|value| {
            usize::try_from(value)
                .map_err(|_| BridgeError::InvalidParams("`limit` is too large".to_string()))
        })
        .transpose()
}
