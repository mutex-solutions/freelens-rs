//! Pure helpers for approval-gated change tools: argument conversion, plan
//! envelopes, local approval classification and result redaction.

use freelens_core::{
    ActionExecution, ActionPlan, ChangeRequest, ClusterIdentity, CoreError, HelmOperation,
    PatchType, PlanStatus, StatePaths, load_plan, plan_is_expired, redact_text, truncate_log_text,
};
use rmcp::model::CallToolResult;
use serde_json::{Map, Value, json};

use crate::envelope::{ToolFailure, success_result};
use crate::params::{ChangePlanParams, HelmPlanParams, PodExecParams};
use crate::shape::{is_secret_like_key, sanitize_json_value};

pub(crate) const PLAN_TTL_SECS: u64 = 300;
pub(crate) const MAX_DIFF_BYTES: usize = 16 * 1024;
pub(crate) const DEFAULT_EXEC_TIMEOUT_SECS: u64 = 45;
pub(crate) const MAX_EXEC_TIMEOUT_SECS: u64 = 300;
pub(crate) const DEFAULT_WAIT_SECONDS: u64 = 0;
pub(crate) const MAX_WAIT_SECONDS: u64 = 120;
pub(crate) const ALLOWED_ACTIONS: &str = "apply, delete, scale, restart, patch, cordon, uncordon, taint, drain, debug, exec, helm_install, helm_upgrade, helm_rollback, helm_uninstall";

fn trimmed(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

fn reject_flag_prefix(value: &str, field: &str) -> Result<(), ToolFailure> {
    if value.starts_with('-') {
        return Err(ToolFailure::invalid(
            format!("`{field}` must not start with '-'"),
            format!(
                "Pass a plain value for `{field}`; identifier and name fields must not look like flags."
            ),
        ));
    }
    Ok(())
}

fn missing_field(field: &str, context: &str, usage: &str) -> ToolFailure {
    ToolFailure::invalid(
        format!("`{field}` is required for {context}"),
        format!("Provide a non-empty `{field}` ({usage}) and retry."),
    )
}

fn required_value(
    value: Option<&str>,
    field: &str,
    context: &str,
    usage: &str,
) -> Result<String, ToolFailure> {
    let Some(raw) = value.map(str::trim).filter(|value| !value.is_empty()) else {
        return Err(missing_field(field, context, usage));
    };
    reject_flag_prefix(raw, field)?;
    Ok(raw.to_string())
}

fn optional_ident(value: Option<&str>, field: &str) -> Result<Option<String>, ToolFailure> {
    match value.map(str::trim).filter(|item| !item.is_empty()) {
        Some(raw) => {
            reject_flag_prefix(raw, field)?;
            Ok(Some(raw.to_string()))
        }
        None => Ok(None),
    }
}

fn parse_patch_type(value: Option<&str>) -> Result<PatchType, ToolFailure> {
    let raw = value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("merge");
    match raw.to_ascii_lowercase().as_str() {
        "merge" => Ok(PatchType::Merge),
        "strategic" => Ok(PatchType::Strategic),
        "json" => Ok(PatchType::Json),
        other => Err(ToolFailure::invalid(
            format!("invalid `patch_type` {other:?}"),
            "Set `patch_type` to \"merge\" (default), \"strategic\" or \"json\".",
        )),
    }
}

fn parse_exec_timeout(value: Option<u64>) -> Result<u64, ToolFailure> {
    let timeout = value.unwrap_or(DEFAULT_EXEC_TIMEOUT_SECS);
    if timeout == 0 || timeout > MAX_EXEC_TIMEOUT_SECS {
        return Err(ToolFailure::invalid(
            format!(
                "`timeout_seconds` must be between 1 and {MAX_EXEC_TIMEOUT_SECS} (got {timeout})"
            ),
            format!(
                "Set `timeout_seconds` between 1 and {MAX_EXEC_TIMEOUT_SECS} seconds (default {DEFAULT_EXEC_TIMEOUT_SECS}) or omit it."
            ),
        ));
    }
    Ok(timeout)
}

/// Validate optional `wait_seconds` for change_apply/helm_apply (0..=120, default 0).
pub(crate) fn parse_wait_seconds(value: Option<u64>) -> Result<u64, ToolFailure> {
    let wait = value.unwrap_or(DEFAULT_WAIT_SECONDS);
    if wait > MAX_WAIT_SECONDS {
        return Err(ToolFailure::invalid(
            format!("`wait_seconds` must be between 0 and {MAX_WAIT_SECONDS} (got {wait})"),
            format!(
                "Set `wait_seconds` between 0 and {MAX_WAIT_SECONDS} seconds (default {DEFAULT_WAIT_SECONDS}), or omit it to return approval_required immediately."
            ),
        ));
    }
    Ok(wait)
}

/// Clamp a positive wait duration to the bridge `approvals.wait` range 1..=120.
pub(crate) fn clamp_wait_seconds(wait_seconds: u64) -> u64 {
    wait_seconds.clamp(1, MAX_WAIT_SECONDS)
}

fn validate_argv(argv: &[String], context: &str) -> Result<(), ToolFailure> {
    if argv.is_empty() {
        return Err(ToolFailure::invalid(
            format!("`argv` is required and must not be empty for {context}"),
            "Pass the command and arguments as a non-empty `argv` string array (for example [\"ls\", \"-la\"]). No implicit shell is used.",
        ));
    }
    if argv
        .first()
        .is_some_and(|program| program.trim().is_empty())
    {
        return Err(ToolFailure::invalid(
            format!("`argv[0]` must not be empty for {context}"),
            "Set the first `argv` element to the executable name (for example \"sh\" or \"/bin/ls\"); no implicit shell is used.",
        ));
    }
    Ok(())
}

struct HelmFieldNames {
    release: &'static str,
    chart: &'static str,
    revision: &'static str,
    namespace: &'static str,
    version: &'static str,
    repo: &'static str,
}

struct HelmInputs<'a> {
    operation: HelmOperation,
    context: &'a str,
    names: HelmFieldNames,
    release: Option<&'a str>,
    namespace: Option<&'a str>,
    chart: Option<&'a str>,
    version: Option<&'a str>,
    repo: Option<&'a str>,
    values_yaml: Option<&'a str>,
    values_files: &'a [String],
    set_values: &'a [String],
    revision: Option<i32>,
    wait: bool,
    create_namespace: bool,
    extra_args: &'a [String],
}

fn build_helm_change(inputs: HelmInputs<'_>) -> Result<ChangeRequest, ToolFailure> {
    let names = &inputs.names;
    let release = required_value(
        inputs.release,
        names.release,
        inputs.context,
        "Helm release name",
    )?;
    let namespace = optional_ident(inputs.namespace, names.namespace)?;
    let chart = optional_ident(inputs.chart, names.chart)?;
    let version = optional_ident(inputs.version, names.version)?;
    let repo = optional_ident(inputs.repo, names.repo)?;
    let values_yaml = inputs
        .values_yaml
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    if let Some(values) = values_yaml.as_deref()
        && values.contains("[REDACTED]")
    {
        return Err(ToolFailure::invalid(
            "`helm_values_yaml` contains `[REDACTED]` placeholders",
            "Replace or omit `[REDACTED]` placeholders before creating a Helm plan; redacted output cannot be applied as values.",
        ));
    }
    let revision = match &inputs.operation {
        HelmOperation::Rollback => {
            let revision = inputs.revision.ok_or_else(|| {
                missing_field(
                    names.revision,
                    inputs.context,
                    "target Helm revision number",
                )
            })?;
            if revision < 1 {
                return Err(ToolFailure::invalid(
                    format!("`{}` must be >= 1", names.revision),
                    format!("Pass a positive integer revision in `{}`.", names.revision),
                ));
            }
            Some(revision)
        }
        HelmOperation::Install | HelmOperation::Upgrade => {
            if chart.is_none() {
                return Err(missing_field(
                    names.chart,
                    inputs.context,
                    "Helm chart reference",
                ));
            }
            None
        }
        HelmOperation::Uninstall => None,
    };
    Ok(ChangeRequest::Helm {
        operation: inputs.operation,
        release,
        namespace,
        chart,
        version,
        repo,
        values_yaml,
        values_files: inputs.values_files.to_vec(),
        set_values: inputs.set_values.to_vec(),
        revision,
        wait: inputs.wait,
        create_namespace: inputs.create_namespace,
        extra_args: inputs.extra_args.to_vec(),
    })
}

fn helm_operation_from_action(action: &str) -> Option<HelmOperation> {
    match action {
        "helm_install" => Some(HelmOperation::Install),
        "helm_upgrade" => Some(HelmOperation::Upgrade),
        "helm_rollback" => Some(HelmOperation::Rollback),
        "helm_uninstall" => Some(HelmOperation::Uninstall),
        _ => None,
    }
}

/// Validate change-plan tool arguments and convert them into a core `ChangeRequest`.
pub(crate) fn build_change_request(
    params: &ChangePlanParams,
) -> Result<ChangeRequest, ToolFailure> {
    let action = params.action.trim().to_ascii_lowercase();
    if action.is_empty() {
        return Err(ToolFailure::invalid(
            "`action` is required and must not be empty",
            format!("Set `action` to one of: {ALLOWED_ACTIONS}."),
        ));
    }
    let action_context = format!("action `{action}`");
    let context = action_context.as_str();
    let namespace = optional_ident(params.namespace.as_deref(), "namespace")?;
    match action.as_str() {
        "apply" => {
            let manifest = params.manifest.clone().ok_or_else(|| {
                missing_field("manifest", context, "resource manifest JSON object")
            })?;
            let Value::Object(object) = &manifest else {
                return Err(ToolFailure::invalid(
                    "`manifest` must be a JSON object for action `apply`",
                    "Pass the resource manifest as a JSON object including apiVersion, kind and metadata.name.",
                ));
            };
            let kind_ok = object
                .get("kind")
                .and_then(Value::as_str)
                .is_some_and(|kind| !kind.trim().is_empty());
            if !kind_ok {
                return Err(missing_field(
                    "manifest.kind",
                    context,
                    "manifest kind, for example \"ConfigMap\"",
                ));
            }
            let name_ok = object
                .get("metadata")
                .and_then(|metadata| metadata.get("name"))
                .and_then(Value::as_str)
                .is_some_and(|name| !name.trim().is_empty());
            if !name_ok {
                return Err(missing_field(
                    "manifest.metadata.name",
                    context,
                    "manifest metadata.name",
                ));
            }
            Ok(ChangeRequest::Apply { manifest })
        }
        "delete" => {
            let kind = required_value(params.kind.as_deref(), "kind", context, "resource kind")?;
            let name = required_value(params.name.as_deref(), "name", context, "resource name")?;
            let propagation_policy = trimmed(params.propagation_policy.as_deref());
            if let Some(policy) = propagation_policy.as_deref()
                && !matches!(
                    policy.to_ascii_lowercase().as_str(),
                    "background" | "foreground" | "orphan"
                )
            {
                return Err(ToolFailure::invalid(
                    format!("invalid `propagation_policy` {policy:?} for action `delete`"),
                    "Use \"background\", \"foreground\" or \"orphan\" (or omit `propagation_policy`).",
                ));
            }
            Ok(ChangeRequest::Delete {
                kind,
                name,
                namespace,
                force: params.force.unwrap_or(false),
                grace_period_seconds: params.grace_period_seconds,
                propagation_policy,
            })
        }
        "scale" => {
            let kind = required_value(params.kind.as_deref(), "kind", context, "workload kind")?;
            let name = required_value(params.name.as_deref(), "name", context, "workload name")?;
            let replicas = params
                .replicas
                .ok_or_else(|| missing_field("replicas", context, "desired replica count"))?;
            if replicas < 0 {
                return Err(ToolFailure::invalid(
                    format!("`replicas` must be >= 0 for action `scale` (got {replicas})"),
                    "Pass a non-negative integer in `replicas`.",
                ));
            }
            Ok(ChangeRequest::Scale {
                kind,
                name,
                namespace,
                replicas,
            })
        }
        "restart" => {
            let kind = required_value(params.kind.as_deref(), "kind", context, "workload kind")?;
            let name = required_value(params.name.as_deref(), "name", context, "workload name")?;
            Ok(ChangeRequest::Restart {
                kind,
                name,
                namespace,
            })
        }
        "patch" => {
            let kind = required_value(params.kind.as_deref(), "kind", context, "resource kind")?;
            let name = required_value(params.name.as_deref(), "name", context, "resource name")?;
            let patch_type = parse_patch_type(params.patch_type.as_deref())?;
            let patch = params
                .patch
                .clone()
                .ok_or_else(|| missing_field("patch", context, "JSON patch value"))?;
            match patch_type {
                PatchType::Json => {
                    if !patch.is_array() {
                        return Err(ToolFailure::invalid(
                            "`patch` must be a JSON array of operations for `patch_type: \"json\"`",
                            "Provide an RFC 6902 JSON Patch array (for example [{\"op\":\"replace\",\"path\":\"/spec/replicas\",\"value\":3}]).",
                        ));
                    }
                }
                PatchType::Merge | PatchType::Strategic => {
                    if !patch.is_object() {
                        return Err(ToolFailure::invalid(
                            "`patch` must be a JSON object for `patch_type` merge or strategic",
                            "Provide the patch as a JSON object, or set `patch_type: \"json\"` with an RFC 6902 array.",
                        ));
                    }
                }
            }
            Ok(ChangeRequest::Patch {
                kind,
                name,
                namespace,
                patch,
                patch_type,
            })
        }
        "cordon" | "uncordon" => {
            let node = required_value(params.node.as_deref(), "node", context, "node name")?;
            let unschedulable = params.unschedulable.unwrap_or(action == "cordon");
            Ok(ChangeRequest::Cordon {
                node,
                unschedulable,
            })
        }
        "taint" => {
            let node = required_value(params.node.as_deref(), "node", context, "node name")?;
            let key = required_value(
                params.taint_key.as_deref(),
                "taint_key",
                context,
                "taint key",
            )?;
            let effect = trimmed(params.taint_effect.as_deref()).ok_or_else(|| {
                missing_field(
                    "taint_effect",
                    context,
                    "NoSchedule, PreferNoSchedule or NoExecute",
                )
            })?;
            if !matches!(
                effect.as_str(),
                "NoSchedule" | "PreferNoSchedule" | "NoExecute"
            ) {
                return Err(ToolFailure::invalid(
                    format!("invalid `taint_effect` {effect:?} for action `taint`"),
                    "Set `taint_effect` to exactly \"NoSchedule\", \"PreferNoSchedule\" or \"NoExecute\".",
                ));
            }
            let value = trimmed(params.taint_value.as_deref());
            Ok(ChangeRequest::Taint {
                node,
                key,
                value,
                effect,
            })
        }
        "drain" => {
            let node = required_value(params.node.as_deref(), "node", context, "node name")?;
            if params.timeout_seconds == Some(0) {
                return Err(ToolFailure::invalid(
                    "`timeout_seconds` must be positive for action `drain`",
                    "Pass a positive timeout in seconds or omit `timeout_seconds`.",
                ));
            }
            Ok(ChangeRequest::Drain {
                node,
                ignore_daemonsets: params.ignore_daemonsets.unwrap_or(false),
                delete_emptydir_data: params.delete_emptydir_data.unwrap_or(false),
                force: params.force.unwrap_or(false),
                timeout_seconds: params.timeout_seconds,
            })
        }
        "debug" => {
            let pod = required_value(params.pod.as_deref(), "pod", context, "pod name")?;
            let container_name =
                optional_ident(params.debug_container.as_deref(), "debug_container")?;
            let image = trimmed(params.debug_image.as_deref());
            let target = optional_ident(params.debug_target.as_deref(), "debug_target")?;
            let container = optional_ident(params.container.as_deref(), "container")?;
            let command = params.debug_command.clone().filter(|argv| !argv.is_empty());
            Ok(ChangeRequest::Debug {
                pod,
                namespace,
                container_name,
                image,
                container,
                target,
                command,
            })
        }
        "exec" => {
            let pod = required_value(params.pod.as_deref(), "pod", context, "pod name")?;
            let container = optional_ident(params.container.as_deref(), "container")?;
            validate_argv(&params.argv, context)?;
            let timeout_seconds = parse_exec_timeout(params.timeout_seconds)?;
            Ok(ChangeRequest::Exec {
                pod,
                namespace,
                container,
                argv: params.argv.clone(),
                timeout_seconds: Some(timeout_seconds),
                max_output_bytes: None,
            })
        }
        "helm_install" | "helm_upgrade" | "helm_rollback" | "helm_uninstall" => {
            let operation = helm_operation_from_action(&action).ok_or_else(|| {
                ToolFailure::invalid(
                    format!("unsupported action {action:?}"),
                    format!("Use one of: {ALLOWED_ACTIONS}."),
                )
            })?;
            build_helm_change(HelmInputs {
                operation,
                context,
                names: HelmFieldNames {
                    release: "helm_release",
                    chart: "helm_chart",
                    revision: "helm_revision",
                    namespace: "namespace",
                    version: "helm_version",
                    repo: "helm_repo",
                },
                release: params.helm_release.as_deref(),
                namespace: params.namespace.as_deref(),
                chart: params.helm_chart.as_deref(),
                version: params.helm_version.as_deref(),
                repo: params.helm_repo.as_deref(),
                values_yaml: params.helm_values_yaml.as_deref(),
                values_files: &params.helm_values_files,
                set_values: &params.helm_set,
                revision: params.helm_revision,
                wait: params.wait.unwrap_or(false),
                create_namespace: params.create_namespace.unwrap_or(false),
                extra_args: &params.extra_args,
            })
        }
        _ => Err(ToolFailure::invalid(
            format!("unsupported action {action:?}"),
            format!("Use one of: {ALLOWED_ACTIONS}."),
        )),
    }
}

/// Validate `pod_exec` arguments and build a core exec `ChangeRequest`.
pub(crate) fn build_exec_request(params: &PodExecParams) -> Result<ChangeRequest, ToolFailure> {
    let context = "action `exec`";
    let pod = required_value(Some(params.pod.as_str()), "pod", context, "pod name")?;
    let namespace = optional_ident(params.namespace.as_deref(), "namespace")?;
    let container = optional_ident(params.container.as_deref(), "container")?;
    validate_argv(&params.argv, context)?;
    let timeout_seconds = parse_exec_timeout(params.timeout_seconds)?;
    Ok(ChangeRequest::Exec {
        pod,
        namespace,
        container,
        argv: params.argv.clone(),
        timeout_seconds: Some(timeout_seconds),
        max_output_bytes: None,
    })
}

/// Validate `helm_plan` arguments and build a core Helm `ChangeRequest`.
pub(crate) fn build_helm_request(params: &HelmPlanParams) -> Result<ChangeRequest, ToolFailure> {
    let operation_name = params.operation.trim().to_ascii_lowercase();
    let operation = match operation_name.as_str() {
        "install" => HelmOperation::Install,
        "upgrade" => HelmOperation::Upgrade,
        "rollback" => HelmOperation::Rollback,
        "uninstall" => HelmOperation::Uninstall,
        "" => {
            return Err(ToolFailure::invalid(
                "`operation` is required and must not be empty",
                "Set `operation` to \"install\", \"upgrade\", \"rollback\" or \"uninstall\".",
            ));
        }
        other => {
            return Err(ToolFailure::invalid(
                format!("unsupported Helm operation {other:?}"),
                "Set `operation` to \"install\", \"upgrade\", \"rollback\" or \"uninstall\".",
            ));
        }
    };
    let context = format!("helm operation `{operation_name}`");
    build_helm_change(HelmInputs {
        operation,
        context: context.as_str(),
        names: HelmFieldNames {
            release: "release",
            chart: "chart",
            revision: "revision",
            namespace: "namespace",
            version: "version",
            repo: "repo",
        },
        release: Some(params.release.as_str()),
        namespace: params.namespace.as_deref(),
        chart: params.chart.as_deref(),
        version: params.version.as_deref(),
        repo: params.repo.as_deref(),
        values_yaml: params.values_yaml.as_deref(),
        values_files: &params.values_files,
        set_values: &params.set,
        revision: params.revision,
        wait: params.wait,
        create_namespace: params.create_namespace,
        extra_args: &params.extra_args,
    })
}

#[derive(Debug, Clone)]
pub(crate) struct BoundedDiff {
    pub text: String,
    pub truncated: bool,
    pub omitted_bytes: usize,
}

/// Redact and bound a plan diff to `MAX_DIFF_BYTES` with an explicit marker.
pub(crate) fn bounded_redacted_diff(diff: &str) -> BoundedDiff {
    let redacted = redact_diff_text(diff);
    let (text, truncated, omitted_bytes) = truncate_log_text(&redacted, MAX_DIFF_BYTES);
    BoundedDiff {
        text,
        truncated,
        omitted_bytes,
    }
}

fn split_diff_prefix(line: &str) -> (&str, &str) {
    if let Some(rest) = line.strip_prefix('+') {
        ("+", rest)
    } else if let Some(rest) = line.strip_prefix('-') {
        ("-", rest)
    } else if let Some(rest) = line.strip_prefix(' ') {
        (" ", rest)
    } else {
        ("", line)
    }
}

fn redact_value_after_colon(payload: &str) -> String {
    match payload.split_once(':') {
        Some((key, value)) if !value.trim().is_empty() => format!("{key}: [REDACTED]"),
        _ => payload.to_string(),
    }
}

fn redact_data_block_line(payload: &str) -> String {
    let indent = payload.chars().take_while(|ch| *ch == ' ').count();
    match payload.split_once(':') {
        Some((key, value)) if !value.trim().is_empty() => format!("{key}: [REDACTED]"),
        Some(_) => payload.to_string(),
        None if payload.trim().is_empty() => payload.to_string(),
        None => format!("{}[REDACTED]", " ".repeat(indent)),
    }
}

/// Redact Secret/ConfigMap `data`/`stringData` blocks, secret-like YAML keys
/// and token patterns from a unified plan diff without dropping diff markers.
pub(crate) fn redact_diff_text(diff: &str) -> String {
    let mut output = String::with_capacity(diff.len());
    let mut data_block_indent: Option<usize> = None;
    for line in diff.split_inclusive('\n') {
        let (body, newline) = match line.strip_suffix('\n') {
            Some(body) => (body, "\n"),
            None => (line, ""),
        };
        let (prefix, payload) = split_diff_prefix(body);
        let indent = payload.chars().take_while(|ch| *ch == ' ').count();
        let trimmed = payload.trim_start();
        let mut redacted_payload = payload.to_string();
        if let Some(block_indent) = data_block_indent
            && !trimmed.is_empty()
            && indent <= block_indent
        {
            data_block_indent = None;
        }
        if trimmed.is_empty() || trimmed.starts_with("@@") {
            // unchanged
        } else if data_block_indent.is_some() {
            redacted_payload = redact_data_block_line(payload);
        } else if let Some((key, _value)) = trimmed.split_once(':') {
            let clean_key = key
                .trim()
                .trim_matches(|ch| ch == '"' || ch == '\'')
                .trim_start_matches('-')
                .trim();
            if clean_key == "data" || clean_key == "stringData" {
                data_block_indent = Some(indent);
                if let Some((_, value)) = payload.split_once(':')
                    && !value.trim().is_empty()
                {
                    redacted_payload = redact_value_after_colon(payload);
                }
            } else if is_secret_like_key(clean_key) {
                redacted_payload = redact_value_after_colon(payload);
            }
        }
        output.push_str(prefix);
        output.push_str(&redacted_payload);
        output.push_str(newline);
    }
    redact_text(&output)
}

fn approval_instruction(plan_id: &str) -> String {
    format!(
        "Approve in the Freelens desktop app, run `freelens approvals approve {plan_id}` in a TTY, or retry change_apply/helm_apply with `elicitation: true` to prompt a human in the MCP client (requires explicit human approval in the client; never self-approve)"
    )
}

/// Non-error result for a freshly created pending plan (change_plan/pod_exec/helm_plan).
pub(crate) fn approval_required_plan_result(plan: &ActionPlan) -> CallToolResult {
    let diff = bounded_redacted_diff(&plan.diff);
    let cli = format!("freelens approvals approve {}", plan.plan_id);
    let how_to_approve = approval_instruction(&plan.plan_id);
    let summary = format!(
        "Approval required: plan {} created for {} in context '{}' (risk {}, expires {}). Ask the user to approve it in the Freelens desktop app or run `{cli}` in a TTY, then call change_apply with plan_id and approval_id. No cluster changes have been made.",
        plan.plan_id,
        plan.summary,
        plan.context.context,
        plan.risk.as_str(),
        plan.expires_at,
    );
    let fields = json!({
        "plan_id": &plan.plan_id,
        "plan_hash": &plan.plan_hash,
        "action": plan.request.action_name(),
        "plan_summary": &plan.summary,
        "risk": plan.risk.as_str(),
        "status": "approval_required",
        "plan_status": "pending",
        "expires_at": &plan.expires_at,
        "diff": diff.text,
        "diff_truncated": diff.truncated,
        "diff_omitted_bytes": diff.omitted_bytes,
        "targets": serde_json::to_value(&plan.targets).unwrap_or_else(|_| json!([])),
        "how_to_approve": how_to_approve,
        "note": "Plan created; no cluster state was mutated. A human must approve it out-of-band in the Freelens desktop app or with `freelens approvals approve <plan_id>` in a TTY, or via change_apply/helm_apply with `elicitation: true` prompting a human in the MCP client (explicit human approval required in the client). Never self-approve or fabricate an approval_id.",
        "next": [
            format!("Ask the human user to approve plan {} in the Freelens desktop app or run `freelens approvals approve {}` in a TTY.", plan.plan_id, plan.plan_id),
            format!("Call change_apply with plan_id `{}` and the approval_id printed by the approval command; approval_status can report it once approved.", plan.plan_id),
            format!("When the Freelens desktop bridge daemon is running, call change_apply with plan_id `{}` and wait_seconds (1-120) to wait for approval and continue automatically.", plan.plan_id),
            format!("Alternatively retry change_apply/helm_apply with plan_id `{}` and `elicitation: true` to prompt the human in an MCP client that supports elicitation; the human must explicitly approve in the client.", plan.plan_id),
        ],
    });
    success_result(&summary, Some(&plan.context), fields)
}

/// Non-error result when a pending plan is submitted to change_apply/helm_apply.
pub(crate) fn approval_pending_result(plan: &ActionPlan) -> CallToolResult {
    let cli = format!("freelens approvals approve {}", plan.plan_id);
    let how_to_approve = approval_instruction(&plan.plan_id);
    let summary = format!(
        "Approval required: plan {} is pending human approval ({}; risk {}, expires {}). Ask the user to approve it in the Freelens desktop app or run `{cli}` in a TTY; do not approve it yourself. After approval, retry change_apply with plan_id and the approval_id printed by that command.",
        plan.plan_id,
        plan.summary,
        plan.risk.as_str(),
        plan.expires_at,
    );
    let fields = json!({
        "status": "approval_required",
        "plan_id": &plan.plan_id,
        "plan_hash": &plan.plan_hash,
        "action": plan.request.action_name(),
        "plan_summary": &plan.summary,
        "risk": plan.risk.as_str(),
        "expires_at": &plan.expires_at,
        "targets": serde_json::to_value(&plan.targets).unwrap_or_else(|_| json!([])),
        "how_to_approve": how_to_approve,
        "note": "The plan is not approved yet; no cluster changes were made. The human user approves in the Freelens desktop app or runs `freelens approvals approve <plan_id>` in a TTY, or you can retry change_apply/helm_apply with `elicitation: true` to prompt the human in the MCP client (requires explicit human approval in the client). When the Freelens desktop bridge daemon is running, retry with wait_seconds to wait for approval and continue automatically. Never self-approve or fabricate an approval_id.",
        "next": [
            format!("Ask the human user to approve plan {} in the Freelens desktop app or run `freelens approvals approve {}` in a TTY.", plan.plan_id, plan.plan_id),
            "Retry change_apply with plan_id and the approval_id printed by the approval command, or call approval_status after approval.".to_string(),
            format!("When the Freelens desktop bridge daemon is running, call change_apply with plan_id `{}` and wait_seconds (1-120) to wait for approval and continue automatically.", plan.plan_id),
            format!("Alternatively retry with plan_id `{}` and `elicitation: true` so the MCP client prompts the human to approve or deny; only the human's client response is accepted.", plan.plan_id),
        ],
    });
    success_result(&summary, Some(&plan.context), fields)
}

/// Non-error result when an approved plan needs its approval id in change_apply.
pub(crate) fn approval_id_required_result(plan: &ActionPlan, reason: &str) -> CallToolResult {
    let how_to_approve = approval_instruction(&plan.plan_id);
    let detail = if reason == "mismatch" {
        "the provided approval_id does not match the approved plan"
    } else {
        "approval_id is required for an approved plan"
    };
    let summary = format!(
        "Approval id required: plan {} is approved ({detail}). Retry change_apply with the approval_id printed by `freelens approvals approve {}` or shown in the Freelens desktop app (or read it with approval_status) before {}; never guess or fabricate an approval_id.",
        plan.plan_id, plan.plan_id, plan.expires_at,
    );
    let fields = json!({
        "status": "approval_id_required",
        "plan_id": &plan.plan_id,
        "plan_hash": &plan.plan_hash,
        "action": plan.request.action_name(),
        "plan_summary": &plan.summary,
        "risk": plan.risk.as_str(),
        "expires_at": &plan.expires_at,
        "approval_required": true,
        "reason": reason,
        "how_to_approve": how_to_approve,
        "hint": format!(
            "Use the approval_id printed by `freelens approvals approve {}` or shown in the Freelens desktop app (call approval_status to read it once approved). Do not fabricate or guess approval_id.",
            plan.plan_id
        ),
    });
    success_result(&summary, Some(&plan.context), fields)
}

/// Load a local plan record, mapping missing/invalid/tampered plans to tool errors.
pub(crate) fn load_plan_for_tool(
    paths: &StatePaths,
    plan_id: &str,
) -> Result<ActionPlan, ToolFailure> {
    let plan_id = plan_id.trim();
    if plan_id.is_empty() {
        return Err(ToolFailure::invalid(
            "`plan_id` is required and must not be empty",
            "Pass the plan_id returned by change_plan, pod_exec or helm_plan.",
        ));
    }
    load_plan(paths, plan_id).map_err(|err| {
        let mut failure = ToolFailure::from_core(&err, None);
        match err {
            CoreError::NotFound(_) => {
                failure.code = "NotFound".to_string();
                failure.hint = format!(
                    "Plan {plan_id:?} was not found in local Freelens state. Check the plan_id or create a new plan with change_plan; use approval_status to inspect a known plan."
                );
            }
            CoreError::Conflict(_) => {
                failure.code = "Conflict".to_string();
                failure.hint = "The plan file failed integrity verification (hash mismatch). Do not edit plan files; create a new plan with change_plan and request approval again.".to_string();
            }
            CoreError::InvalidArgument(_) => {
                failure.code = "InvalidArgument".to_string();
                failure.hint = "Provide the plan_id returned by change_plan (letters, digits, '_' or '-' only).".to_string();
            }
            CoreError::Json(_) => {
                failure.code = "DecodeError".to_string();
                failure.hint = "The local plan record is unreadable. Create a new plan with change_plan and request approval again.".to_string();
            }
            _ => {}
        }
        failure
    })
}

/// Pure outcome of checking an `ActionPlan` for execution via change_apply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ApplyDecision {
    ApprovalRequired,
    ApprovalIdRequired {
        reason: &'static str,
    },
    Execute {
        approval_id: String,
    },
    Rejected {
        code: &'static str,
        message: String,
        hint: String,
        retryable: bool,
    },
}

fn rejected(
    code: &'static str,
    message: String,
    hint: impl Into<String>,
    retryable: bool,
) -> ApplyDecision {
    ApplyDecision::Rejected {
        code,
        message,
        hint: hint.into(),
        retryable,
    }
}

fn expired_decision(plan: &ActionPlan) -> ApplyDecision {
    rejected(
        "PlanExpired",
        format!("plan {} expired at {}", plan.plan_id, plan.expires_at),
        "The plan expired; create a new plan with change_plan and request human approval again. Expired plans cannot be approved or applied.",
        false,
    )
}

/// Classify a loaded plan without touching the network: pending, approved
/// (requires matching approval_id) or a terminal/error state.
pub(crate) fn classify_apply_plan(plan: &ActionPlan, approval_id: Option<&str>) -> ApplyDecision {
    match plan.status {
        PlanStatus::Pending => {
            if plan_is_expired(plan) {
                expired_decision(plan)
            } else {
                ApplyDecision::ApprovalRequired
            }
        }
        PlanStatus::Approved => {
            if plan_is_expired(plan) {
                return expired_decision(plan);
            }
            match approval_id.map(str::trim).filter(|value| !value.is_empty()) {
                None => ApplyDecision::ApprovalIdRequired { reason: "missing" },
                Some(given) => {
                    if plan.approval_id.as_deref() == Some(given) {
                        ApplyDecision::Execute {
                            approval_id: given.to_string(),
                        }
                    } else {
                        ApplyDecision::ApprovalIdRequired { reason: "mismatch" }
                    }
                }
            }
        }
        PlanStatus::Denied => rejected(
            "ApprovalDenied",
            format!("plan {} was denied by the approver", plan.plan_id),
            "The human denied this plan; do not retry it. Create a new plan with change_plan only if the change is still needed.",
            false,
        ),
        PlanStatus::Executed => rejected(
            "PlanAlreadyExecuted",
            format!("plan {} was already executed", plan.plan_id),
            "Approvals are one-shot: do not repeat non-idempotent actions. Verify cluster state with read tools and create a new plan if another change is needed.",
            false,
        ),
        PlanStatus::Failed => {
            let detail = plan
                .error
                .as_deref()
                .map(|error| format!(": {}", redact_text(error)))
                .unwrap_or_default();
            rejected(
                "ActionFailed",
                format!("plan {} failed{detail}", plan.plan_id),
                "The execution failed. Inspect the error and current cluster state with read tools before creating a new plan; do not blindly retry an unknown outcome.",
                false,
            )
        }
        PlanStatus::Expired => expired_decision(plan),
        PlanStatus::Conflict => {
            let detail = plan
                .error
                .as_deref()
                .map(|error| format!(": {}", redact_text(error)))
                .unwrap_or_default();
            rejected(
                "Conflict",
                format!(
                    "plan {} hit a conflict/precondition change{detail}",
                    plan.plan_id
                ),
                "The cluster changed after planning or execution hit a conflict: re-plan and request approval again. Inspect current state with read tools first.",
                false,
            )
        }
    }
}

fn plan_status_str(status: &PlanStatus) -> &'static str {
    match status {
        PlanStatus::Pending => "pending",
        PlanStatus::Approved => "approved",
        PlanStatus::Denied => "denied",
        PlanStatus::Executed => "executed",
        PlanStatus::Failed => "failed",
        PlanStatus::Expired => "expired",
        PlanStatus::Conflict => "conflict",
    }
}

/// Effective local approval status: pending/approved plans past `expires_at`
/// report `expired`; terminal states keep their stored status.
pub(crate) fn effective_plan_status(plan: &ActionPlan) -> (&'static str, bool) {
    let expired_time = plan_is_expired(plan);
    match plan.status {
        PlanStatus::Pending => {
            if expired_time {
                ("expired", true)
            } else {
                ("pending", false)
            }
        }
        PlanStatus::Approved => {
            if expired_time {
                ("expired", true)
            } else {
                ("approved", false)
            }
        }
        PlanStatus::Expired => ("expired", true),
        PlanStatus::Denied => ("denied", false),
        PlanStatus::Executed => ("executed", false),
        PlanStatus::Failed => ("failed", false),
        PlanStatus::Conflict => ("conflict", false),
    }
}

/// Local `approval_status` result: exposes `approval_id` only while approved.
pub(crate) fn approval_status_result(plan: &ActionPlan) -> CallToolResult {
    let (status, expired) = effective_plan_status(plan);
    let stored_status = plan_status_str(&plan.status);
    let approval_id = if status == "approved" {
        plan.approval_id.clone()
    } else {
        None
    };
    let cli = format!("freelens approvals approve {}", plan.plan_id);
    let how_to_approve = approval_instruction(&plan.plan_id);
    let summary = match status {
        "pending" => format!(
            "Plan {} is pending human approval (risk {}, expires {}). Ask the user to approve it in the Freelens desktop app or run `{cli}` in a TTY; approval_id is not available until approved.",
            plan.plan_id,
            plan.risk.as_str(),
            plan.expires_at,
        ),
        "approved" => match approval_id.as_deref() {
            Some(id) => format!(
                "Plan {} is approved (risk {}, expires {}). Call change_apply with plan_id `{}` and approval_id `{id}` before expiry.",
                plan.plan_id,
                plan.risk.as_str(),
                plan.expires_at,
                plan.plan_id,
            ),
            None => format!(
                "Plan {} is approved but no approval_id is recorded (risk {}, expires {}). Re-plan and request approval again.",
                plan.plan_id,
                plan.risk.as_str(),
                plan.expires_at,
            ),
        },
        "denied" => {
            let reason = plan
                .error
                .as_deref()
                .map(|error| format!(": {}", redact_text(error)))
                .unwrap_or_default();
            format!(
                "Plan {} was denied{reason}. Create a new plan if the change is still needed.",
                plan.plan_id
            )
        }
        "executed" => format!(
            "Plan {} was executed at {}. Do not repeat non-idempotent actions; inspect cluster state with read tools if unsure.",
            plan.plan_id,
            plan.executed_at.as_deref().unwrap_or("<unknown>"),
        ),
        "failed" => {
            let reason = plan
                .error
                .as_deref()
                .map(|error| format!(": {}", redact_text(error)))
                .unwrap_or_default();
            format!(
                "Plan {} failed{reason}. Inspect cluster state with read tools before re-planning.",
                plan.plan_id
            )
        }
        "conflict" => format!(
            "Plan {} hit a conflict/precondition change; re-plan and request approval again.",
            plan.plan_id
        ),
        _ => format!(
            "Plan {} expired at {}. Create a new plan with change_plan and request approval again.",
            plan.plan_id, plan.expires_at,
        ),
    };
    let mut fields = Map::new();
    fields.insert("plan_id".to_string(), json!(&plan.plan_id));
    fields.insert("plan_hash".to_string(), json!(&plan.plan_hash));
    fields.insert("action".to_string(), json!(plan.request.action_name()));
    fields.insert("plan_summary".to_string(), json!(&plan.summary));
    fields.insert("risk".to_string(), json!(plan.risk.as_str()));
    fields.insert("status".to_string(), json!(status));
    fields.insert("stored_status".to_string(), json!(stored_status));
    fields.insert("expired".to_string(), json!(expired));
    fields.insert("expires_at".to_string(), json!(&plan.expires_at));
    fields.insert(
        "targets".to_string(),
        serde_json::to_value(&plan.targets).unwrap_or_else(|_| json!([])),
    );
    if status == "pending" && !expired {
        fields.insert("how_to_approve".to_string(), json!(how_to_approve));
    }
    if let Some(approval_id) = approval_id {
        fields.insert("approval_id".to_string(), json!(approval_id));
    }
    success_result(&summary, Some(&plan.context), Value::Object(fields))
}

/// Successful execution result with redacted result/audit and context pin.
pub(crate) fn execution_result(
    plan: &ActionPlan,
    execution: &ActionExecution,
    identity: &ClusterIdentity,
) -> CallToolResult {
    let result = sanitize_json_value(execution.result.clone());
    let audit =
        sanitize_json_value(serde_json::to_value(&execution.audit_event).unwrap_or(Value::Null));
    let summary = format!(
        "Executed plan {} ({}) in context '{}': {} (outcome: {}). Approval {}; audit event '{}' recorded at {}.",
        plan.plan_id,
        plan.request.action_name(),
        identity.context,
        plan.summary,
        execution.outcome,
        execution.approval_id,
        execution.audit_event.event,
        execution.audit_event.ts,
    );
    let fields = json!({
        "status": "executed",
        "plan_id": &plan.plan_id,
        "plan_hash": &plan.plan_hash,
        "approval_id": &execution.approval_id,
        "action": plan.request.action_name(),
        "plan_summary": &plan.summary,
        "risk": plan.risk.as_str(),
        "outcome": &execution.outcome,
        "result": result,
        "audit": audit,
        "next": ["Verify the resulting cluster state with read tools and report the outcome, audit event and any errors."],
    });
    success_result(&summary, Some(identity), fields)
}

/// Parse an `ActionPlan` JSON payload returned by the bridge daemon.
pub(crate) fn parse_bridge_plan(value: Value) -> Result<ActionPlan, String> {
    serde_json::from_value::<ActionPlan>(value)
        .map_err(|err| format!("invalid ActionPlan JSON from bridge: {err}"))
}

/// Parse an `ActionExecution` JSON payload returned by the bridge daemon.
pub(crate) fn parse_bridge_execution(value: Value) -> Result<ActionExecution, String> {
    serde_json::from_value::<ActionExecution>(value)
        .map_err(|err| format!("invalid ActionExecution JSON from bridge: {err}"))
}

/// Approval id to use after `approvals.wait`: only an Approved plan supplies one,
/// so a wait that returns Pending never exposes or reuses a stored approval id.
pub(crate) fn wait_returned_approval_id(plan: &ActionPlan) -> Option<String> {
    if plan.status == PlanStatus::Approved {
        plan.approval_id.clone()
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{SecondsFormat, Utc};

    fn params(action: &str) -> ChangePlanParams {
        ChangePlanParams {
            action: action.to_string(),
            ..Default::default()
        }
    }

    fn sample_plan() -> ActionPlan {
        let identity = ClusterIdentity {
            context: "kind-test".to_string(),
            cluster: "kind-test".to_string(),
            server: "https://127.0.0.1:6443".to_string(),
            user: Some("alice".to_string()),
            namespace: "shop".to_string(),
            cluster_uid: Some("uid-1".to_string()),
            server_version: Some("v1.34.1".to_string()),
            principal: Some("alice".to_string()),
        };
        ActionPlan {
            plan_id: "plan_test".to_string(),
            plan_hash: "abc123".to_string(),
            created_at: Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
            expires_at: (Utc::now() + chrono::Duration::seconds(300))
                .to_rfc3339_opts(SecondsFormat::Millis, true),
            requester: None,
            client: Some("mcp".to_string()),
            context: identity,
            request: ChangeRequest::Scale {
                kind: "deployment".to_string(),
                name: "web".to_string(),
                namespace: Some("shop".to_string()),
                replicas: 3,
            },
            targets: vec![freelens_core::TargetRef {
                api_version: "apps/v1".to_string(),
                kind: "Deployment".to_string(),
                plural: "deployments".to_string(),
                namespace: Some("shop".to_string()),
                name: "web".to_string(),
                uid: Some("dep-uid".to_string()),
                resource_version: Some("42".to_string()),
            }],
            preconditions: Vec::new(),
            diff: "--- current\n+++ planned\n-replicas: 2\n+replicas: 3\n".to_string(),
            risk: freelens_core::RiskClass::Medium,
            summary: "scale Deployment shop/web replicas 2 -> 3".to_string(),
            dry_run: None,
            status: PlanStatus::Pending,
            approval_id: None,
            decided_at: None,
            decided_by: None,
            executed_at: None,
            result: None,
            error: None,
        }
    }

    fn structured_value(result: &CallToolResult) -> Value {
        result.structured_content.clone().unwrap_or(Value::Null)
    }

    #[test]
    fn action_validation_rejects_missing_and_bad_fields() {
        let err = build_change_request(&params("")).expect_err("empty action");
        assert_eq!(err.code, "InvalidArgument");
        assert!(err.hint.contains("apply"));

        let err = build_change_request(&params("delete")).expect_err("delete kind");
        assert_eq!(err.code, "InvalidArgument");
        assert!(err.message.contains("kind"));

        let mut p = params("delete");
        p.kind = Some("pod".to_string());
        p.name = Some("web".to_string());
        p.propagation_policy = Some("bogus".to_string());
        let err = build_change_request(&p).expect_err("policy");
        assert!(err.message.contains("propagation_policy"));

        let mut p = params("scale");
        p.kind = Some("deploy".to_string());
        p.name = Some("web".to_string());
        assert!(build_change_request(&p).is_err());
        p.replicas = Some(-1);
        let err = build_change_request(&p).expect_err("negative replicas");
        assert!(err.message.contains("replicas"));

        let mut p = params("patch");
        p.kind = Some("deploy".to_string());
        p.name = Some("web".to_string());
        p.patch = Some(json!({"spec": {"replicas": 2}}));
        p.patch_type = Some("bogus".to_string());
        let err = build_change_request(&p).expect_err("patch type");
        assert!(err.message.contains("patch_type"));

        let err = build_change_request(&params("wat")).expect_err("unknown action");
        assert!(err.hint.contains("helm_uninstall"));
    }

    #[test]
    fn action_conversion_maps_supported_requests() {
        let mut p = params("apply");
        p.manifest = Some(json!({
            "apiVersion": "v1",
            "kind": "ConfigMap",
            "metadata": {"name": "cfg", "namespace": "shop"},
            "data": {"A": "B"}
        }));
        assert!(matches!(
            build_change_request(&p),
            Ok(ChangeRequest::Apply { .. })
        ));

        let mut p = params("scale");
        p.kind = Some("deployment".to_string());
        p.name = Some("web".to_string());
        p.namespace = Some("shop".to_string());
        p.replicas = Some(4);
        match build_change_request(&p).expect("scale") {
            ChangeRequest::Scale {
                kind,
                name,
                namespace,
                replicas,
            } => {
                assert_eq!(kind, "deployment");
                assert_eq!(name, "web");
                assert_eq!(namespace.as_deref(), Some("shop"));
                assert_eq!(replicas, 4);
            }
            other => panic!("unexpected {other:?}"),
        }

        let mut p = params("patch");
        p.kind = Some("deployment".to_string());
        p.name = Some("web".to_string());
        p.patch = Some(json!({"spec": {"replicas": 2}}));
        match build_change_request(&p).expect("patch") {
            ChangeRequest::Patch { patch_type, .. } => assert_eq!(patch_type, PatchType::Merge),
            other => panic!("unexpected {other:?}"),
        }
        p.patch_type = Some("json".to_string());
        p.patch = Some(json!([{"op": "replace", "path": "/spec/replicas", "value": 2}]));
        match build_change_request(&p).expect("json patch") {
            ChangeRequest::Patch { patch_type, .. } => assert_eq!(patch_type, PatchType::Json),
            other => panic!("unexpected {other:?}"),
        }

        let mut p = params("cordon");
        p.node = Some("node-1".to_string());
        match build_change_request(&p).expect("cordon") {
            ChangeRequest::Cordon {
                node,
                unschedulable,
            } => {
                assert_eq!(node, "node-1");
                assert!(unschedulable);
            }
            other => panic!("unexpected {other:?}"),
        }
        let mut p = params("uncordon");
        p.node = Some("node-1".to_string());
        match build_change_request(&p).expect("uncordon") {
            ChangeRequest::Cordon { unschedulable, .. } => assert!(!unschedulable),
            other => panic!("unexpected {other:?}"),
        }

        let mut p = params("taint");
        p.node = Some("node-1".to_string());
        p.taint_key = Some("dedicated".to_string());
        p.taint_value = Some("gpu".to_string());
        p.taint_effect = Some("NoSchedule".to_string());
        match build_change_request(&p).expect("taint") {
            ChangeRequest::Taint {
                node,
                key,
                value,
                effect,
            } => {
                assert_eq!(node, "node-1");
                assert_eq!(key, "dedicated");
                assert_eq!(value.as_deref(), Some("gpu"));
                assert_eq!(effect, "NoSchedule");
            }
            other => panic!("unexpected {other:?}"),
        }
        p.taint_effect = Some("BadEffect".to_string());
        assert!(build_change_request(&p).is_err());

        let mut p = params("drain");
        p.node = Some("node-1".to_string());
        p.ignore_daemonsets = Some(true);
        p.delete_emptydir_data = Some(true);
        p.force = Some(true);
        p.timeout_seconds = Some(120);
        match build_change_request(&p).expect("drain") {
            ChangeRequest::Drain {
                node,
                ignore_daemonsets,
                delete_emptydir_data,
                force,
                timeout_seconds,
            } => {
                assert_eq!(node, "node-1");
                assert!(ignore_daemonsets);
                assert!(delete_emptydir_data);
                assert!(force);
                assert_eq!(timeout_seconds, Some(120));
            }
            other => panic!("unexpected {other:?}"),
        }

        let mut p = params("debug");
        p.pod = Some("web-0".to_string());
        p.namespace = Some("shop".to_string());
        p.debug_image = Some("busybox:1.36".to_string());
        p.debug_target = Some("app".to_string());
        p.debug_container = Some("debugger-1".to_string());
        p.debug_command = Some(vec!["sh".to_string(), "-c".to_string(), "true".to_string()]);
        match build_change_request(&p).expect("debug") {
            ChangeRequest::Debug {
                pod,
                namespace,
                container_name,
                image,
                target,
                command,
                ..
            } => {
                assert_eq!(pod, "web-0");
                assert_eq!(namespace.as_deref(), Some("shop"));
                assert_eq!(container_name.as_deref(), Some("debugger-1"));
                assert_eq!(image.as_deref(), Some("busybox:1.36"));
                assert_eq!(target.as_deref(), Some("app"));
                assert_eq!(command.as_ref().map(Vec::len), Some(3));
            }
            other => panic!("unexpected {other:?}"),
        }

        let mut p = params("exec");
        p.pod = Some("web-0".to_string());
        p.container = Some("app".to_string());
        p.argv = vec!["ls".to_string(), "-la".to_string()];
        match build_change_request(&p).expect("exec") {
            ChangeRequest::Exec {
                pod,
                container,
                argv,
                timeout_seconds,
                ..
            } => {
                assert_eq!(pod, "web-0");
                assert_eq!(container.as_deref(), Some("app"));
                assert_eq!(argv, vec!["ls".to_string(), "-la".to_string()]);
                assert_eq!(timeout_seconds, Some(45));
            }
            other => panic!("unexpected {other:?}"),
        }
        p.argv.clear();
        assert!(build_change_request(&p).is_err());
        p.argv = vec!["ls".to_string()];
        p.timeout_seconds = Some(301);
        assert!(build_change_request(&p).is_err());
    }

    #[test]
    fn apply_manifest_validation_requires_object_kind_and_name() {
        let mut p = params("apply");
        assert!(build_change_request(&p).is_err());
        p.manifest = Some(json!("not-an-object"));
        assert!(build_change_request(&p).is_err());
        p.manifest = Some(json!({"apiVersion": "v1", "kind": "ConfigMap"}));
        assert!(build_change_request(&p).is_err());
        p.manifest = Some(json!({
            "apiVersion": "v1",
            "kind": "ConfigMap",
            "metadata": {"name": "cfg"}
        }));
        assert!(matches!(
            build_change_request(&p),
            Ok(ChangeRequest::Apply { .. })
        ));
    }

    #[test]
    fn helm_change_plan_and_helm_plan_convert_and_validate() {
        let mut p = params("helm_install");
        p.helm_release = Some("web".to_string());
        let err = build_change_request(&p).expect_err("missing chart");
        assert!(err.message.contains("helm_chart"));
        p.helm_chart = Some("oci://example/chart".to_string());
        p.namespace = Some("shop".to_string());
        p.helm_version = Some("1.2.3".to_string());
        p.helm_repo = Some("https://charts.example.test".to_string());
        p.helm_values_yaml = Some("replicaCount: 2\n".to_string());
        p.helm_values_files = vec!["values.yaml".to_string()];
        p.helm_set = vec!["image.tag=1.2.3".to_string()];
        p.wait = Some(true);
        p.create_namespace = Some(true);
        p.extra_args = vec!["--atomic".to_string()];
        match build_change_request(&p).expect("helm install") {
            ChangeRequest::Helm {
                operation,
                release,
                namespace,
                chart,
                version,
                repo,
                values_yaml,
                values_files,
                set_values,
                revision,
                wait,
                create_namespace,
                extra_args,
            } => {
                assert_eq!(operation, HelmOperation::Install);
                assert_eq!(release, "web");
                assert_eq!(namespace.as_deref(), Some("shop"));
                assert_eq!(chart.as_deref(), Some("oci://example/chart"));
                assert_eq!(version.as_deref(), Some("1.2.3"));
                assert_eq!(repo.as_deref(), Some("https://charts.example.test"));
                assert_eq!(values_yaml.as_deref(), Some("replicaCount: 2"));
                assert_eq!(values_files, vec!["values.yaml".to_string()]);
                assert_eq!(set_values, vec!["image.tag=1.2.3".to_string()]);
                assert_eq!(revision, None);
                assert!(wait);
                assert!(create_namespace);
                assert_eq!(extra_args, vec!["--atomic".to_string()]);
            }
            other => panic!("unexpected {other:?}"),
        }

        let mut p = params("helm_rollback");
        p.helm_release = Some("web".to_string());
        let err = build_change_request(&p).expect_err("missing revision");
        assert!(err.message.contains("helm_revision"));
        p.helm_revision = Some(2);
        assert!(matches!(
            build_change_request(&p),
            Ok(ChangeRequest::Helm {
                operation: HelmOperation::Rollback,
                revision: Some(2),
                ..
            })
        ));

        let mut helm_plan = HelmPlanParams {
            operation: "upgrade".to_string(),
            release: "web".to_string(),
            chart: Some("example/chart".to_string()),
            set: vec!["a=b".to_string()],
            wait: true,
            ..Default::default()
        };
        match build_helm_request(&helm_plan).expect("helm_plan upgrade") {
            ChangeRequest::Helm {
                operation,
                release,
                chart,
                set_values,
                wait,
                ..
            } => {
                assert_eq!(operation, HelmOperation::Upgrade);
                assert_eq!(release, "web");
                assert_eq!(chart.as_deref(), Some("example/chart"));
                assert_eq!(set_values, vec!["a=b".to_string()]);
                assert!(wait);
            }
            other => panic!("unexpected {other:?}"),
        }
        helm_plan.operation = "enable".to_string();
        assert!(build_helm_request(&helm_plan).is_err());
        helm_plan.operation = "rollback".to_string();
        let err = build_helm_request(&helm_plan).expect_err("rollback revision");
        assert!(err.message.contains("revision"));
        helm_plan.revision = Some(0);
        assert!(build_helm_request(&helm_plan).is_err());
        helm_plan.revision = Some(3);
        assert!(matches!(
            build_helm_request(&helm_plan),
            Ok(ChangeRequest::Helm {
                operation: HelmOperation::Rollback,
                revision: Some(3),
                ..
            })
        ));

        let mut redacted = params("helm_install");
        redacted.helm_release = Some("web".to_string());
        redacted.helm_chart = Some("chart".to_string());
        redacted.helm_values_yaml = Some("password: [REDACTED]\n".to_string());
        let err = build_change_request(&redacted).expect_err("redacted values rejected");
        assert!(err.message.contains("REDACTED"));
    }

    #[test]
    fn pod_exec_helper_applies_default_and_max_timeout() {
        let mut p = PodExecParams {
            pod: "web-0".to_string(),
            argv: vec!["env".to_string()],
            ..Default::default()
        };
        match build_exec_request(&p).expect("exec") {
            ChangeRequest::Exec {
                pod,
                timeout_seconds,
                argv,
                ..
            } => {
                assert_eq!(pod, "web-0");
                assert_eq!(timeout_seconds, Some(45));
                assert_eq!(argv, vec!["env".to_string()]);
            }
            other => panic!("unexpected {other:?}"),
        }
        p.timeout_seconds = Some(300);
        assert!(build_exec_request(&p).is_ok());
        p.timeout_seconds = Some(301);
        assert!(build_exec_request(&p).is_err());
        p.timeout_seconds = Some(0);
        assert!(build_exec_request(&p).is_err());
        p.timeout_seconds = None;
        p.argv = Vec::new();
        let err = build_exec_request(&p).expect_err("empty argv");
        assert!(err.message.contains("argv"));
        assert!(err.hint.contains("No implicit shell"));
    }

    #[test]
    fn approval_required_envelope_has_expected_shape_and_bounds_diff() {
        let mut plan = sample_plan();
        let result = approval_required_plan_result(&plan);
        assert_eq!(result.is_error, Some(false));
        let structured = structured_value(&result);
        assert_eq!(structured["ok"], Value::Bool(true));
        assert_eq!(structured["status"], "approval_required");
        assert_eq!(structured["plan_id"], "plan_test");
        assert_eq!(structured["plan_hash"], "abc123");
        assert_eq!(structured["risk"], "medium");
        assert_eq!(
            structured["how_to_approve"],
            "Approve in the Freelens desktop app, run `freelens approvals approve plan_test` in a TTY, or retry change_apply/helm_apply with `elicitation: true` to prompt a human in the MCP client (requires explicit human approval in the client; never self-approve)"
        );
        assert!(
            structured["how_to_approve"]
                .as_str()
                .is_some_and(|text| text.contains("desktop")
                    && text.contains("freelens approvals approve plan_test"))
        );
        assert_eq!(structured["context"]["context"], "kind-test");
        assert!(
            structured["summary"]
                .as_str()
                .is_some_and(|summary| summary.to_ascii_lowercase().contains("approval"))
        );
        assert!(structured["expires_at"].as_str().is_some());
        assert!(
            structured["diff"]
                .as_str()
                .is_some_and(|diff| diff.contains("+replicas: 3"))
        );
        assert_eq!(structured["diff_truncated"], Value::Bool(false));
        assert_eq!(structured["targets"][0]["kind"], "Deployment");
        assert!(
            structured["note"]
                .as_str()
                .is_some_and(|note| note.contains("no cluster state was mutated"))
        );

        plan.diff = format!(
            "token Bearer abcdefghijklmnop\n{}",
            "x".repeat(MAX_DIFF_BYTES + 1000)
        );
        let result = approval_required_plan_result(&plan);
        let structured = structured_value(&result);
        let diff = structured["diff"].as_str().unwrap_or_default();
        assert!(!diff.contains("abcdefghijklmnop"));
        assert!(diff.contains("[REDACTED]"));
        assert!(diff.contains("truncated"));
        assert_eq!(structured["diff_truncated"], Value::Bool(true));
        assert!(
            structured["diff_omitted_bytes"]
                .as_u64()
                .is_some_and(|omitted| omitted > 0)
        );
    }

    #[test]
    fn pending_and_approval_id_envelopes_are_non_errors_and_do_not_leak_approval_id() {
        let mut plan = sample_plan();
        plan.status = PlanStatus::Approved;
        plan.approval_id = Some("appr_secret".to_string());
        let result = approval_pending_result(&sample_plan());
        assert_eq!(result.is_error, Some(false));
        let structured = structured_value(&result);
        assert_eq!(structured["status"], "approval_required");
        assert_eq!(
            structured["how_to_approve"],
            "Approve in the Freelens desktop app, run `freelens approvals approve plan_test` in a TTY, or retry change_apply/helm_apply with `elicitation: true` to prompt a human in the MCP client (requires explicit human approval in the client; never self-approve)"
        );
        assert!(structured.get("approval_id").is_none());
        assert!(
            structured["note"]
                .as_str()
                .is_some_and(|note| note.contains("TTY"))
        );

        for reason in ["missing", "mismatch"] {
            let result = approval_id_required_result(&plan, reason);
            assert_eq!(result.is_error, Some(false));
            let structured = structured_value(&result);
            assert_eq!(structured["status"], "approval_id_required");
            assert_eq!(structured["reason"], reason);
            assert!(structured.get("approval_id").is_none());
            assert!(structured["hint"].as_str().is_some_and(|hint| {
                hint.contains("approvals approve") && hint.contains("approval_id")
            }));
        }
    }

    #[test]
    fn classify_apply_plan_covers_statuses_and_approval_binding() {
        let mut plan = sample_plan();
        assert!(matches!(
            classify_apply_plan(&plan, None),
            ApplyDecision::ApprovalRequired
        ));

        plan.status = PlanStatus::Approved;
        plan.approval_id = Some("appr_one".to_string());
        assert!(matches!(
            classify_apply_plan(&plan, None),
            ApplyDecision::ApprovalIdRequired { reason: "missing" }
        ));
        assert!(matches!(
            classify_apply_plan(&plan, Some(" ")),
            ApplyDecision::ApprovalIdRequired { reason: "missing" }
        ));
        assert!(matches!(
            classify_apply_plan(&plan, Some("appr_wrong")),
            ApplyDecision::ApprovalIdRequired { reason: "mismatch" }
        ));
        match classify_apply_plan(&plan, Some("appr_one")) {
            ApplyDecision::Execute { approval_id } => assert_eq!(approval_id, "appr_one"),
            other => panic!("unexpected {other:?}"),
        }

        plan.expires_at = (Utc::now() - chrono::Duration::seconds(5))
            .to_rfc3339_opts(SecondsFormat::Millis, true);
        assert!(matches!(
            classify_apply_plan(&plan, Some("appr_one")),
            ApplyDecision::Rejected {
                code: "PlanExpired",
                ..
            }
        ));

        for (status, expected_code) in [
            (PlanStatus::Denied, "ApprovalDenied"),
            (PlanStatus::Executed, "PlanAlreadyExecuted"),
            (PlanStatus::Failed, "ActionFailed"),
            (PlanStatus::Expired, "PlanExpired"),
            (PlanStatus::Conflict, "Conflict"),
        ] {
            let mut rejected_plan = sample_plan();
            rejected_plan.status = status;
            match classify_apply_plan(&rejected_plan, None) {
                ApplyDecision::Rejected { code, hint, .. } => {
                    assert_eq!(code, expected_code);
                    if expected_code == "Conflict" {
                        assert!(hint.contains("re-plan and request approval again"));
                    }
                }
                other => panic!("unexpected {other:?}"),
            }
        }
    }

    #[test]
    fn approval_status_hides_approval_id_unless_approved() {
        let mut plan = sample_plan();
        plan.approval_id = Some("appr_stale".to_string());
        let pending = structured_value(&approval_status_result(&plan));
        assert_eq!(pending["status"], "pending");
        assert!(pending.get("approval_id").is_none());
        assert!(pending["how_to_approve"].as_str().is_some());

        plan.status = PlanStatus::Approved;
        let approved = structured_value(&approval_status_result(&plan));
        assert_eq!(approved["status"], "approved");
        assert_eq!(approved["approval_id"], "appr_stale");

        plan.expires_at = (Utc::now() - chrono::Duration::seconds(5))
            .to_rfc3339_opts(SecondsFormat::Millis, true);
        let expired = structured_value(&approval_status_result(&plan));
        assert_eq!(expired["status"], "expired");
        assert_eq!(expired["expired"], Value::Bool(true));
        assert!(expired.get("approval_id").is_none());

        let mut executed = sample_plan();
        executed.status = PlanStatus::Executed;
        executed.approval_id = Some("appr_used".to_string());
        let executed_result = structured_value(&approval_status_result(&executed));
        assert_eq!(executed_result["status"], "executed");
        assert!(executed_result.get("approval_id").is_none());
    }

    #[test]
    fn load_plan_for_tool_uses_temp_paths_and_explains_failures() {
        let dir = tempfile::tempdir().expect("tempdir");
        let paths = StatePaths::new(dir.path().join("state"));
        let err = load_plan_for_tool(&paths, "plan_missing").expect_err("missing plan");
        assert_eq!(err.code, "NotFound");
        assert!(err.hint.contains("change_plan"));

        let err = load_plan_for_tool(&paths, "  ").expect_err("empty plan id");
        assert_eq!(err.code, "InvalidArgument");

        let plan = sample_plan();
        freelens_core::save_plan(&paths, &plan).expect("save plan");
        let err = load_plan_for_tool(&paths, &plan.plan_id).expect_err("hash mismatch");
        assert_eq!(err.code, "Conflict");
        assert!(err.hint.contains("hash mismatch"));
    }

    #[test]
    fn diff_redaction_hides_secret_data_blocks_and_secret_like_keys() {
        let diff = concat!(
            "--- current\n+++ planned\n",
            "+apiVersion: v1\n+kind: Secret\n+metadata:\n+  name: creds\n+data:\n",
            "+  password: c2VjcmV0\n+  blob: |\n+    line-one\n+  note: plain\n",
            "+stringData:\n+  api_token: plain-token\n+type: Opaque\n+other: keep\n",
        );
        let redacted = redact_diff_text(diff);
        assert!(!redacted.contains("c2VjcmV0"));
        assert!(!redacted.contains("line-one"));
        assert!(!redacted.contains("plain-token"));
        assert!(redacted.contains("other: keep"));
        assert!(redacted.contains("type: Opaque"));
        assert!(redacted.contains("data:"));
    }

    #[test]
    fn execution_result_redacts_results_and_audit() {
        let plan = sample_plan();
        let mut audit = freelens_core::AuditEvent::new("action_executed");
        audit.plan_id = Some(plan.plan_id.clone());
        let execution = ActionExecution {
            plan_id: plan.plan_id.clone(),
            approval_id: "appr_1".to_string(),
            outcome: "executed".to_string(),
            result: json!({
                "kind": "Secret",
                "metadata": {"name": "creds"},
                "data": {"password": "c2VjcmV0"},
                "stdout": "Authorization: Bearer abcdefghijklmnop"
            }),
            audit_event: audit,
        };
        let result = execution_result(&plan, &execution, &plan.context);
        assert_eq!(result.is_error, Some(false));
        let body = structured_value(&result);
        assert_eq!(body["status"], "executed");
        assert_eq!(body["outcome"], "executed");
        assert_eq!(body["approval_id"], "appr_1");
        assert!(body["result"].get("data").is_none());
        assert!(
            !body["result"]["stdout"]
                .as_str()
                .unwrap_or_default()
                .contains("abcdefghijklmnop")
        );
        assert_eq!(body["audit"]["event"], "action_executed");
        assert_eq!(body["context"]["context"], "kind-test");
    }

    #[test]
    fn wait_seconds_validation_and_clamp_cover_bounds() {
        assert_eq!(parse_wait_seconds(None).ok(), Some(0));
        assert_eq!(parse_wait_seconds(Some(0)).ok(), Some(0));
        assert_eq!(parse_wait_seconds(Some(1)).ok(), Some(1));
        assert_eq!(parse_wait_seconds(Some(120)).ok(), Some(120));
        let too_big = parse_wait_seconds(Some(121)).expect_err("wait_seconds > 120");
        assert_eq!(too_big.code, "InvalidArgument");
        assert!(too_big.message.contains("wait_seconds"));
        assert!(too_big.hint.contains("120"));

        assert_eq!(clamp_wait_seconds(0), 1);
        assert_eq!(clamp_wait_seconds(1), 1);
        assert_eq!(clamp_wait_seconds(60), 60);
        assert_eq!(clamp_wait_seconds(120), 120);
        assert_eq!(clamp_wait_seconds(999), 120);
    }

    #[test]
    fn wait_returned_approval_id_only_uses_approved_plans() {
        let mut plan = sample_plan();
        plan.approval_id = Some("appr_stale".to_string());
        assert_eq!(wait_returned_approval_id(&plan), None);
        plan.status = PlanStatus::Approved;
        assert_eq!(
            wait_returned_approval_id(&plan),
            Some("appr_stale".to_string())
        );
        plan.approval_id = None;
        assert_eq!(wait_returned_approval_id(&plan), None);
    }

    #[test]
    fn bridge_plan_json_maps_to_approval_required_envelope() {
        let plan = sample_plan();
        let plan_json = serde_json::to_value(&plan).expect("plan json");
        let parsed = parse_bridge_plan(plan_json).expect("bridge plan parses");
        assert_eq!(parsed.plan_id, plan.plan_id);
        assert_eq!(parsed.status, PlanStatus::Pending);

        let result = approval_required_plan_result(&parsed);
        assert_eq!(result.is_error, Some(false));
        let structured = structured_value(&result);
        assert_eq!(structured["ok"], Value::Bool(true));
        assert_eq!(structured["status"], "approval_required");
        assert_eq!(structured["plan_id"], "plan_test");
        assert_eq!(structured["plan_hash"], "abc123");
        assert_eq!(structured["context"]["context"], "kind-test");
        assert!(
            structured["how_to_approve"]
                .as_str()
                .is_some_and(|text| text.contains("desktop")
                    && text.contains("freelens approvals approve plan_test"))
        );
        assert_eq!(structured["diff_truncated"], Value::Bool(false));
        assert!(
            structured["diff"]
                .as_str()
                .is_some_and(|diff| diff.contains("+replicas: 3"))
        );

        let err = parse_bridge_plan(json!({"not": "a plan"})).expect_err("invalid plan JSON");
        assert!(err.contains("ActionPlan"));
    }

    #[test]
    fn approved_plan_and_execution_json_map_to_result_envelopes() {
        let mut plan = sample_plan();
        plan.status = PlanStatus::Approved;
        plan.approval_id = Some("appr_bridge".to_string());
        let approved_json = serde_json::to_value(&plan).expect("approved plan json");
        let parsed = parse_bridge_plan(approved_json).expect("approved plan parses");
        let status = structured_value(&approval_status_result(&parsed));
        assert_eq!(status["status"], "approved");
        assert_eq!(status["approval_id"], "appr_bridge");
        assert!(matches!(
            classify_apply_plan(&parsed, Some("appr_bridge")),
            ApplyDecision::Execute { .. }
        ));

        let mut audit = freelens_core::AuditEvent::new("action_executed");
        audit.plan_id = Some(plan.plan_id.clone());
        let execution = ActionExecution {
            plan_id: plan.plan_id.clone(),
            approval_id: "appr_bridge".to_string(),
            outcome: "executed".to_string(),
            result: json!({
                "kind": "Secret",
                "metadata": {"name": "creds"},
                "data": {"password": "c2VjcmV0"},
                "stdout": "Bearer abcdefghijklmnop"
            }),
            audit_event: audit,
        };
        let execution_json = serde_json::to_value(&execution).expect("execution json");
        let parsed_execution =
            parse_bridge_execution(execution_json).expect("bridge execution parses");
        let result = execution_result(&parsed, &parsed_execution, &parsed.context);
        assert_eq!(result.is_error, Some(false));
        let body = structured_value(&result);
        assert_eq!(body["status"], "executed");
        assert_eq!(body["outcome"], "executed");
        assert_eq!(body["approval_id"], "appr_bridge");
        assert!(body["result"].get("data").is_none());
        assert!(
            !body["result"]["stdout"]
                .as_str()
                .unwrap_or_default()
                .contains("abcdefghijklmnop")
        );
        assert_eq!(body["audit"]["event"], "action_executed");
        assert_eq!(body["context"]["context"], "kind-test");

        let err = parse_bridge_execution(json!({"plan_id": "plan_test"}))
            .expect_err("invalid execution JSON");
        assert!(err.contains("ActionExecution"));
    }
}
