//! Shared Kubernetes core for Freelens.
//!
//! One read-first Kubernetes capability layer shared by the `freelens` CLI,
//! the read-only TUI, the MCP server and (later) the Tauri desktop app.

pub mod audit;
pub mod auth;
pub mod catalog;
pub mod cluster;
pub mod diagnose;
pub mod diff;
pub mod error;
pub mod events;
pub mod helm;
pub mod insights;
pub mod kubeconfig;
pub mod logs;
pub mod metrics;
pub mod plan;
pub mod redact;
pub mod remote;
pub mod resources;
pub mod session;
pub mod state;
pub mod summary;
pub mod watch;

pub use audit::{AuditEvent, append_audit, read_audit};
pub use auth::{CanIRequest, CanIResult, can_i};
pub use catalog::{ResourceCatalog, ResourceDescriptor};
pub use cluster::{ClusterSummary, cluster_summary};
pub use diagnose::{Diagnosis, Finding, diagnose_workload};
pub use diff::{unified_diff, value_to_yaml, yaml_for_approval};
pub use error::{CoreError, Result};
pub use events::{EventQuery, events_for_object, list_events};
pub use helm::{
    HelmCommandResult, get_manifest, get_manifest_revision, get_values, helm_binary, list_releases,
    release_history, render_template, run_helm, run_helm_checked,
};
pub use insights::{
    CloudNodeInfo, CloudStatus, CostEstimate, CostOptions, GatewayRoute, GatewayStatus,
    GatewaySummary, GitOpsApp, GitOpsStatus, GitOpsTotals, NamespaceCost, SecurityFinding,
    SecuritySummary, argo_refresh_request, argo_sync_request, cloud_status, cost_estimate,
    flux_reconcile_request, gateway_status, gitops_status, parse_cloud_node, parse_provider_id,
    security_summary,
};
pub use kubeconfig::{ContextInfo, find_context, list_contexts, load_kubeconfig};
pub use logs::{
    LogOptions, filter_log_lines, follow_pod_logs, pod_containers, pod_logs,
    resolve_single_container, truncate_log_text,
};
pub use metrics::{
    NodeUsage, PodUsage, format_cpu_millicores, format_memory_mib, parse_quantity, top_nodes,
    top_pods,
};
pub use plan::{
    ActionExecution, ActionPlan, ChangeRequest, HelmOperation, PatchType, PlanApproval, PlanStatus,
    Precondition, RiskClass, TargetRef, approve_plan, deny_plan, execute_plan, list_plans,
    load_plan, parse_manifests, plan_change, plan_is_expired, save_plan,
};
pub use redact::{redact_for_agent, redact_text};
pub use remote::{
    ExecOptions, ExecResult, PortForwardHandle, attach_interactive, copy_from_pod, copy_to_pod,
    exec_interactive, exec_non_interactive, start_port_forward,
};
pub use resources::{
    ResourceList, ResourceQuery, api_for, get_resource, get_resource_opt, list_resources,
    resolve_with_namespace, resource_value,
};
pub use session::{ClusterIdentity, ConnectOptions, Session};
pub use state::{StatePaths, write_private_file};
pub use summary::{ResourceSummary, age_from_timestamp, format_age, summarize_resource};
pub use watch::{WatchUpdate, watch_resources};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
