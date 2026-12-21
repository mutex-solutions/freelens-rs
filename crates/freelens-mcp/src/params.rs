//! Tool input schemas (simple objects derived from `schemars`).

use schemars::JsonSchema;
use serde::Deserialize;

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub(crate) struct ClusterSummaryParams {
    /// Kubeconfig context name; omit to use the current context.
    pub context: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub(crate) struct ResourceKindsListParams {
    /// Kubeconfig context name; omit to use the current context.
    pub context: Option<String>,
    /// Case-insensitive substring matched against kind, plural, group and short names.
    pub search: Option<String>,
    /// Maximum descriptors to return (default 200, max 500).
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub(crate) struct ResourceExplainParams {
    /// Kubeconfig context name; omit to use the current context.
    pub context: Option<String>,
    /// Resource kind, plural, short name or group-qualified name (e.g. pods, deploy, deployments.apps).
    pub kind: String,
}

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub(crate) struct ResourcesSearchParams {
    /// Kubeconfig context name; omit to use the current context.
    pub context: Option<String>,
    /// Resource kind, plural, short name or group-qualified name (e.g. pods, deploy, services).
    pub kind: String,
    /// Namespace for namespaced kinds; defaults to the context namespace.
    pub namespace: Option<String>,
    /// Search all namespaces instead of one namespace.
    #[serde(default)]
    pub all_namespaces: bool,
    /// Kubernetes label selector (e.g. app=web,tier!=cache).
    pub label_selector: Option<String>,
    /// Kubernetes field selector (e.g. status.phase=Running).
    pub field_selector: Option<String>,
    /// Maximum items per page (default 50, max 500).
    pub limit: Option<u32>,
    /// Pagination cursor returned as next_cursor by a previous call.
    pub continue_token: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub(crate) struct ResourceGetParams {
    /// Kubeconfig context name; omit to use the current context.
    pub context: Option<String>,
    /// Resource kind, plural, short name or group-qualified name (e.g. pod, deploy, services).
    pub kind: String,
    /// Resource name.
    pub name: String,
    /// Namespace for namespaced kinds; defaults to the context namespace.
    pub namespace: Option<String>,
    /// Output detail: "concise" (default) or "detailed".
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub(crate) struct EventsListParams {
    /// Kubeconfig context name; omit to use the current context.
    pub context: Option<String>,
    /// Namespace for namespaced events; defaults to the context namespace.
    pub namespace: Option<String>,
    /// List events across all namespaces.
    #[serde(default)]
    pub all_namespaces: bool,
    /// Kubernetes field selector (e.g. involvedObject.name=web-abc).
    pub field_selector: Option<String>,
    /// Only return Warning events.
    #[serde(default)]
    pub warning_only: bool,
    /// Maximum events to fetch (default 100, max 500).
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub(crate) struct LogsGetParams {
    /// Kubeconfig context name; omit to use the current context.
    pub context: Option<String>,
    /// Pod name.
    pub pod: String,
    /// Namespace of the pod; defaults to the context namespace.
    pub namespace: Option<String>,
    /// Container name; required when the pod has multiple containers.
    pub container: Option<String>,
    /// Fetch logs from the previous terminated container instance.
    #[serde(default)]
    pub previous: bool,
    /// Number of lines from the end (default 200, max 2000).
    pub tail_lines: Option<u32>,
    /// Only logs newer than this many seconds.
    pub since_seconds: Option<i64>,
    /// Regex filter applied line-by-line before redaction/truncation.
    pub grep: Option<String>,
    /// Maximum output bytes (default 65536, max 1048576).
    pub max_bytes: Option<u32>,
}

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub(crate) struct WorkloadDiagnoseParams {
    /// Kubeconfig context name; omit to use the current context.
    pub context: Option<String>,
    /// Workload kind (Pod, Deployment, StatefulSet, DaemonSet, Job, ReplicaSet, CronJob or short name).
    pub kind: String,
    /// Workload name.
    pub name: String,
    /// Namespace of the workload; defaults to the context namespace.
    pub namespace: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub(crate) struct TopPodsParams {
    /// Kubeconfig context name; omit to use the current context.
    pub context: Option<String>,
    /// Namespace for pod metrics; defaults to the context namespace.
    pub namespace: Option<String>,
    /// Return pod metrics across all namespaces.
    #[serde(default)]
    pub all_namespaces: bool,
}

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub(crate) struct TopNodesParams {
    /// Kubeconfig context name; omit to use the current context.
    pub context: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub(crate) struct HelmListParams {
    /// Kubeconfig context name; omit to use the current context.
    pub context: Option<String>,
    /// Namespace for releases; defaults to the context namespace.
    pub namespace: Option<String>,
    /// List releases across all namespaces.
    #[serde(default)]
    pub all_namespaces: bool,
}

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub(crate) struct HelmHistoryParams {
    /// Kubeconfig context name; omit to use the current context.
    pub context: Option<String>,
    /// Helm release name.
    pub release: String,
    /// Namespace of the release; defaults to the context namespace.
    pub namespace: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub(crate) struct HelmValuesParams {
    /// Kubeconfig context name; omit to use the current context.
    pub context: Option<String>,
    /// Helm release name.
    pub release: String,
    /// Namespace of the release; defaults to the context namespace.
    pub namespace: Option<String>,
    /// Include computed/all values (`helm get values --all`).
    #[serde(default)]
    pub all_values: bool,
}

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub(crate) struct RolloutStatusParams {
    /// Kubeconfig context name; omit to use the current context.
    pub context: Option<String>,
    /// Workload kind: Deployment, StatefulSet or DaemonSet (or short name).
    pub kind: String,
    /// Workload name.
    pub name: String,
    /// Namespace of the workload; defaults to the context namespace.
    pub namespace: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub(crate) struct ChangePlanParams {
    /// Change action: apply|delete|scale|restart|patch|cordon|uncordon|taint|drain|debug|exec|helm_install|helm_upgrade|helm_rollback|helm_uninstall.
    pub action: String,
    /// Kubeconfig context name; omit to use the current context.
    pub context: Option<String>,
    pub kind: Option<String>,
    pub name: Option<String>,
    pub namespace: Option<String>,
    /// Resource manifest JSON object for apply.
    pub manifest: Option<serde_json::Value>,
    /// Patch JSON for patch (object for merge/strategic, array for json).
    pub patch: Option<serde_json::Value>,
    /// Patch type: merge (default), strategic or json.
    pub patch_type: Option<String>,
    pub replicas: Option<i32>,
    pub force: Option<bool>,
    pub grace_period_seconds: Option<u32>,
    pub propagation_policy: Option<String>,
    pub node: Option<String>,
    pub unschedulable: Option<bool>,
    pub taint_key: Option<String>,
    pub taint_value: Option<String>,
    pub taint_effect: Option<String>,
    pub ignore_daemonsets: Option<bool>,
    pub delete_emptydir_data: Option<bool>,
    pub timeout_seconds: Option<u64>,
    pub debug_image: Option<String>,
    pub debug_target: Option<String>,
    pub debug_container: Option<String>,
    pub debug_command: Option<Vec<String>>,
    pub pod: Option<String>,
    pub container: Option<String>,
    #[serde(default)]
    pub argv: Vec<String>,
    pub helm_release: Option<String>,
    pub helm_chart: Option<String>,
    pub helm_version: Option<String>,
    pub helm_repo: Option<String>,
    pub helm_values_yaml: Option<String>,
    #[serde(default)]
    pub helm_values_files: Vec<String>,
    #[serde(default)]
    pub helm_set: Vec<String>,
    pub helm_revision: Option<i32>,
    pub wait: Option<bool>,
    pub create_namespace: Option<bool>,
    #[serde(default)]
    pub extra_args: Vec<String>,
}

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub(crate) struct ChangeApplyParams {
    /// Plan id returned by change_plan, pod_exec or helm_plan.
    pub plan_id: String,
    /// Approval id printed by `freelens approvals approve <plan_id>`; required once approved.
    pub approval_id: Option<String>,
    /// Wait up to this many seconds (0-120, default 0) for desktop/CLI approval when the desktop bridge daemon is running; an approval returned during the wait proceeds with its approval_id automatically, while already-approved plans still require a matching approval_id.
    pub wait_seconds: Option<u64>,
    /// When true and the plan is pending, ask the human via the MCP client (legacy form elicitation or 2026-07-28 MRTR input_required) to approve or deny the plan before execution; only an actual human response in the client is accepted (never model-supplied approval booleans). Requires explicit human approval in the client; default false keeps the out-of-band approval_id flow.
    pub elicitation: Option<bool>,
}

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub(crate) struct PodExecParams {
    /// Kubeconfig context name; omit to use the current context.
    pub context: Option<String>,
    /// Pod name.
    pub pod: String,
    /// Namespace of the pod; defaults to the context namespace.
    pub namespace: Option<String>,
    /// Container name; required when the pod has multiple containers.
    pub container: Option<String>,
    /// Command and arguments (non-empty); no implicit shell is used.
    pub argv: Vec<String>,
    /// Execution timeout in seconds (default 45, max 300).
    pub timeout_seconds: Option<u64>,
}

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub(crate) struct HelmPlanParams {
    /// Kubeconfig context name; omit to use the current context.
    pub context: Option<String>,
    /// Operation: install, upgrade, rollback or uninstall.
    pub operation: String,
    /// Helm release name.
    pub release: String,
    /// Namespace of the release; defaults to the context namespace.
    pub namespace: Option<String>,
    /// Chart reference (required for install and upgrade).
    pub chart: Option<String>,
    /// Chart version (install/upgrade).
    pub version: Option<String>,
    /// Chart repository URL (install/upgrade).
    pub repo: Option<String>,
    /// Inline YAML values.
    pub values_yaml: Option<String>,
    #[serde(default)]
    pub values_files: Vec<String>,
    #[serde(default)]
    pub set: Vec<String>,
    /// Target revision (required for rollback).
    pub revision: Option<i32>,
    #[serde(default)]
    pub wait: bool,
    #[serde(default)]
    pub create_namespace: bool,
    #[serde(default)]
    pub extra_args: Vec<String>,
}

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub(crate) struct ApprovalStatusParams {
    /// Plan id returned by change_plan, pod_exec or helm_plan.
    pub plan_id: String,
}
