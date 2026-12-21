//! Shared MCP result envelope and actionable error mapping.

use freelens_core::{ClusterIdentity, CoreError, redact_text};
use rmcp::model::{CallToolResult, ContentBlock};
use serde_json::{Map, Value, json};

/// Failure of one tool call, rendered as an MCP tool-level error (`isError: true`).
#[derive(Debug, Clone)]
pub(crate) struct ToolFailure {
    pub code: String,
    pub message: String,
    pub hint: String,
    pub retryable: bool,
    pub context: Option<Box<ClusterIdentity>>,
}

impl ToolFailure {
    pub(crate) fn new(
        code: impl Into<String>,
        message: impl Into<String>,
        hint: impl Into<String>,
        retryable: bool,
    ) -> Self {
        let hint = hint.into();
        let hint = if hint.trim().is_empty() {
            "Check the tool arguments and cluster state, then retry.".to_string()
        } else {
            hint
        };
        Self {
            code: code.into(),
            message: message.into(),
            hint,
            retryable,
            context: None,
        }
    }

    pub(crate) fn invalid(message: impl Into<String>, hint: impl Into<String>) -> Self {
        Self::new("InvalidArgument", message, hint, false)
    }

    pub(crate) fn with_context(mut self, context: Option<&ClusterIdentity>) -> Self {
        if self.context.is_none() {
            self.context = context.cloned().map(Box::new);
        }
        self
    }

    /// Map a core error to a tool error with an actionable hint.
    pub(crate) fn from_core(err: &CoreError, context: Option<&ClusterIdentity>) -> Self {
        let message = redact_text(&err.to_string());
        let (code, hint) = match err {
            CoreError::NotFound(_) => (
                "NotFound",
                "Verify the resource kind, name, namespace and context. Use resources_search or resource_kinds_list to check what exists; namespaced kinds default to the context namespace.",
            ),
            CoreError::InvalidArgument(_) => (
                "InvalidArgument",
                "Check the tool arguments against the input schema (kind, name, namespace, selectors, limits and regex) and retry with corrected values.",
            ),
            CoreError::Kubeconfig(_) => (
                "Kubeconfig",
                "Check KUBECONFIG or ~/.kube/config and ensure the selected context exists with valid credentials.",
            ),
            CoreError::Unsupported(msg) if is_metrics_message(msg) => (
                "Unsupported",
                "metrics-server is not available in this cluster. Install or repair metrics-server so metrics.k8s.io/v1beta1 is served, or use cluster_summary/resources_search instead.",
            ),
            CoreError::Unsupported(msg) if msg.to_ascii_lowercase().contains("helm binary") => (
                "Unsupported",
                "The helm binary is not available. Install helm or set HELM_BIN to its path, then retry.",
            ),
            CoreError::Unsupported(_) => (
                "Unsupported",
                "The cluster API or resource does not support this operation. Check the resource verbs with resource_kinds_list/resource_explain and try an alternative tool.",
            ),
            CoreError::Timeout(_) => (
                "Timeout",
                "The request timed out. Retry or narrow the request, or check API server connectivity and latency. For approved change plans, re-plan and request approval again; inspect cluster state with read tools before retrying non-idempotent actions.",
            ),
            CoreError::Conflict(_) => (
                "Conflict",
                "The resource changed concurrently. Re-read it and retry; for an approved change plan, re-plan and request approval again.",
            ),
            CoreError::Approval(_) => (
                "ApprovalRequired",
                "This action requires out-of-band human approval. Ask the user to approve the plan in the Freelens desktop app or with `freelens approvals approve <plan_id>` in a TTY, then retry with the exact approval_id; never self-approve or fabricate an approval_id.",
            ),
            CoreError::Io(_) => (
                "IoError",
                "Check access to the kubeconfig, network connectivity and TLS settings, then retry.",
            ),
            CoreError::Json(_) | CoreError::Yaml(_) => (
                "DecodeError",
                "The cluster returned data that could not be decoded. Retry with a narrower query or inspect the resource another way.",
            ),
            CoreError::Kube(kube::Error::Api(status)) => {
                if status.code == 401 || status.code == 403 || status.is_forbidden() {
                    let code = if status.code == 401 {
                        "Unauthorized"
                    } else {
                        "Forbidden"
                    };
                    (
                        code,
                        "Kubernetes authentication or RBAC denied this request for the current identity. Check kubeconfig credentials and permissions (for example kubectl auth can-i <verb> <resource>), or use another context.",
                    )
                } else if status.is_not_found() || status.code == 404 {
                    (
                        "NotFound",
                        "The Kubernetes API returned 404. Verify the resource kind, name, namespace and that the CRD/API group is installed. Use resource_kinds_list to discover resources.",
                    )
                } else if status.is_conflict() || status.code == 409 {
                    (
                        "Conflict",
                        "The Kubernetes API reported a conflict. Re-read the resource and retry.",
                    )
                } else if status.is_invalid() || status.code == 400 || status.code == 422 {
                    (
                        "InvalidArgument",
                        "The Kubernetes API rejected the request parameters. Check selectors, field selectors, limits and names, then retry.",
                    )
                } else {
                    (
                        "KubernetesApiError",
                        "The Kubernetes API request failed. Check context connectivity and retry; if it persists, inspect the cluster API server.",
                    )
                }
            }
            CoreError::Auth(_) => (
                "AuthenticationRequired",
                "Authentication failed for this context. Complete the SSO or exec-credential login (for example the browser prompt or `gcloud auth login` / `aws sso login` / `kubelogin`), then retry.",
            ),
            CoreError::Kube(_) => (
                "KubernetesClientError",
                "Could not reach the Kubernetes API server. Check the context server URL, network, proxy and TLS settings, then retry.",
            ),
            CoreError::Other(_) => (
                "Error",
                "Inspect the error message and context pin, adjust the request, and retry.",
            ),
        };
        let retryable = match err {
            CoreError::Kube(kube::Error::Api(status)) => {
                matches!(status.code, 408 | 429 | 500 | 502 | 503 | 504)
            }
            CoreError::Kube(_) | CoreError::Timeout(_) | CoreError::Io(_) => true,
            _ => false,
        };
        Self {
            code: code.to_string(),
            message,
            hint: hint.to_string(),
            retryable,
            context: context.cloned().map(Box::new),
        }
    }

    /// Render this failure as a tool-level MCP error result.
    pub(crate) fn into_result(self) -> CallToolResult {
        let text = format!(
            "Error ({}): {}\nHint: {}",
            self.code, self.message, self.hint
        );
        let summary = format!("Error ({}): {}", self.code, self.message);
        let mut structured = Map::new();
        structured.insert("ok".to_string(), Value::Bool(false));
        structured.insert("summary".to_string(), Value::String(summary));
        structured.insert(
            "error".to_string(),
            json!({
                "code": self.code,
                "message": self.message,
                "hint": self.hint,
                "retryable": self.retryable,
            }),
        );
        if let Some(context) = self.context.as_deref() {
            structured.insert("context".to_string(), context_pin(context));
        }
        let mut result = CallToolResult::error(vec![ContentBlock::text(text)]);
        result.structured_content = Some(Value::Object(structured));
        result
    }
}

fn is_metrics_message(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("metrics-server") || lower.contains("metrics.k8s.io")
}

/// Stable context pin included in every result produced by a connected session.
pub(crate) fn context_pin(identity: &ClusterIdentity) -> Value {
    json!({
        "context": &identity.context,
        "cluster": &identity.cluster,
        "server": &identity.server,
        "namespace": &identity.namespace,
        "user": &identity.user,
        "cluster_uid": &identity.cluster_uid,
        "server_version": &identity.server_version,
        "principal": &identity.principal,
    })
}

fn build_envelope(
    ok: bool,
    summary: &str,
    context: Option<&ClusterIdentity>,
    fields: Value,
) -> Value {
    let mut map = match fields {
        Value::Object(map) => map,
        Value::Null => Map::new(),
        other => {
            let mut map = Map::new();
            map.insert("data".to_string(), other);
            map
        }
    };
    map.insert("ok".to_string(), Value::Bool(ok));
    map.insert("summary".to_string(), Value::String(summary.to_string()));
    if let Some(identity) = context {
        map.insert("context".to_string(), context_pin(identity));
    } else {
        map.remove("context");
    }
    Value::Object(map)
}

/// Successful tool result with concise summary text and structured JSON.
pub(crate) fn success_result(
    summary: &str,
    context: Option<&ClusterIdentity>,
    fields: Value,
) -> CallToolResult {
    success_result_with_text(summary, summary, context, fields)
}

/// Successful tool result with custom content text (logs, diagnosis) and structured JSON.
pub(crate) fn success_result_with_text(
    content_text: impl Into<String>,
    summary: &str,
    context: Option<&ClusterIdentity>,
    fields: Value,
) -> CallToolResult {
    let structured = build_envelope(true, summary, context, fields);
    let mut result = CallToolResult::success(vec![ContentBlock::text(content_text.into())]);
    result.structured_content = Some(structured);
    result
}

/// Keep an optional string only when it is present and non-empty.
pub(crate) fn non_empty_opt(value: Option<String>) -> Option<String> {
    value.filter(|v| !v.is_empty())
}

/// Trim an optional string and treat whitespace-only values as absent.
pub(crate) fn trimmed_opt(value: Option<String>) -> Option<String> {
    value
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

/// Validate a required string argument.
pub(crate) fn required_trimmed(value: &str, field: &str) -> Result<String, ToolFailure> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(ToolFailure::invalid(
            format!("`{field}` is required and must not be empty"),
            format!("Provide a non-empty `{field}` value and retry."),
        ));
    }
    Ok(trimmed.to_string())
}

/// Validate an optional bounded limit against a default and maximum.
pub(crate) fn parse_limit(
    limit: Option<u32>,
    default: u32,
    max: u32,
    name: &str,
) -> Result<u32, ToolFailure> {
    let value = limit.unwrap_or(default);
    if value == 0 {
        return Err(ToolFailure::invalid(
            format!("`{name}` must be at least 1"),
            format!("Pass `{name}` between 1 and {max}; omit it to use the default {default}."),
        ));
    }
    if value > max {
        return Err(ToolFailure::invalid(
            format!("`{name}` value {value} exceeds the maximum of {max}"),
            format!("Use `{name}` between 1 and {max}, or narrow the request with filters."),
        ));
    }
    Ok(value)
}

/// Parse the `detail` argument; returns `true` for detailed output.
pub(crate) fn parse_detail(detail: Option<String>) -> Result<bool, ToolFailure> {
    let value = detail.unwrap_or_else(|| "concise".to_string());
    match value.trim().to_ascii_lowercase().as_str() {
        "concise" => Ok(false),
        "detailed" => Ok(true),
        other => Err(ToolFailure::invalid(
            format!("invalid detail {other:?}; expected \"concise\" or \"detailed\""),
            "Set `detail` to \"concise\" (default) or \"detailed\".",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kube::core::Status;
    use rmcp::model::CallToolResult;

    fn identity() -> ClusterIdentity {
        ClusterIdentity {
            context: "ctx-a".to_string(),
            cluster: "cluster-a".to_string(),
            server: "https://api.example.test:6443".to_string(),
            user: Some("alice".to_string()),
            namespace: "team-a".to_string(),
            cluster_uid: Some("uid-1".to_string()),
            server_version: Some("v1.34.1".to_string()),
            principal: Some("alice".to_string()),
        }
    }

    fn text(result: &CallToolResult) -> String {
        result
            .content
            .first()
            .and_then(|block| block.as_text())
            .map(|text| text.text.clone())
            .unwrap_or_default()
    }

    #[test]
    fn success_envelope_has_summary_context_and_fields() {
        let id = identity();
        let result = success_result("Found things.", Some(&id), json!({"items": [1, 2]}));
        assert_eq!(result.is_error, Some(false));
        assert_eq!(text(&result), "Found things.");
        let structured = result.structured_content.unwrap_or(Value::Null);
        assert_eq!(structured["ok"], Value::Bool(true));
        assert_eq!(structured["summary"], "Found things.");
        assert_eq!(structured["items"], json!([1, 2]));
        assert_eq!(structured["context"]["context"], "ctx-a");
        assert_eq!(structured["context"]["cluster"], "cluster-a");
        assert_eq!(
            structured["context"]["server"],
            "https://api.example.test:6443"
        );
        assert_eq!(structured["context"]["namespace"], "team-a");
        assert_eq!(structured["context"]["cluster_uid"], "uid-1");
        assert_eq!(structured["context"]["server_version"], "v1.34.1");
    }

    #[test]
    fn success_without_session_has_no_context_pin() {
        let result = success_result("No session.", None, json!({"contexts": []}));
        let structured = result.structured_content.unwrap_or(Value::Null);
        assert!(structured.get("context").is_none());
        assert_eq!(structured["contexts"], json!([]));
    }

    #[test]
    fn custom_content_text_keeps_summary_in_structured_content() {
        let result = success_result_with_text("summary\npayload", "summary", None, json!({}));
        assert_eq!(text(&result), "summary\npayload");
        let structured = result.structured_content.unwrap_or(Value::Null);
        assert_eq!(structured["summary"], "summary");
        assert_eq!(structured["ok"], Value::Bool(true));
    }

    #[test]
    fn error_envelope_is_error_with_hint_and_context() {
        let id = identity();
        let failure = ToolFailure::from_core(
            &CoreError::NotFound("Pod \"missing\"".to_string()),
            Some(&id),
        );
        let result = failure.into_result();
        assert_eq!(result.is_error, Some(true));
        let body = text(&result);
        assert!(body.contains("Error (NotFound)"));
        assert!(body.contains("Hint: "));
        let structured = result.structured_content.unwrap_or(Value::Null);
        assert_eq!(structured["ok"], Value::Bool(false));
        assert_eq!(structured["error"]["code"], "NotFound");
        assert_eq!(structured["error"]["retryable"], Value::Bool(false));
        assert!(
            structured["error"]["hint"]
                .as_str()
                .is_some_and(|hint| !hint.is_empty())
        );
        assert_eq!(structured["context"]["context"], "ctx-a");
    }

    #[test]
    fn core_error_mapping_covers_rbac_timeout_and_metrics() {
        let id = identity();
        let forbidden = CoreError::Kube(kube::Error::Api(Box::new(
            Status::failure("forbidden", "Forbidden").with_code(403),
        )));
        let mapped = ToolFailure::from_core(&forbidden, Some(&id));
        assert_eq!(mapped.code, "Forbidden");
        assert!(!mapped.retryable);
        assert!(mapped.hint.contains("RBAC"));

        let timeout = ToolFailure::from_core(&CoreError::Timeout("slow".to_string()), None);
        assert_eq!(timeout.code, "Timeout");
        assert!(timeout.retryable);
        assert!(timeout.hint.contains("timed out"));

        let metrics = ToolFailure::from_core(
            &CoreError::Unsupported(
                "metrics-server API (metrics.k8s.io/v1beta1) is not available in this cluster"
                    .to_string(),
            ),
            Some(&id),
        );
        assert_eq!(metrics.code, "Unsupported");
        assert!(metrics.hint.contains("metrics-server"));

        let invalid =
            ToolFailure::from_core(&CoreError::InvalidArgument("bad limit".to_string()), None);
        assert_eq!(invalid.code, "InvalidArgument");
        assert!(invalid.hint.contains("input schema"));

        let detached = ToolFailure::from_core(&CoreError::Other("x".to_string()), None);
        assert_eq!(detached.context, None);
    }

    #[test]
    fn error_messages_are_redacted() {
        let failure = ToolFailure::from_core(
            &CoreError::Other("Authorization: Bearer abcdefghijklmnop".to_string()),
            None,
        );
        assert!(!failure.message.contains("abcdefghijklmnop"));
        assert!(failure.message.contains("[REDACTED]"));
    }

    #[test]
    fn validation_helpers_bound_and_trim_arguments() {
        assert_eq!(parse_limit(None, 50, 500, "limit").ok(), Some(50));
        assert_eq!(parse_limit(Some(1), 50, 500, "limit").ok(), Some(1));
        assert!(parse_limit(Some(0), 50, 500, "limit").is_err());
        let too_big = parse_limit(Some(501), 50, 500, "limit");
        assert!(too_big.is_err());
        if let Err(err) = too_big {
            assert_eq!(err.code, "InvalidArgument");
            assert!(err.hint.contains("500"));
        }

        assert_eq!(parse_detail(None).ok(), Some(false));
        assert_eq!(parse_detail(Some("Detailed".to_string())).ok(), Some(true));
        assert!(parse_detail(Some("full".to_string())).is_err());

        assert_eq!(
            required_trimmed("  pods ", "kind").ok(),
            Some("pods".to_string())
        );
        assert!(required_trimmed("   ", "kind").is_err());
        assert_eq!(trimmed_opt(Some("  ".to_string())), None);
        assert_eq!(
            trimmed_opt(Some(" default ".to_string())),
            Some("default".to_string())
        );
        assert_eq!(non_empty_opt(Some(String::new())), None);
        assert_eq!(
            non_empty_opt(Some(" a=b ".to_string())),
            Some(" a=b ".to_string())
        );
    }
}
