//! Optional desktop bridge integration for approval-gated MCP tools.
//!
//! The bridge mode is auto-detected at request time: `FREELENS_BRIDGE=off`
//! always uses direct core, `FREELENS_BRIDGE=on` requires a running bridge
//! daemon, and the default `auto` uses the bridge when available and falls
//! back to direct core otherwise.

use std::time::Duration;

use freelens_bridge::BridgeError;
use freelens_core::{ActionExecution, ActionPlan, ChangeRequest, redact_text};
use serde_json::json;

use crate::envelope::ToolFailure;
use crate::planning::{
    PLAN_TTL_SECS, clamp_wait_seconds, parse_bridge_execution, parse_bridge_plan,
};

pub(crate) const BRIDGE_DAEMON_NOT_RUNNING: &str =
    "bridge daemon not running; start `freelens daemon` or set FREELENS_BRIDGE=off/auto";

/// How `FREELENS_BRIDGE` selects bridge usage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BridgeMode {
    Off,
    On,
    Auto,
}

impl BridgeMode {
    pub(crate) fn from_env() -> Self {
        Self::from_value(std::env::var("FREELENS_BRIDGE").ok().as_deref())
    }

    /// Parse a `FREELENS_BRIDGE` value; unknown or missing values default to auto.
    pub(crate) fn from_value(value: Option<&str>) -> Self {
        match value
            .map(str::trim)
            .unwrap_or_default()
            .to_ascii_lowercase()
            .as_str()
        {
            "off" => Self::Off,
            "on" => Self::On,
            "auto" | "" => Self::Auto,
            other => {
                tracing::warn!(
                    value = other,
                    "unrecognized FREELENS_BRIDGE value; using auto mode"
                );
                Self::Auto
            }
        }
    }
}

/// Bridge mode resolved once per tool request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BridgeContext {
    pub(crate) mode: BridgeMode,
    pub(crate) active: bool,
}

impl BridgeContext {
    /// Detect bridge availability with a short health check.
    pub(crate) async fn detect() -> Result<Self, ToolFailure> {
        let mode = BridgeMode::from_env();
        match mode {
            BridgeMode::Off => Ok(Self {
                mode,
                active: false,
            }),
            BridgeMode::On => {
                if freelens_bridge::is_running_default().await {
                    Ok(Self { mode, active: true })
                } else {
                    Err(bridge_daemon_not_running())
                }
            }
            BridgeMode::Auto => {
                let active = freelens_bridge::is_running_default().await;
                Ok(Self { mode, active })
            }
        }
    }

    pub(crate) fn is_auto(&self) -> bool {
        self.mode == BridgeMode::Auto
    }
}

/// Error from one bridge RPC: a structured bridge error or an unreadable payload.
#[derive(Debug)]
pub(crate) enum BridgeCallError {
    Bridge(BridgeError),
    Decode(String),
}

impl BridgeCallError {
    pub(crate) fn into_failure(self, plan: Option<&ActionPlan>) -> ToolFailure {
        match self {
            Self::Bridge(err) => bridge_error_failure(&err, plan),
            Self::Decode(message) => bridge_protocol_failure(&message, plan),
        }
    }
}

pub(crate) fn bridge_daemon_not_running() -> ToolFailure {
    ToolFailure::new(
        "BridgeUnavailable",
        BRIDGE_DAEMON_NOT_RUNNING,
        "Start the Freelens desktop app or run `freelens daemon`, or set FREELENS_BRIDGE=off (or auto) to use direct local Kubernetes access and retry.",
        false,
    )
}

/// Whether an auto-mode request may fall back to direct core after a bridge failure.
///
/// Remote errors returned by the daemon (conflict, timeout, approval, not found)
/// are real operation outcomes and are mapped to actionable tool errors instead.
pub(crate) fn should_fallback_in_auto(err: &BridgeError) -> bool {
    !matches!(err, BridgeError::Remote { .. })
}

pub(crate) fn bridge_protocol_failure(message: &str, plan: Option<&ActionPlan>) -> ToolFailure {
    let failure = ToolFailure::new(
        "BridgeProtocol",
        redact_text(message),
        "The Freelens desktop bridge returned an unexpected response. Restart the Freelens desktop app or `freelens daemon` so its protocol matches this MCP server, or set FREELENS_BRIDGE=off/auto to use direct local access.",
        false,
    );
    failure.with_context(plan.map(|plan| &plan.context))
}

/// Map a bridge error to an actionable MCP tool failure.
pub(crate) fn bridge_error_failure(err: &BridgeError, plan: Option<&ActionPlan>) -> ToolFailure {
    let message = redact_text(&err.to_string());
    let code = err.code().to_ascii_lowercase().replace('_', "");
    let reason = err.reason().to_ascii_lowercase().replace('_', "");
    let (code_out, hint) = if code == "conflict" || reason == "conflict" {
        (
            "Conflict",
            "The cluster changed after planning or the plan hit a precondition conflict: re-plan and request approval again. Inspect current state with read tools; do not reuse or edit this plan.".to_string(),
        )
    } else if code == "timeout" || reason == "timeout" {
        (
            "Timeout",
            "The plan/approval expired or the bridge request timed out. Create a new plan and request approval again; a timed-out action may have reached the cluster, so inspect state with read tools before retrying non-idempotent actions.".to_string(),
        )
    } else if code.contains("approval") || reason.contains("approval") {
        let hint = match plan {
            Some(plan) => format!(
                "Plan {} is not executable with this approval: ask the human user to approve it in the Freelens desktop app or run `freelens approvals approve {}` in a TTY, then retry change_apply with the exact approval_id. Never self-approve or reuse an expired/consumed approval; inspect state with read tools if unsure.",
                plan.plan_id, plan.plan_id
            ),
            None => "This action requires out-of-band human approval. Ask the user to approve the plan in the Freelens desktop app or run `freelens approvals approve <plan_id>` in a TTY, then retry with the exact approval_id. Never self-approve or fabricate an approval_id.".to_string(),
        };
        ("ApprovalRequired", hint)
    } else if code.contains("notfound") || reason.contains("notfound") {
        let hint = match plan {
            Some(plan) => format!(
                "The plan or target resource was not found during execution. Verify plan {} still exists and inspect cluster state with read tools before re-planning.",
                plan.plan_id
            ),
            None => "The plan was not found by the Freelens desktop bridge daemon. Check plan_id and ensure the daemon and this MCP server use the same state directory (`FREELENS_STATE_DIR`/`XDG_STATE_HOME`); create a new plan with change_plan if needed.".to_string(),
        };
        ("NotFound", hint)
    } else if matches!(
        code.as_str(),
        "invalidparams" | "invalidrequest" | "invalidargument" | "kubeconfigerror"
    ) || matches!(reason.as_str(), "invalidargument" | "kubeconfigerror")
    {
        (
            "InvalidArgument",
            "The bridge daemon rejected the request or plan parameters. Check the tool arguments and cluster context, then retry; create a new plan with change_plan if the plan is no longer valid.".to_string(),
        )
    } else if code == "unauthorized"
        || reason == "unauthorized"
        || code == "forbidden"
        || reason == "forbidden"
    {
        if code == "forbidden" || reason == "forbidden" {
            (
                "Forbidden",
                "Kubernetes authentication or RBAC denied this request for the current identity. Check kubeconfig credentials and permissions (for example kubectl auth can-i <verb> <resource>), or use another context.".to_string(),
            )
        } else {
            (
                "Unauthorized",
                "The Freelens desktop bridge or Kubernetes API rejected authentication. Ensure the MCP server and daemon share the same runtime/state directory and token (restart the Freelens desktop app or `freelens daemon` if needed), and check kubeconfig credentials.".to_string(),
            )
        }
    } else if matches!(
        code.as_str(),
        "protocolmismatch" | "methodnotfound" | "jsonerror" | "alreadyrunning"
    ) || reason == "protocolmismatch"
    {
        (
            "BridgeProtocol",
            "Restart the Freelens desktop app or `freelens daemon` so the bridge protocol matches this MCP server, or set FREELENS_BRIDGE=off/auto to use direct local access.".to_string(),
        )
    } else if code == "ioerror" || reason == "ioerror" {
        (
            "BridgeUnavailable",
            "Could not reach the Freelens desktop bridge daemon. Start the Freelens desktop app or `freelens daemon`, or set FREELENS_BRIDGE=off/auto to use direct local access, then retry.".to_string(),
        )
    } else {
        (
            "BridgeError",
            "The Freelens desktop bridge request failed. Check that the daemon is running and healthy, or set FREELENS_BRIDGE=off/auto to use direct local access; inspect cluster state with read tools before retrying.".to_string(),
        )
    };
    let retryable = matches!(err, BridgeError::Io(_) | BridgeError::Other(_))
        || matches!(code.as_str(), "ioerror" | "internalerror");
    let failure = ToolFailure::new(code_out, message, hint, retryable);
    failure.with_context(plan.map(|plan| &plan.context))
}

/// Create a plan through the bridge daemon (`actions.plan`).
pub(crate) async fn create_plan(
    context: Option<&str>,
    request: &ChangeRequest,
) -> Result<ActionPlan, BridgeCallError> {
    let request = serde_json::to_value(request)
        .map_err(|err| BridgeCallError::Decode(format!("invalid change request: {err}")))?;
    let params = json!({
        "context": context,
        "request": request,
        "client": "mcp",
        "expires_seconds": PLAN_TTL_SECS,
        "server_dry_run": false,
    });
    let data = freelens_bridge::request_default("actions.plan", params)
        .await
        .map_err(BridgeCallError::Bridge)?;
    parse_bridge_plan(data).map_err(BridgeCallError::Decode)
}

/// Load a plan through the bridge daemon (`approvals.get`).
pub(crate) async fn get_plan(plan_id: &str) -> Result<ActionPlan, BridgeCallError> {
    let data = freelens_bridge::request_default("approvals.get", json!({ "plan_id": plan_id }))
        .await
        .map_err(BridgeCallError::Bridge)?;
    parse_bridge_plan(data).map_err(BridgeCallError::Decode)
}

/// Wait for approval through the bridge daemon (`approvals.wait`) within
/// `wait_seconds + 5` seconds.
pub(crate) async fn wait_for_plan(
    plan_id: &str,
    wait_seconds: u64,
) -> Result<ActionPlan, BridgeCallError> {
    let params = json!({
        "plan_id": plan_id,
        "timeout_seconds": clamp_wait_seconds(wait_seconds),
        "poll_ms": 200,
    });
    let timeout = Duration::from_secs(wait_seconds.saturating_add(5));
    let socket_path = freelens_bridge::default_socket_path();
    let token_path = freelens_bridge::default_token_path();
    let request = freelens_bridge::request_with_timeout(
        &socket_path,
        &token_path,
        "approvals.wait",
        params,
        timeout,
    );
    let data = match tokio::time::timeout(timeout, request).await {
        Ok(result) => result.map_err(BridgeCallError::Bridge)?,
        Err(_) => {
            return Err(BridgeCallError::Bridge(BridgeError::Timeout(format!(
                "approvals.wait timed out after {} ms",
                timeout.as_millis()
            ))));
        }
    };
    parse_bridge_plan(data).map_err(BridgeCallError::Decode)
}

/// Execute an approved plan through the bridge daemon (`actions.execute`).
pub(crate) async fn execute_plan(
    plan_id: &str,
    approval_id: &str,
) -> Result<ActionExecution, BridgeCallError> {
    let data = freelens_bridge::request_default(
        "actions.execute",
        json!({
            "plan_id": plan_id,
            "approval_id": approval_id,
            "client": "mcp",
        }),
    )
    .await
    .map_err(BridgeCallError::Bridge)?;
    parse_bridge_execution(data).map_err(BridgeCallError::Decode)
}

/// Approve or deny a pending plan through the bridge (`approvals.decide`).
pub(crate) async fn decide_plan(
    plan_id: &str,
    decision: &str,
    decided_by: &str,
    reason: Option<&str>,
) -> Result<serde_json::Value, BridgeCallError> {
    let mut params = json!({
        "plan_id": plan_id,
        "decision": decision,
        "decided_by": decided_by,
    });
    if let Some(reason) = reason {
        params["reason"] = json!(reason);
    }
    freelens_bridge::request_default("approvals.decide", params)
        .await
        .map_err(BridgeCallError::Bridge)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bridge_mode_parsing_handles_case_and_defaults_to_auto() {
        assert_eq!(BridgeMode::from_value(Some("off")), BridgeMode::Off);
        assert_eq!(BridgeMode::from_value(Some(" OFF ")), BridgeMode::Off);
        assert_eq!(BridgeMode::from_value(Some("on")), BridgeMode::On);
        assert_eq!(BridgeMode::from_value(Some("On")), BridgeMode::On);
        assert_eq!(BridgeMode::from_value(Some("auto")), BridgeMode::Auto);
        assert_eq!(BridgeMode::from_value(Some("AUTO")), BridgeMode::Auto);
        assert_eq!(BridgeMode::from_value(None), BridgeMode::Auto);
        assert_eq!(BridgeMode::from_value(Some("  ")), BridgeMode::Auto);
        assert_eq!(BridgeMode::from_value(Some("unexpected")), BridgeMode::Auto);
    }

    #[test]
    fn daemon_not_running_failure_is_actionable() {
        let failure = bridge_daemon_not_running();
        assert_eq!(failure.code, "BridgeUnavailable");
        assert_eq!(failure.message, BRIDGE_DAEMON_NOT_RUNNING);
        assert!(failure.message.contains("freelens daemon"));
        assert!(failure.message.contains("FREELENS_BRIDGE=off/auto"));
        assert!(failure.hint.contains("FREELENS_BRIDGE=off"));
    }

    #[test]
    fn bridge_errors_map_to_actionable_tool_failures() {
        let conflict = bridge_error_failure(
            &BridgeError::remote("Conflict", "precondition changed", "Conflict"),
            None,
        );
        assert_eq!(conflict.code, "Conflict");
        assert!(conflict.hint.contains("re-plan and request approval again"));
        assert!(!conflict.retryable);

        let timeout = bridge_error_failure(
            &BridgeError::remote("Timeout", "approval expired", "Timeout"),
            None,
        );
        assert_eq!(timeout.code, "Timeout");
        assert!(timeout.hint.contains("inspect state with read tools"));

        let approval = bridge_error_failure(
            &BridgeError::remote("ApprovalRequired", "approval mismatch", "ApprovalRequired"),
            None,
        );
        assert_eq!(approval.code, "ApprovalRequired");
        assert!(approval.hint.contains("Freelens desktop app"));
        assert!(approval.hint.contains("freelens approvals approve"));

        let not_found = bridge_error_failure(
            &BridgeError::remote("not_found", "plan missing", "NotFound"),
            None,
        );
        assert_eq!(not_found.code, "NotFound");
        assert!(not_found.hint.contains("plan_id"));

        let invalid = bridge_error_failure(&BridgeError::InvalidParams("bad".to_string()), None);
        assert_eq!(invalid.code, "InvalidArgument");

        let unauthorized = bridge_error_failure(
            &BridgeError::Unauthorized("token mismatch".to_string()),
            None,
        );
        assert_eq!(unauthorized.code, "Unauthorized");
        assert!(unauthorized.hint.contains("token"));

        let io = bridge_error_failure(&BridgeError::Io("connect refused".to_string()), None);
        assert_eq!(io.code, "BridgeUnavailable");
        assert!(io.hint.contains("freelens daemon"));
        assert!(io.retryable);

        let protocol = bridge_error_failure(
            &BridgeError::Protocol("unexpected protocol".to_string()),
            None,
        );
        assert_eq!(protocol.code, "BridgeProtocol");
        assert!(protocol.hint.contains("FREELENS_BRIDGE=off/auto"));
    }

    #[test]
    fn remote_outcomes_do_not_fall_back_but_transport_errors_do() {
        assert!(should_fallback_in_auto(&BridgeError::Io(
            "connect refused".to_string()
        )));
        assert!(should_fallback_in_auto(&BridgeError::Unauthorized(
            "token".to_string()
        )));
        assert!(should_fallback_in_auto(&BridgeError::Timeout(
            "request timeout".to_string()
        )));
        assert!(!should_fallback_in_auto(&BridgeError::remote(
            "Conflict", "changed", "Conflict"
        )));
        assert!(!should_fallback_in_auto(&BridgeError::remote(
            "ApprovalRequired",
            "denied",
            "ApprovalRequired"
        )));
    }
}
