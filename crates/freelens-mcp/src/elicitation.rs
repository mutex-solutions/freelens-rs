//! Human-in-the-loop elicitation / MRTR approval helpers.
//!
//! Two client flows are supported for a pending plan when the tool caller sets
//! `elicitation: true`:
//!
//! * Legacy clients that advertise form elicitation receive a server-initiated
//!   `elicitation/create` form with `decision` (`approve` | `deny`) and
//!   `confirm_plan_id`.
//! * MCP 2026-07-28 clients use Multi Round-Trip Requests: the server returns
//!   `InputRequiredResult` with the same form and an opaque `requestState`
//!   sealed with HMAC-SHA256 using a per-process random key, bound to the
//!   tool/plan/hash/request digest with a 300s TTL (SEP-2322).
//!
//! Only an accepted human response with `decision = "approve"` and the exact
//! plan id confirms approval. Tool argument booleans are never treated as
//! approval.

use std::fmt;
use std::sync::LazyLock;
use std::time::Duration;

use freelens_core::{ActionPlan, redact_text};
use rmcp::model::{
    ElicitRequest, ElicitRequestParams, ElicitResult, ElicitationAction, ElicitationSchema,
    EnumSchema, InputRequest, InputRequests, InputRequiredResult, InputResponses,
    RequestStateCodec, RequestStateError, SealOptions,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::planning::bounded_redacted_diff;

pub(crate) const ELICITATION_DECIDED_BY: &str = "mcp-elicitation";
pub(crate) const ELICITATION_DENY_REASON: &str = "denied via MCP elicitation";
pub(crate) const MRTR_STATE_TTL: Duration = Duration::from_secs(300);
pub(crate) const LEGACY_ELICITATION_TIMEOUT: Duration = Duration::from_secs(120);
pub(crate) const MRTR_RESPONSE_KEY: &str = "approval";

const STATE_VERSION: u8 = 1;
const MAX_SUMMARY_CHARS: usize = 400;
const MAX_TARGETS_CHARS: usize = 500;
const MAX_MESSAGE_DIFF_CHARS: usize = 1200;
const MAX_FIELD_DIFF_CHARS: usize = 600;

static PROCESS_STATE_CODEC: LazyLock<RequestStateCodec> = LazyLock::new(|| {
    // Two UUIDv4 values provide 32 bytes of per-process random key material.
    let mut key = Vec::with_capacity(32);
    key.extend_from_slice(uuid::Uuid::new_v4().as_bytes());
    key.extend_from_slice(uuid::Uuid::new_v4().as_bytes());
    RequestStateCodec::try_new(key).expect("32-byte request state key is accepted")
});

/// Per-process HMAC-SHA256 codec for MRTR `requestState`.
pub(crate) fn process_state_codec() -> &'static RequestStateCodec {
    &PROCESS_STATE_CODEC
}

/// Explicit human decision from an accepted form.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HumanDecision {
    Approve,
    Deny,
}

/// Human outcome of an elicitation round.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HumanOutcome {
    Approve,
    Deny,
    /// Declined, cancelled, or otherwise no approval decision; do not mutate.
    Pending,
}

impl From<HumanDecision> for HumanOutcome {
    fn from(decision: HumanDecision) -> Self {
        match decision {
            HumanDecision::Approve => Self::Approve,
            HumanDecision::Deny => Self::Deny,
        }
    }
}

/// Validation failure for elicitation form content or MRTR responses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum InputError {
    MissingResponse,
    MissingContent,
    MissingField(&'static str),
    InvalidDecision(String),
    ConfirmPlanIdMismatch,
    InvalidResponse(String),
}

impl fmt::Display for InputError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingResponse => write!(f, "missing elicitation response"),
            Self::MissingContent => write!(f, "elicitation response did not include form content"),
            Self::MissingField(field) => write!(f, "missing required form field `{field}`"),
            Self::InvalidDecision(value) => write!(
                f,
                "invalid decision {value:?}; expected \"approve\" or \"deny\""
            ),
            Self::ConfirmPlanIdMismatch => {
                write!(f, "confirm_plan_id does not exactly match the plan_id")
            }
            Self::InvalidResponse(message) => write!(f, "invalid elicitation response: {message}"),
        }
    }
}

/// Integrity / freshness failure for an MRTR `requestState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StateError {
    Invalid,
    Expired,
}

impl StateError {
    fn from_codec(error: RequestStateError) -> Self {
        match error {
            RequestStateError::Expired => Self::Expired,
            _ => Self::Invalid,
        }
    }
}

/// Decoded MRTR state bound into the HMAC-protected `requestState`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct MrtrState {
    pub(crate) v: u8,
    pub(crate) tool: String,
    pub(crate) plan_id: String,
    pub(crate) plan_hash: String,
    pub(crate) request_digest: String,
}

impl MrtrState {
    pub(crate) fn new(tool: &str, plan_id: &str, plan_hash: &str, request_digest: String) -> Self {
        Self {
            v: STATE_VERSION,
            tool: tool.to_string(),
            plan_id: plan_id.to_string(),
            plan_hash: plan_hash.to_string(),
            request_digest,
        }
    }
}

/// Deterministic SHA-256 digest of the originating MCP request fields.
///
/// Binding this digest into the sealed state prevents replaying an approval
/// form against a different tool, plan, approval id, or wait request.
pub(crate) fn request_digest(
    tool: &str,
    plan_id: &str,
    plan_hash: &str,
    approval_id: Option<&str>,
    wait_seconds: u64,
) -> String {
    let canonical = json!({
        "v": 1,
        "tool": tool,
        "plan_id": plan_id,
        "plan_hash": plan_hash,
        "approval_id": approval_id,
        "wait_seconds": wait_seconds,
        "elicitation": true,
    });
    let bytes = serde_json::to_vec(&canonical).unwrap_or_default();
    freelens_skills::sha256_hex(bytes)
}

/// Associated data authenticated alongside the sealed state payload.
pub(crate) fn state_associated_data(state: &MrtrState) -> String {
    format!(
        "freelens/mrtr-approval/v1|{}|{}|{}|{}|{}",
        state.v, state.tool, state.plan_id, state.plan_hash, state.request_digest
    )
}

/// Seal the state into an opaque, HMAC-protected `requestState` with a TTL.
pub(crate) fn seal_approval_state(
    codec: &RequestStateCodec,
    state: &MrtrState,
    ttl: Duration,
) -> Result<String, RequestStateError> {
    let associated = state_associated_data(state);
    codec.seal_json_with(
        state,
        &SealOptions::new()
            .associated_data(associated.as_bytes())
            .ttl(ttl),
    )
}

/// Verify and open an echoed `requestState` against the expected current request.
pub(crate) fn open_approval_state(
    codec: &RequestStateCodec,
    sealed: &str,
    expected: &MrtrState,
) -> Result<MrtrState, StateError> {
    let associated = state_associated_data(expected);
    let opened: MrtrState = codec
        .open_json_with(sealed, associated.as_bytes())
        .map_err(StateError::from_codec)?;
    if opened != *expected {
        return Err(StateError::Invalid);
    }
    Ok(opened)
}

/// Validate the flat form fields `decision` and `confirm_plan_id`.
pub(crate) fn validate_decision_fields(
    decision: &str,
    confirm_plan_id: &str,
    expected_plan_id: &str,
) -> Result<HumanDecision, InputError> {
    let parsed = match decision {
        "approve" => HumanDecision::Approve,
        "deny" => HumanDecision::Deny,
        other => return Err(InputError::InvalidDecision(other.to_string())),
    };
    if confirm_plan_id != expected_plan_id {
        return Err(InputError::ConfirmPlanIdMismatch);
    }
    Ok(parsed)
}

/// Parse accepted form content (`{decision, confirm_plan_id}`) as JSON.
pub(crate) fn validate_form_content(
    content: &Value,
    expected_plan_id: &str,
) -> Result<HumanDecision, InputError> {
    let Some(object) = content.as_object() else {
        return Err(InputError::InvalidResponse(
            "elicitation content must be an object".to_string(),
        ));
    };
    let decision = object
        .get("decision")
        .and_then(Value::as_str)
        .ok_or(InputError::MissingField("decision"))?;
    let confirm = object
        .get("confirm_plan_id")
        .and_then(Value::as_str)
        .ok_or(InputError::MissingField("confirm_plan_id"))?;
    validate_decision_fields(decision, confirm, expected_plan_id)
}

fn interpret_action(
    action: &ElicitationAction,
    content: Option<&Value>,
    expected_plan_id: &str,
) -> Result<HumanOutcome, InputError> {
    match action {
        ElicitationAction::Accept => {
            let content = content.ok_or(InputError::MissingContent)?;
            Ok(validate_form_content(content, expected_plan_id)?.into())
        }
        ElicitationAction::Decline | ElicitationAction::Cancel => Ok(HumanOutcome::Pending),
        _ => Ok(HumanOutcome::Pending),
    }
}

/// Interpret a legacy client's `ElicitResult`.
pub(crate) fn interpret_elicit_result(
    result: &ElicitResult,
    expected_plan_id: &str,
) -> Result<HumanOutcome, InputError> {
    interpret_action(&result.action, result.content.as_ref(), expected_plan_id)
}

/// Interpret MRTR `inputResponses` for the approval form.
pub(crate) fn interpret_mrtr_responses(
    responses: &InputResponses,
    expected_plan_id: &str,
) -> Result<HumanOutcome, InputError> {
    let value = responses
        .get(MRTR_RESPONSE_KEY)
        .or_else(|| {
            if responses.len() == 1 {
                responses.values().next()
            } else {
                None
            }
        })
        .ok_or(InputError::MissingResponse)?;
    let wire: MrtrResponseWire = serde_json::from_value(value.clone())
        .map_err(|error| InputError::InvalidResponse(error.to_string()))?;
    match wire.action.as_str() {
        "accept" => {
            let content = wire.content.as_ref().ok_or(InputError::MissingContent)?;
            Ok(validate_form_content(content, expected_plan_id)?.into())
        }
        "decline" | "cancel" => Ok(HumanOutcome::Pending),
        other => Err(InputError::InvalidResponse(format!(
            "unknown elicitation action {other:?}"
        ))),
    }
}

#[derive(Deserialize)]
struct MrtrResponseWire {
    action: String,
    #[serde(default)]
    content: Option<Value>,
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max_chars).collect();
    out.push_str("\n...[truncated]");
    out
}

fn diff_preview(plan: &ActionPlan, max_chars: usize) -> String {
    let diff = bounded_redacted_diff(&plan.diff);
    if diff.text.trim().is_empty() {
        "(no diff)".to_string()
    } else {
        truncate_chars(&diff.text, max_chars)
    }
}

fn targets_summary(plan: &ActionPlan, max_chars: usize) -> String {
    if plan.targets.is_empty() {
        return "none".to_string();
    }
    let parts: Vec<String> = plan
        .targets
        .iter()
        .map(|target| {
            let namespace = target.namespace.as_deref().unwrap_or("-");
            format!(
                "{} {} {}/{}",
                target.api_version, target.kind, namespace, target.name
            )
        })
        .collect();
    redact_text(&truncate_chars(&parts.join(", "), max_chars))
}

/// Flat elicitation form schema shared by legacy elicitation and MRTR.
pub(crate) fn approval_form_schema(plan: &ActionPlan) -> ElicitationSchema {
    let decision = EnumSchema::builder(vec!["approve".to_string(), "deny".to_string()])
        .description(format!(
            "Approve (execute) or deny plan {} (risk {}). Summary: {}",
            plan.plan_id,
            plan.risk.as_str(),
            redact_text(&truncate_chars(&plan.summary, MAX_SUMMARY_CHARS)),
        ))
        .build();
    let confirm_description = format!(
        "Type the exact plan id `{}` to confirm this human decision. Risk: {}; expires: {}; targets: {}. Diff preview (redacted, truncated):\n{}",
        plan.plan_id,
        plan.risk.as_str(),
        plan.expires_at,
        targets_summary(plan, MAX_TARGETS_CHARS),
        diff_preview(plan, MAX_FIELD_DIFF_CHARS),
    );
    ElicitationSchema::builder()
        .required_enum_schema("decision", decision)
        .required_string_with("confirm_plan_id", |schema| {
            schema
                .description(confirm_description)
                .min_length(1)
                .max_length(128)
        })
        .title(format!("Human approval for plan {}", plan.plan_id))
        .description(format!(
            "Explicit human decision for Freelens plan {} (risk {}).",
            plan.plan_id,
            plan.risk.as_str()
        ))
        .build()
        .expect("approval form schema is valid")
}

/// Human-readable elicitation message including redacted plan details.
pub(crate) fn approval_elicitation_message(plan: &ActionPlan, tool: &str) -> String {
    format!(
        "Human approval required for `{tool}` plan `{}` (risk: {}).\nSummary: {}\nContext: {} (cluster {}, namespace {})\nTargets: {}\nExpires: {}\n\nDiff preview (redacted, truncated):\n{}\n\nChoose decision \"approve\" to execute this plan or \"deny\" to reject it, and type the exact plan id `{}` in confirm_plan_id. Only a human response submitted through the MCP client is accepted; model-supplied approval flags are never treated as approval.",
        plan.plan_id,
        plan.risk.as_str(),
        redact_text(&truncate_chars(&plan.summary, MAX_SUMMARY_CHARS)),
        plan.context.context,
        redact_text(&plan.context.cluster),
        redact_text(&plan.context.namespace),
        targets_summary(plan, MAX_TARGETS_CHARS),
        plan.expires_at,
        diff_preview(plan, MAX_MESSAGE_DIFF_CHARS),
        plan.plan_id,
    )
}

/// Build the `InputRequiredResult` for the MCP 2026-07-28 MRTR approval round.
pub(crate) fn mrtr_input_required(
    plan: &ActionPlan,
    tool: &str,
    sealed_state: &str,
) -> InputRequiredResult {
    let request = ElicitRequest::new(ElicitRequestParams::FormElicitationParams {
        meta: None,
        message: approval_elicitation_message(plan, tool),
        requested_schema: approval_form_schema(plan),
    });
    let mut requests = InputRequests::new();
    requests.insert(
        MRTR_RESPONSE_KEY.to_string(),
        InputRequest::Elicitation(request),
    );
    InputRequiredResult::new(Some(requests), Some(sealed_state.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use freelens_core::{ChangeRequest, ClusterIdentity, RiskClass, TargetRef};
    fn sample_plan() -> ActionPlan {
        ActionPlan {
            plan_id: "plan_elicitation".to_string(),
            plan_hash: "hash_abc123".to_string(),
            created_at: "2026-01-01T00:00:00.000Z".to_string(),
            expires_at: "2026-01-01T00:05:00.000Z".to_string(),
            requester: Some("alice".to_string()),
            client: Some("mcp".to_string()),
            context: ClusterIdentity {
                context: "dev".to_string(),
                cluster: "dev-cluster".to_string(),
                server: "https://127.0.0.1:6443".to_string(),
                user: Some("alice".to_string()),
                namespace: "shop".to_string(),
                cluster_uid: Some("uid-1".to_string()),
                server_version: Some("v1.34.1".to_string()),
                principal: Some("alice".to_string()),
            },
            request: ChangeRequest::Cordon {
                node: "node-1".to_string(),
                unschedulable: true,
            },
            targets: vec![TargetRef {
                api_version: "v1".to_string(),
                kind: "Node".to_string(),
                plural: "nodes".to_string(),
                namespace: None,
                name: "node-1".to_string(),
                uid: None,
                resource_version: None,
            }],
            preconditions: Vec::new(),
            diff: "--- current\n+++ planned\n-unschedulable: false\n+unschedulable: true\n"
                .to_string(),
            risk: RiskClass::High,
            summary: "Cordon node-1".to_string(),
            dry_run: None,
            status: freelens_core::PlanStatus::Pending,
            approval_id: None,
            decided_at: None,
            decided_by: None,
            executed_at: None,
            result: None,
            error: None,
        }
    }

    fn test_codec() -> RequestStateCodec {
        RequestStateCodec::try_new(b"test-signing-key-for-elicitation!!".to_vec())
            .expect("valid key")
    }

    fn sample_state() -> MrtrState {
        MrtrState::new(
            "change_apply",
            "plan_elicitation",
            "hash_abc123",
            request_digest("change_apply", "plan_elicitation", "hash_abc123", None, 0),
        )
    }

    #[test]
    fn decision_validation_requires_exact_approve_and_plan_id() {
        assert_eq!(
            validate_decision_fields("approve", "plan_1", "plan_1"),
            Ok(HumanDecision::Approve)
        );
        assert_eq!(
            validate_decision_fields("deny", "plan_1", "plan_1"),
            Ok(HumanDecision::Deny)
        );
        assert_eq!(
            validate_decision_fields("approve", "plan_2", "plan_1"),
            Err(InputError::ConfirmPlanIdMismatch)
        );
        assert_eq!(
            validate_decision_fields("approve", " plan_1", "plan_1"),
            Err(InputError::ConfirmPlanIdMismatch)
        );
        assert!(matches!(
            validate_decision_fields("APPROVE", "plan_1", "plan_1"),
            Err(InputError::InvalidDecision(_))
        ));
        assert!(matches!(
            validate_decision_fields("yes", "plan_1", "plan_1"),
            Err(InputError::InvalidDecision(_))
        ));

        let content = json!({"decision": "approve", "confirm_plan_id": "plan_1"});
        assert_eq!(
            validate_form_content(&content, "plan_1"),
            Ok(HumanDecision::Approve)
        );
        assert_eq!(
            validate_form_content(&json!({"decision": "approve"}), "plan_1"),
            Err(InputError::MissingField("confirm_plan_id"))
        );
        assert_eq!(
            validate_form_content(&json!({"confirm_plan_id": "plan_1"}), "plan_1"),
            Err(InputError::MissingField("decision"))
        );
        assert!(matches!(
            validate_form_content(
                &json!({"decision": 1, "confirm_plan_id": "plan_1"}),
                "plan_1"
            ),
            Err(InputError::MissingField("decision"))
        ));
        assert!(matches!(
            validate_form_content(&json!("approve"), "plan_1"),
            Err(InputError::InvalidResponse(_))
        ));
    }

    #[test]
    fn mrtr_response_interpretation_handles_accept_deny_decline_and_bad_shapes() {
        let mut responses = InputResponses::new();
        responses.insert(
            MRTR_RESPONSE_KEY.to_string(),
            json!({"action": "accept", "content": {"decision": "approve", "confirm_plan_id": "plan_1"}}),
        );
        assert_eq!(
            interpret_mrtr_responses(&responses, "plan_1"),
            Ok(HumanOutcome::Approve)
        );

        // A single response under a different key is tolerated.
        let mut single = InputResponses::new();
        single.insert(
            "any".to_string(),
            json!({"action": "accept", "content": {"decision": "deny", "confirm_plan_id": "plan_1"}}),
        );
        assert_eq!(
            interpret_mrtr_responses(&single, "plan_1"),
            Ok(HumanOutcome::Deny)
        );

        for action in ["decline", "cancel"] {
            let mut declined = InputResponses::new();
            declined.insert(MRTR_RESPONSE_KEY.to_string(), json!({"action": action}));
            assert_eq!(
                interpret_mrtr_responses(&declined, "plan_1"),
                Ok(HumanOutcome::Pending)
            );
        }

        let empty = InputResponses::new();
        assert_eq!(
            interpret_mrtr_responses(&empty, "plan_1"),
            Err(InputError::MissingResponse)
        );
        let mut missing_content = InputResponses::new();
        missing_content.insert(MRTR_RESPONSE_KEY.to_string(), json!({"action": "accept"}));
        assert_eq!(
            interpret_mrtr_responses(&missing_content, "plan_1"),
            Err(InputError::MissingContent)
        );
        let mut wrong_plan = InputResponses::new();
        wrong_plan.insert(
            MRTR_RESPONSE_KEY.to_string(),
            json!({"action": "accept", "content": {"decision": "approve", "confirm_plan_id": "plan_other"}}),
        );
        assert_eq!(
            interpret_mrtr_responses(&wrong_plan, "plan_1"),
            Err(InputError::ConfirmPlanIdMismatch)
        );
        let mut unknown_action = InputResponses::new();
        unknown_action.insert(MRTR_RESPONSE_KEY.to_string(), json!({"action": "approve"}));
        assert!(matches!(
            interpret_mrtr_responses(&unknown_action, "plan_1"),
            Err(InputError::InvalidResponse(_))
        ));

        let legacy = ElicitResult::new(ElicitationAction::Accept).with_content(json!({
            "decision": "approve",
            "confirm_plan_id": "plan_1"
        }));
        assert_eq!(
            interpret_elicit_result(&legacy, "plan_1"),
            Ok(HumanOutcome::Approve)
        );
        let declined = ElicitResult::new(ElicitationAction::Decline);
        assert_eq!(
            interpret_elicit_result(&declined, "plan_1"),
            Ok(HumanOutcome::Pending)
        );
        let cancelled = ElicitResult::new(ElicitationAction::Cancel);
        assert_eq!(
            interpret_elicit_result(&cancelled, "plan_1"),
            Ok(HumanOutcome::Pending)
        );
    }

    #[test]
    fn request_digest_is_stable_and_binds_tool_plan_approval_and_wait() {
        let base = request_digest("change_apply", "plan_1", "hash_1", None, 0);
        assert_eq!(base.len(), 64);
        assert!(base.chars().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(
            base,
            request_digest("change_apply", "plan_1", "hash_1", None, 0)
        );
        assert_ne!(
            base,
            request_digest("helm_apply", "plan_1", "hash_1", None, 0)
        );
        assert_ne!(
            base,
            request_digest("change_apply", "plan_2", "hash_1", None, 0)
        );
        assert_ne!(
            base,
            request_digest("change_apply", "plan_1", "hash_2", None, 0)
        );
        assert_ne!(
            base,
            request_digest("change_apply", "plan_1", "hash_1", Some("appr_1"), 0)
        );
        assert_ne!(
            base,
            request_digest("change_apply", "plan_1", "hash_1", None, 30)
        );
    }

    #[test]
    fn mrtr_state_is_hmac_bound_to_request_and_rejects_tampering_or_expiry() {
        let codec = test_codec();
        let state = sample_state();
        let sealed = seal_approval_state(&codec, &state, MRTR_STATE_TTL).expect("seal");
        assert!(!sealed.is_empty());
        assert_eq!(
            open_approval_state(&codec, &sealed, &state).expect("open"),
            state
        );

        // Tampered state string fails integrity verification.
        let mut tampered = sealed.clone();
        let last = tampered.pop().expect("non-empty state");
        tampered.push(if last == 'A' { 'B' } else { 'A' });
        assert_eq!(
            open_approval_state(&codec, &tampered, &state),
            Err(StateError::Invalid)
        );

        // A different request (tool/plan/hash/digest) cannot open the state.
        let other_plan = MrtrState::new(
            "change_apply",
            "plan_other",
            "hash_abc123",
            request_digest("change_apply", "plan_other", "hash_abc123", None, 0),
        );
        assert_eq!(
            open_approval_state(&codec, &sealed, &other_plan),
            Err(StateError::Invalid)
        );
        let other_tool = MrtrState::new(
            "helm_apply",
            "plan_elicitation",
            "hash_abc123",
            request_digest("helm_apply", "plan_elicitation", "hash_abc123", None, 0),
        );
        assert_eq!(
            open_approval_state(&codec, &sealed, &other_tool),
            Err(StateError::Invalid)
        );

        // A different per-process key cannot open the state.
        let other_codec =
            RequestStateCodec::try_new(b"another-signing-key-for-testing!!!".to_vec())
                .expect("valid key");
        assert_eq!(
            open_approval_state(&other_codec, &sealed, &state),
            Err(StateError::Invalid)
        );

        // Expiry is enforced through the sealed TTL.
        let short = seal_approval_state(&codec, &state, Duration::from_millis(5)).expect("seal");
        std::thread::sleep(Duration::from_millis(25));
        assert_eq!(
            open_approval_state(&codec, &short, &state),
            Err(StateError::Expired)
        );

        // Sealing with no TTL/AD still fails when opened with our associated data.
        let unbound = codec.seal_json(&state).expect("seal unbound");
        assert_eq!(
            open_approval_state(&codec, &unbound, &state),
            Err(StateError::Invalid)
        );
        assert!(process_state_codec().open(&sealed).is_err());
    }

    #[test]
    fn approval_form_message_and_mrtr_request_include_bounded_plan_details() {
        let plan = sample_plan();
        let schema = approval_form_schema(&plan);
        let schema_json = serde_json::to_value(&schema).expect("schema json");
        assert_eq!(schema_json["type"], "object");
        let required: Vec<&str> = schema_json["required"]
            .as_array()
            .expect("required")
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert!(required.contains(&"decision"));
        assert!(required.contains(&"confirm_plan_id"));
        assert_eq!(schema_json["properties"]["decision"]["type"], "string");
        assert_eq!(
            schema_json["properties"]["decision"]["enum"],
            json!(["approve", "deny"])
        );
        assert_eq!(
            schema_json["properties"]["confirm_plan_id"]["type"],
            "string"
        );
        let decision_desc = schema_json["properties"]["decision"]["description"]
            .as_str()
            .expect("decision description");
        assert!(decision_desc.contains("plan_elicitation"));
        assert!(decision_desc.contains("high"));
        let confirm_desc = schema_json["properties"]["confirm_plan_id"]["description"]
            .as_str()
            .expect("confirm description");
        for needle in [
            "plan_elicitation",
            "high",
            "Node",
            "node-1",
            "unschedulable",
        ] {
            assert!(
                confirm_desc.contains(needle),
                "form description missing {needle}"
            );
        }
        assert!(confirm_desc.len() < 4000);

        let message = approval_elicitation_message(&plan, "change_apply");
        for needle in [
            "plan_elicitation",
            "change_apply",
            "Cordon node-1",
            "high",
            "node-1",
            "unschedulable",
            "approve",
            "deny",
            "confirm_plan_id",
        ] {
            assert!(message.contains(needle), "message missing {needle}");
        }
        assert!(message.len() < 6000);

        let input_required = mrtr_input_required(&plan, "change_apply", "sealed-state");
        assert_eq!(
            input_required.result_type,
            rmcp::model::ResultType::INPUT_REQUIRED
        );
        assert_eq!(
            input_required.request_state.as_deref(),
            Some("sealed-state")
        );
        let requests = input_required
            .input_requests
            .as_ref()
            .expect("input requests");
        assert!(requests.contains_key(MRTR_RESPONSE_KEY));
        let wire = serde_json::to_value(&input_required).expect("input required json");
        assert_eq!(wire["resultType"], "input_required");
        assert_eq!(wire["requestState"], "sealed-state");
        assert_eq!(
            wire["inputRequests"][MRTR_RESPONSE_KEY]["method"],
            "elicitation/create"
        );

        // Secrets in the diff are redacted.
        let mut secret_plan = plan;
        secret_plan.diff = concat!(
            "--- current\n+++ planned\n+apiVersion: v1\n+kind: Secret\n+data:\n",
            "+  password: c2VjcmV0\n+  note: plain\n+type: Opaque\n+other: keep\n"
        )
        .to_string();
        let secret_message = approval_elicitation_message(&secret_plan, "change_apply");
        assert!(!secret_message.contains("c2VjcmV0"));
        assert!(secret_message.contains("[REDACTED]"));
        assert!(secret_message.contains("keep"));
    }
}
