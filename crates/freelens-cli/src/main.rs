//! `freelens` CLI — read-first Kubernetes operations, safe mutations, remote ops and agent integration.
#![recursion_limit = "512"]

mod bridge_cmd;
mod commands;
mod ext_cmd;
mod format;
mod insights_cmd;
mod mutate;
mod schema;
mod tui;

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Args, Parser, Subcommand};
use freelens_core::CoreError;

#[derive(Debug, Clone, Parser)]
#[command(
    name = "freelens",
    version,
    about = "Freelens Rust — Kubernetes CLI, TUI, MCP server and coding-agent integration",
    long_about = None
)]
pub struct Cli {
    /// Path to a kubeconfig file (defaults to $KUBECONFIG or ~/.kube/config)
    #[arg(long, global = true, value_name = "PATH")]
    pub kubeconfig: Option<PathBuf>,

    /// Kubeconfig context to use
    #[arg(long, global = true, value_name = "NAME")]
    pub context: Option<String>,

    /// Namespace for namespaced resources
    #[arg(short = 'n', long, global = true, value_name = "NAMESPACE")]
    pub namespace: Option<String>,

    /// All namespaces
    #[arg(short = 'A', long, global = true)]
    pub all_namespaces: bool,

    /// Output format: table, text, wide, json, yaml, name, ndjson
    #[arg(short = 'o', long, global = true, value_name = "FORMAT")]
    pub output: Option<String>,

    /// Deny every mutating operation locally (read-only; accepted for scripts)
    #[arg(long, global = true)]
    pub read_only: bool,

    /// Never prompt for input
    #[arg(long, global = true)]
    pub no_input: bool,

    /// Accept planned confirmations (never bypasses preconditions/approvals)
    #[arg(short = 'y', long, global = true)]
    pub yes: bool,

    /// Suppress non-essential chatter
    #[arg(short = 'q', long, global = true)]
    pub quiet: bool,

    /// Log level (error, warn, info, debug, trace)
    #[arg(long, global = true, value_name = "LEVEL")]
    pub log_level: Option<String>,

    /// Disable ANSI color (also honors NO_COLOR)
    #[arg(long, global = true)]
    pub no_color: bool,

    /// Request timeout, e.g. 30s, 2m
    #[arg(long, global = true, value_name = "DURATION")]
    pub request_timeout: Option<String>,

    /// Impersonate user (accepted for kubectl-compatible scripts)
    #[arg(long = "as", global = true, value_name = "USER")]
    pub as_user: Option<String>,

    /// Impersonate group (repeatable)
    #[arg(long = "as-group", global = true, value_name = "GROUP")]
    pub as_group: Vec<String>,

    /// Impersonate UID
    #[arg(long = "as-uid", global = true, value_name = "UID")]
    pub as_uid: Option<String>,

    /// Config file path (reserved)
    #[arg(long, global = true, value_name = "PATH")]
    pub config: Option<PathBuf>,

    /// Dry-run mode for mutating commands (client or server); creates a plan without applying
    #[arg(long, global = true, value_name = "MODE")]
    pub dry_run: Option<String>,

    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Clone, Subcommand)]
pub enum Command {
    /// Apply manifest file(s) (approval-gated)
    Apply(mutate::ApplyArgs),
    /// Delete resources (approval-gated)
    Delete(mutate::DeleteArgs),
    /// Scale a workload (approval-gated)
    Scale(mutate::ScaleArgs),
    /// Rollout actions
    #[command(subcommand)]
    Rollout(mutate::RolloutCommand),
    /// Patch a resource (approval-gated)
    Patch(mutate::PatchArgs),
    /// Edit a resource in $EDITOR then apply (approval-gated)
    Edit(mutate::EditArgs),
    /// Create a change plan without applying (dry-run by default)
    #[command(subcommand)]
    Plan(mutate::PlanCommand),
    /// Execute an approved plan with its approval id
    ApplyPlan(mutate::ApplyPlanArgs),
    /// Cordon a node (approval-gated)
    Cordon(mutate::CordonArgs),
    /// Uncordon a node (approval-gated)
    Uncordon(mutate::UncordonArgs),
    /// Add/update a node taint (approval-gated)
    Taint(mutate::TaintArgs),
    /// Drain a node (approval-gated)
    Drain(mutate::DrainArgs),
    /// Create an ephemeral debug container (approval-gated)
    Debug(mutate::DebugArgs),
    /// Execute a command in a pod
    Exec(mutate::ExecArgs),
    /// Attach to a pod
    Attach(mutate::AttachArgs),
    /// Copy files between local and a pod
    Cp(mutate::CpArgs),
    /// Forward a local port to a pod/service/workload
    PortForward(mutate::PortForwardArgs),
    /// Helm release operations
    #[command(subcommand)]
    Helm(mutate::HelmCommand),
    /// Inspect and approve/deny plans
    #[command(subcommand)]
    Approvals(mutate::ApprovalsCommand),
    /// Inspect the audit log
    #[command(subcommand)]
    Audit(mutate::AuditCommand),
    /// GitOps for Flux and Argo CD: read-only status and approval-gated actions
    #[command(subcommand)]
    Gitops(insights_cmd::GitopsCommand),
    /// Gateway API status (read-only)
    #[command(subcommand)]
    Gateway(insights_cmd::GatewayCommand),
    /// Security posture and vulnerability summary (read-only)
    #[command(subcommand)]
    Security(insights_cmd::SecurityCommand),
    /// Cost estimate from pod requests (read-only)
    #[command(subcommand)]
    Cost(insights_cmd::CostCommand),
    /// Cloud provider metadata inferred from nodes (read-only)
    #[command(subcommand)]
    Cloud(insights_cmd::CloudCommand),
    /// Manage sandboxed extensions (read-only capability-brokered host)
    #[command(subcommand)]
    Extensions(ext_cmd::ExtensionsCommand),
    /// Manage and run shell-free CLI/TUI plugins
    #[command(subcommand)]
    Plugin(ext_cmd::PluginCommand),
    /// Run the local bridge daemon for desktop/CLI/MCP approvals and events
    Daemon(bridge_cmd::DaemonArgs),
    /// Inspect/call the local bridge daemon
    #[command(subcommand)]
    Bridge(bridge_cmd::BridgeCommand),
    /// Kubernetes contexts from kubeconfig
    #[command(subcommand)]
    Contexts(ContextsCommand),
    /// List one or more resources
    Get(GetArgs),
    /// Show detailed state, conditions and events for a resource
    Describe(DescribeArgs),
    /// Show pod logs
    Logs(LogsArgs),
    /// List events
    Events(EventsArgs),
    /// Show resource usage (metrics-server)
    #[command(subcommand)]
    Top(TopCommand),
    /// Authorization checks
    #[command(subcommand)]
    Auth(AuthCommand),
    /// List API resources (built-ins and CRDs)
    ApiResources(ApiResourcesArgs),
    /// List API versions
    ApiVersions,
    /// Explain a resource kind (API discovery descriptor)
    Explain(ExplainArgs),
    /// Diagnose a workload with deterministic findings
    Diagnose(DiagnoseArgs),
    /// Client and cluster information
    Info,
    /// Print client version
    Version,
    /// Check kubeconfig, connectivity and discovery
    Doctor,
    /// Print machine-readable CLI/MCP schema
    Schema(SchemaArgs),
    /// Generate shell completions
    Completion(CompletionArgs),
    /// Run the MCP stdio server for coding agents
    Mcp(McpArgs),
    /// Register/unregister/inspect Claude Code, Codex and DSH integration
    #[command(subcommand)]
    Agent(AgentCommand),
    /// Open the read-only TUI
    Tui(TuiArgs),
}

#[derive(Debug, Clone, Subcommand)]
pub enum ContextsCommand {
    /// List kubeconfig contexts
    #[command(visible_alias = "ls")]
    List,
    /// Print the current context name
    Current,
}

#[derive(Debug, Clone, Args)]
pub struct GetArgs {
    /// Resource type (e.g. pods, deploy, svc) or resource/name
    pub resource: String,
    /// Resource name (optional when listing)
    pub name: Option<String>,
    /// Label selector
    #[arg(short = 'l', long = "selector", value_name = "SELECTOR")]
    pub selector: Option<String>,
    /// Field selector
    #[arg(long = "field-selector", value_name = "SELECTOR")]
    pub field_selector: Option<String>,
    /// Server-side limit
    #[arg(long, value_name = "N")]
    pub limit: Option<u32>,
    /// Continue token for pagination
    #[arg(long = "continue", value_name = "TOKEN")]
    pub continue_token: Option<String>,
    /// Show Secret data in raw output (disabled by default for safety)
    #[arg(long)]
    pub show_secrets: bool,
    /// Watch for changes and stream NDJSON events (polling/kube watch)
    #[arg(short = 'w', long)]
    pub watch: bool,
    /// Watch only new changes (suppress the initial list)
    #[arg(long = "watch-only")]
    pub watch_only: bool,
    /// Include `{type,seq,ts,object}` envelopes in watch output
    #[arg(long = "output-watch-events")]
    pub output_watch_events: bool,
}

#[derive(Debug, Clone, Args)]
pub struct DescribeArgs {
    /// Resource type or resource/name
    pub resource: String,
    /// Resource name
    pub name: Option<String>,
    /// Include managedFields/last-applied and unredacted ConfigMap data
    #[arg(long)]
    pub raw: bool,
}

#[derive(Debug, Clone, Args)]
pub struct LogsArgs {
    /// Pod name or pod/name
    pub pod: Option<String>,
    /// Container name
    #[arg(short = 'c', long, value_name = "NAME")]
    pub container: Option<String>,
    /// Follow log output
    #[arg(short = 'f', long)]
    pub follow: bool,
    /// Number of lines from the end
    #[arg(long, value_name = "LINES")]
    pub tail: Option<i64>,
    /// Show logs since a duration (e.g. 5m, 1h) or seconds
    #[arg(long, value_name = "DURATION")]
    pub since: Option<String>,
    /// Show previous terminated container logs
    #[arg(short = 'p', long)]
    pub previous: bool,
    /// Include timestamps
    #[arg(long)]
    pub timestamps: bool,
    /// Fetch all containers of matched pods
    #[arg(long)]
    pub all_containers: bool,
    /// Select pods by label selector (combined workload logs)
    #[arg(short = 'l', long = "selector", value_name = "SELECTOR")]
    pub selector: Option<String>,
    /// Filter lines with a regex
    #[arg(long, value_name = "REGEX")]
    pub grep: Option<String>,
    /// Cap output bytes with a truncation marker
    #[arg(long, value_name = "BYTES")]
    pub max_bytes: Option<usize>,
}

#[derive(Debug, Clone, Args)]
pub struct EventsArgs {
    /// Only events involving resource/name
    #[arg(long, value_name = "RESOURCE/NAME")]
    pub r#for: Option<String>,
    /// Only Warning events
    #[arg(long)]
    pub warning_only: bool,
    /// Server-side limit
    #[arg(long, value_name = "N")]
    pub limit: Option<u32>,
    /// Watch for new events (streams NDJSON)
    #[arg(short = 'w', long)]
    pub watch: bool,
    /// Watch only new events (suppress the initial list)
    #[arg(long = "watch-only")]
    pub watch_only: bool,
    /// Include `{type,seq,ts,object}` envelopes in watch output
    #[arg(long = "output-watch-events")]
    pub output_watch_events: bool,
}

#[derive(Debug, Clone, Subcommand)]
pub enum TopCommand {
    /// Node resource usage
    #[command(visible_alias = "nodes")]
    Node { name: Option<String> },
    /// Pod resource usage
    #[command(visible_alias = "pods")]
    Pod { name: Option<String> },
}

#[derive(Debug, Clone, Subcommand)]
pub enum AuthCommand {
    /// Check whether the current user can perform an action
    #[command(name = "can-i", alias = "can_i")]
    CanI {
        verb: String,
        resource: String,
        name: Option<String>,
        /// Subresource (or use resource/subresource)
        #[arg(long)]
        subresource: Option<String>,
        /// API group filter
        #[arg(long = "group")]
        group: Option<String>,
    },
}

#[derive(Debug, Clone, Args)]
pub struct ApiResourcesArgs {
    /// Only namespaced resources
    #[arg(long)]
    pub namespaced: bool,
    /// Only cluster-scoped resources
    #[arg(long)]
    pub cluster_scoped: bool,
    /// Filter by supported verb
    #[arg(long, value_name = "VERB")]
    pub verbs: Option<String>,
    /// Filter by API group
    #[arg(long = "api-group", value_name = "GROUP")]
    pub api_group: Option<String>,
    /// Search substring in kind/plural/group/short names
    #[arg(long, value_name = "TEXT")]
    pub search: Option<String>,
}

#[derive(Debug, Clone, Args)]
pub struct ExplainArgs {
    /// Resource kind/plural/short name
    pub resource: String,
}

#[derive(Debug, Clone, Args)]
pub struct DiagnoseArgs {
    /// Resource kind or resource/name
    pub resource: String,
    /// Resource name when not using kind/name
    pub name: Option<String>,
}

#[derive(Debug, Clone, Args)]
pub struct SchemaArgs {
    /// Print JSON schema (default)
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Clone, Args)]
pub struct CompletionArgs {
    pub shell: clap_complete::Shell,
}

#[derive(Debug, Clone, Args)]
pub struct McpArgs {
    /// Read-only mode (hides write/plan/approval tools)
    #[arg(long)]
    pub read_only: bool,
    /// Transport: stdio (default) or loopback http
    #[arg(long, default_value = "stdio", value_name = "TRANSPORT")]
    pub transport: String,
    /// Bind address for loopback HTTP transport
    #[arg(long, default_value = "127.0.0.1:38471", value_name = "ADDR")]
    pub bind: String,
    /// Token file for loopback HTTP transport (defaults under state dir)
    #[arg(long, value_name = "PATH")]
    pub token_file: Option<PathBuf>,
}

#[derive(Debug, Clone, Subcommand)]
pub enum AgentCommand {
    /// Register MCP server and skills with an agent
    Install(AgentInstallArgs),
    /// Remove MCP server registration and skills from an agent
    Uninstall(AgentInstallArgs),
    /// Inspect integration status
    Status(AgentInstallArgs),
}

#[derive(Debug, Clone, Args)]
pub struct AgentInstallArgs {
    /// Target agent: claude, codex or dsh
    pub agent: String,
    /// DSH profile (for dsh only)
    #[arg(long)]
    pub profile: Option<String>,
    /// Apply changes (default is dry-run)
    #[arg(long)]
    pub apply: bool,
    /// Overwrite conflicting owned files
    #[arg(long)]
    pub force: bool,
    /// Print JSON report
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Clone, Args)]
pub struct TuiArgs {
    /// Read-only mode (TUI is always read-only)
    #[arg(long)]
    pub read_only: bool,
}

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    match commands::run(cli).await {
        Ok(code) => ExitCode::from(code.clamp(0, 255) as u8),
        Err(err) => {
            eprintln!("Error: {err}");
            if let Some(reason) = structured_reason(&err) {
                eprintln!("reason: {reason}");
            }
            ExitCode::from(err.exit_code().clamp(0, 255) as u8)
        }
    }
}

fn structured_reason(err: &CoreError) -> Option<String> {
    Some(err.reason())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::format::{OutputFormat, parse_output};

    #[test]
    fn quick_start_wide_example_parses() {
        let cli = Cli::try_parse_from(["freelens", "get", "pods", "-n", "shop", "-o", "wide"])
            .expect("parse quick-start example");
        let Command::Get(args) = cli.command else {
            panic!("expected get command");
        };
        assert_eq!(args.resource, "pods");
        assert_eq!(cli.namespace.as_deref(), Some("shop"));
        assert_eq!(
            parse_output(cli.output.as_deref(), OutputFormat::Table).expect("parse output format"),
            OutputFormat::Wide
        );
    }
}
