//! CLI commands for safe mutations, approvals/audit, remote operations and Helm.

use std::io::{IsTerminal, Read, Write};
use std::time::Duration;

use clap::{Args, Subcommand};
use freelens_core::{
    ActionExecution, ActionPlan, AuditEvent, ChangeRequest, CoreError, ExecOptions, HelmOperation,
    PatchType, PlanApproval, PlanStatus, ResourceCatalog, Session, StatePaths, append_audit,
    approve_plan, attach_interactive, copy_from_pod, copy_to_pod, deny_plan, exec_interactive,
    exec_non_interactive, execute_plan, get_resource, helm, list_plans, load_plan, parse_manifests,
    plan_change, read_audit, start_port_forward, summarize_resource,
};
use serde_json::{Value, json};

use crate::commands::{connect_options, open_plain_session, open_session, parse_target};
use crate::format::{Envelope, OutputFormat, parse_output, print_envelope, render_table};
use crate::{Cli, Command};

// ---------------------------------------------------------------------------
// Arg structs
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Args)]
pub struct ApplyArgs {
    /// Manifest file(s); `-` reads stdin
    #[arg(short = 'f', long = "filename", value_name = "PATH", required = true)]
    pub filenames: Vec<String>,
}

#[derive(Debug, Clone, Args)]
pub struct DeleteArgs {
    /// RESOURCE/NAME or RESOURCE NAME targets
    pub targets: Vec<String>,
    /// Delete objects from manifest file(s)
    #[arg(short = 'f', long = "filename", value_name = "PATH")]
    pub filenames: Vec<String>,
    /// Force delete (grace period 0)
    #[arg(long)]
    pub force: bool,
    /// Grace period in seconds
    #[arg(long = "grace-period", value_name = "SECONDS")]
    pub grace_period: Option<u32>,
    /// Propagation policy: background, foreground or orphan
    #[arg(long, value_name = "POLICY")]
    pub cascade: Option<String>,
}

#[derive(Debug, Clone, Args)]
pub struct ScaleArgs {
    /// Resource type or RESOURCE/NAME
    pub resource: String,
    /// Resource name when resource is given separately
    pub name: Option<String>,
    /// Desired replicas
    #[arg(long, value_name = "N")]
    pub replicas: i32,
}

#[derive(Debug, Clone, Args)]
pub struct PatchArgs {
    /// RESOURCE/NAME or RESOURCE NAME
    pub target: String,
    /// Resource name when target is a type
    pub name: Option<String>,
    /// Patch body (JSON or YAML)
    #[arg(short = 'p', long = "patch", value_name = "PATCH")]
    pub patch: String,
    /// Patch type: merge, strategic or json
    #[arg(long = "type", default_value = "merge")]
    pub patch_type: String,
}

#[derive(Debug, Clone, Args)]
pub struct EditArgs {
    /// RESOURCE/NAME or RESOURCE NAME
    pub target: String,
    pub name: Option<String>,
}

#[derive(Debug, Clone, Args)]
pub struct ApplyPlanArgs {
    pub plan_id: String,
    /// Approval id returned by `freelens approvals approve <plan_id>`
    #[arg(long = "approval-id", value_name = "ID")]
    pub approval_id: String,
}

#[derive(Debug, Clone, Args)]
pub struct CordonArgs {
    pub node: String,
}

#[derive(Debug, Clone, Args)]
pub struct UncordonArgs {
    pub node: String,
}

#[derive(Debug, Clone, Args)]
pub struct TaintArgs {
    pub node: String,
    /// Taint as key=value:effect (effect: NoSchedule|PreferNoSchedule|NoExecute)
    pub taint: String,
}

#[derive(Debug, Clone, Args)]
pub struct DrainArgs {
    pub node: String,
    #[arg(long)]
    pub ignore_daemonsets: bool,
    #[arg(long = "delete-emptydir-data")]
    pub delete_emptydir_data: bool,
    #[arg(long)]
    pub force: bool,
    #[arg(long, value_name = "SECONDS")]
    pub timeout: Option<u64>,
}

#[derive(Debug, Clone, Args)]
pub struct DebugArgs {
    pub pod: String,
    /// Non-default target container
    pub name: Option<String>,
    #[arg(long)]
    pub image: Option<String>,
    /// Target container name inside the pod
    #[arg(long)]
    pub target: Option<String>,
    /// Override the container used to resolve the pod
    #[arg(long = "container")]
    pub container: Option<String>,
    /// Command for the ephemeral container (repeatable)
    #[arg(long = "command", value_name = "ARG")]
    pub command: Vec<String>,
    /// Attach to the ephemeral container after it is created
    #[arg(long)]
    pub attach: bool,
    /// TTY for attach
    #[arg(short = 't', long)]
    pub tty: bool,
}

#[derive(Debug, Clone, Args)]
pub struct ExecArgs {
    /// Pod name or pod/NAME
    pub pod: String,
    #[arg(short = 'c', long)]
    pub container: Option<String>,
    #[arg(short = 'i', long)]
    pub stdin: bool,
    #[arg(short = 't', long)]
    pub tty: bool,
    /// Command timeout seconds for non-interactive exec
    #[arg(long, value_name = "SECONDS")]
    pub timeout: Option<u64>,
    /// Max captured output bytes for non-interactive exec
    #[arg(long, value_name = "BYTES", default_value_t = 1048576)]
    pub max_bytes: usize,
    /// Command and arguments after `--`
    #[arg(last = true, required = true, num_args = 1.., allow_hyphen_values = true)]
    pub command: Vec<String>,
}

#[derive(Debug, Clone, Args)]
pub struct AttachArgs {
    /// Pod name or pod/NAME
    pub pod: String,
    #[arg(short = 'c', long)]
    pub container: Option<String>,
    /// Allocate a TTY
    #[arg(short = 't', long)]
    pub tty: bool,
    #[arg(short = 'i', long)]
    pub stdin: bool,
}

#[derive(Debug, Clone, Args)]
pub struct CpArgs {
    pub source: String,
    pub destination: String,
    #[arg(short = 'c', long)]
    pub container: Option<String>,
}

#[derive(Debug, Clone, Args)]
pub struct PortForwardArgs {
    /// POD/NAME, POD, SERVICE/NAME, DEPLOYMENT/NAME...
    pub target: String,
    /// LOCAL:REMOTE ports, e.g. 8080:80
    pub ports: String,
    /// Bind address for the local listener
    #[arg(long, default_value = "127.0.0.1")]
    pub address: String,
    /// Optional command to run while forwarding; forward stops when it exits
    #[arg(last = true, num_args = 0.., allow_hyphen_values = true)]
    pub command: Vec<String>,
}

#[derive(Debug, Clone, Args)]
pub struct HelmWriteArgs {
    pub release: String,
    pub chart: String,
    #[arg(long)]
    pub version: Option<String>,
    #[arg(long)]
    pub repo: Option<String>,
    #[arg(short = 'f', long = "values", value_name = "FILE")]
    pub values_files: Vec<String>,
    #[arg(long = "set", value_name = "KEY=VALUE")]
    pub set_values: Vec<String>,
    #[arg(long)]
    pub wait: bool,
    #[arg(long = "create-namespace")]
    pub create_namespace: bool,
    #[arg(long = "extra-arg", value_name = "ARG")]
    pub extra_args: Vec<String>,
}

#[derive(Debug, Clone, Subcommand)]
pub enum HelmCommand {
    /// List Helm releases
    List,
    /// Show release history
    History { release: String },
    /// Show release values
    Values {
        release: String,
        #[arg(short = 'a', long = "all-values")]
        all_values: bool,
    },
    /// Show rendered release manifest
    Manifest { release: String },
    /// Install a chart (approval-gated)
    Install(HelmWriteArgs),
    /// Upgrade a release (approval-gated)
    Upgrade(HelmWriteArgs),
    /// Roll back a release (approval-gated)
    Rollback {
        release: String,
        revision: i32,
        #[arg(long)]
        wait: bool,
    },
    /// Uninstall a release (approval-gated)
    Uninstall { release: String },
}

#[derive(Debug, Clone, Subcommand)]
pub enum RolloutCommand {
    /// Restart a Deployment/StatefulSet/DaemonSet
    Restart {
        resource: String,
        name: Option<String>,
    },
    /// Show rollout status for a workload
    Status {
        resource: String,
        name: Option<String>,
    },
}

#[derive(Debug, Clone, Subcommand)]
pub enum ApprovalsCommand {
    /// List plans/approvals
    List {
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// Show one plan with its diff
    Show { plan_id: String },
    /// Approve a pending plan (human action; requires TTY or --yes)
    Approve {
        plan_id: String,
        #[arg(long)]
        yes: bool,
    },
    /// Deny a pending plan
    Deny {
        plan_id: String,
        #[arg(long, value_name = "REASON")]
        reason: Option<String>,
    },
    /// Wait for a plan approval (via bridge daemon when running, else local polling)
    Wait {
        plan_id: String,
        #[arg(long, default_value_t = 60, value_name = "SECONDS")]
        timeout: u64,
    },
}

#[derive(Debug, Clone, Subcommand)]
pub enum AuditCommand {
    /// Show recent audit events
    Tail {
        #[arg(long, default_value_t = 50)]
        limit: usize,
    },
    /// Export all audit events as JSONL
    Export,
}

#[derive(Debug, Clone, Subcommand)]
pub enum PlanCommand {
    Apply(ApplyArgs),
    Delete(DeleteArgs),
    Scale(ScaleArgs),
    Rollout {
        #[command(subcommand)]
        command: RolloutCommand,
    },
    Patch(PatchArgs),
    Cordon(CordonArgs),
    Uncordon(UncordonArgs),
    Taint(TaintArgs),
    Drain(DrainArgs),
    Debug(DebugArgs),
    Helm {
        #[command(subcommand)]
        command: HelmCommand,
    },
}

// ---------------------------------------------------------------------------
// Generic helpers
// ---------------------------------------------------------------------------

fn ensure_writable(cli: &Cli) -> Result<(), CoreError> {
    if cli.read_only {
        return Err(CoreError::Approval(
            "--read-only denies mutating and remote access commands".to_string(),
        ));
    }
    Ok(())
}

fn dry_mode(cli: &Cli, override_mode: Option<&str>) -> Result<String, CoreError> {
    let raw = override_mode
        .map(str::to_string)
        .or_else(|| cli.dry_run.clone())
        .unwrap_or_else(|| "none".to_string());
    match raw.trim().to_ascii_lowercase().as_str() {
        "" | "none" => Ok("none".to_string()),
        "client" => Ok("client".to_string()),
        "server" => Ok("server".to_string()),
        other => Err(CoreError::InvalidArgument(format!(
            "invalid --dry-run mode {other:?}; expected client or server"
        ))),
    }
}

fn read_source(source: &str) -> Result<String, CoreError> {
    if source == "-" {
        let mut buffer = String::new();
        std::io::stdin().read_to_string(&mut buffer)?;
        Ok(buffer)
    } else {
        std::fs::read_to_string(source).map_err(CoreError::Io)
    }
}

fn target_parts(target: &str, name: Option<&str>) -> Result<(String, String), CoreError> {
    parse_target(target, name)
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max_chars).collect();
    out.push_str("\n... [truncated] ...");
    out
}

fn print_plan_text(plan: &ActionPlan) {
    println!("Plan:    {}", plan.plan_id);
    println!("Status:  {:?}", plan.status);
    println!("Risk:    {}", plan.risk.as_str());
    println!("Expires: {}", plan.expires_at);
    println!("Summary: {}", plan.summary);
    if !plan.targets.is_empty() {
        let targets: Vec<String> = plan
            .targets
            .iter()
            .map(|t| {
                format!(
                    "{}/{}",
                    t.kind.to_ascii_lowercase(),
                    t.namespace
                        .as_deref()
                        .map(|ns| format!("{ns}/{}", t.name))
                        .unwrap_or_else(|| t.name.clone())
                )
            })
            .collect();
        println!("Targets: {}", targets.join(", "));
    }
    if !plan.diff.trim().is_empty() {
        println!("\n--- Plan diff ---");
        println!("{}", truncate_chars(&plan.diff, 40000));
    }
    if let Some(dry_run) = &plan.dry_run {
        println!("\n--- Server dry-run result ---");
        if let Ok(text) = serde_json::to_string_pretty(dry_run) {
            println!("{}", truncate_chars(&text, 8000));
        }
    }
}

fn print_plan(cli: &Cli, plan: &ActionPlan, format: OutputFormat) -> Result<(), CoreError> {
    match format {
        OutputFormat::Json | OutputFormat::Yaml => {
            let envelope = Envelope::new(plan, None)?;
            print_envelope(&envelope, format)?;
        }
        _ => print_plan_text(plan),
    }
    let _ = cli;
    Ok(())
}

fn print_approval_required(
    cli: &Cli,
    plan: &ActionPlan,
    format: OutputFormat,
) -> Result<(), CoreError> {
    let how = format!("freelens approvals approve {}", plan.plan_id);
    let then = format!(
        "freelens apply-plan {} --approval-id <approval-id>",
        plan.plan_id
    );
    let data = json!({
        "status": "approval_required",
        "plan_id": plan.plan_id,
        "plan_hash": plan.plan_hash,
        "summary": plan.summary,
        "risk": plan.risk.as_str(),
        "expires_at": plan.expires_at,
        "diff": truncate_chars(&plan.diff, 16000),
        "how_to_approve": how,
        "then": then,
    });
    match format {
        OutputFormat::Json | OutputFormat::Yaml => {
            let envelope = Envelope::new(data, None)?;
            print_envelope(&envelope, format)?;
        }
        _ => {
            print_plan_text(plan);
            if !cli.quiet {
                eprintln!("Approval required. Run: {how}");
                eprintln!("Then apply with the approval id: {then}");
            }
        }
    }
    Ok(())
}

fn print_execution(
    _cli: &Cli,
    plan: &ActionPlan,
    execution: &ActionExecution,
    format: OutputFormat,
) -> Result<(), CoreError> {
    match format {
        OutputFormat::Json | OutputFormat::Yaml => {
            let data = json!({
                "plan_id": plan.plan_id,
                "summary": plan.summary,
                "status": "executed",
                "approval_id": execution.approval_id,
                "result": execution.result,
            });
            let envelope = Envelope::new(data, Some(&plan.context))?;
            print_envelope(&envelope, format)?;
        }
        _ => {
            println!("Applied plan {} ({})", plan.plan_id, plan.summary);
            if !plan.diff.trim().is_empty() {
                println!("\n--- Diff ---\n{}", truncate_chars(&plan.diff, 4000));
            }
            println!("\n--- Result ---");
            let text = serde_json::to_string_pretty(&execution.result)?;
            println!("{}", truncate_chars(&text, 12000));
        }
    }
    Ok(())
}

struct PlanFlowResult {
    exit_code: i32,
    plan: ActionPlan,
    execution: Option<ActionExecution>,
}

async fn plan_flow(
    cli: &Cli,
    session: &Session,
    catalog: &ResourceCatalog,
    request: ChangeRequest,
    client: &str,
    dry_override: Option<&str>,
) -> Result<PlanFlowResult, CoreError> {
    let mode = dry_mode(cli, dry_override)?;
    if mode == "none" {
        ensure_writable(cli)?;
    }
    let format = parse_output(cli.output.as_deref(), OutputFormat::Table)?;
    let paths = StatePaths::default();
    let plan = plan_change(
        session,
        catalog,
        &paths,
        request,
        Some(client.to_string()),
        Some(Duration::from_secs(300)),
        mode == "server",
    )
    .await?;
    if mode != "none" {
        print_plan(cli, &plan, format)?;
        return Ok(PlanFlowResult {
            exit_code: 0,
            plan,
            execution: None,
        });
    }
    let approval = if cli.yes {
        Some(approve_plan(&paths, &plan.plan_id, "cli-yes")?)
    } else if !cli.no_input && std::io::stdin().is_terminal() && std::io::stdout().is_terminal() {
        print_plan(cli, &plan, OutputFormat::Table)?;
        eprint!("Approve and apply this plan? [y/N] ");
        let _ = std::io::stderr().flush();
        let mut answer = String::new();
        let _ = std::io::stdin().read_line(&mut answer);
        let answer = answer.trim().to_ascii_lowercase();
        if answer == "y" || answer == "yes" {
            Some(approve_plan(&paths, &plan.plan_id, "cli-tty")?)
        } else {
            let _ = deny_plan(&paths, &plan.plan_id, "cli-tty", Some("not confirmed"));
            eprintln!("Denied plan {}", plan.plan_id);
            return Ok(PlanFlowResult {
                exit_code: 6,
                plan,
                execution: None,
            });
        }
    } else {
        None
    };
    let Some(approval) = approval else {
        print_approval_required(cli, &plan, format)?;
        return Ok(PlanFlowResult {
            exit_code: 6,
            plan,
            execution: None,
        });
    };
    let execution = execute_plan(
        session,
        catalog,
        &paths,
        &plan.plan_id,
        &approval.approval_id,
        Some(client),
    )
    .await?;
    print_execution(cli, &plan, &execution, format)?;
    Ok(PlanFlowResult {
        exit_code: 0,
        plan,
        execution: Some(execution),
    })
}

fn parse_patch_value(raw: &str) -> Result<Value, CoreError> {
    serde_json::from_str(raw)
        .or_else(|_| serde_yaml_ng::from_str(raw))
        .map_err(|err| CoreError::InvalidArgument(format!("invalid patch: {err}")))
}

fn parse_patch_type(raw: &str) -> Result<PatchType, CoreError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "merge" => Ok(PatchType::Merge),
        "strategic" => Ok(PatchType::Strategic),
        "json" => Ok(PatchType::Json),
        other => Err(CoreError::InvalidArgument(format!(
            "invalid patch type {other:?}; expected merge, strategic or json"
        ))),
    }
}

fn parse_taint_spec(spec: &str) -> Result<(String, Option<String>, String), CoreError> {
    let (body, effect) = spec.rsplit_once(':').ok_or_else(|| {
        CoreError::InvalidArgument(format!(
            "invalid taint {spec:?}; expected key=value:effect or key:effect"
        ))
    })?;
    let (key, value) = match body.split_once('=') {
        Some((key, value)) => (key.to_string(), Some(value.to_string())),
        None => (body.to_string(), None),
    };
    if key.trim().is_empty() {
        return Err(CoreError::InvalidArgument(
            "taint key is required".to_string(),
        ));
    }
    Ok((key, value, effect.to_string()))
}

fn append_direct_audit(
    session: &Session,
    action: &str,
    targets: Vec<String>,
    detail: Option<String>,
) {
    let paths = StatePaths::default();
    let mut event = AuditEvent::new("action_executed");
    event.client = Some("cli".to_string());
    event.context = Some(session.identity().context.clone());
    event.cluster_uid = session.identity().cluster_uid.clone();
    event.principal = session.identity().principal.clone();
    event.action = Some(action.to_string());
    event.targets = targets;
    event.detail = detail;
    let _ = append_audit(&paths, &event);
}

fn parse_pod_ref(
    raw: &str,
    session: &Session,
    namespace: Option<&str>,
) -> Result<(String, String), CoreError> {
    let pod = match raw.split_once('/') {
        Some((kind, name))
            if matches!(kind.to_ascii_lowercase().as_str(), "pod" | "pods" | "po") =>
        {
            name.to_string()
        }
        Some((kind, _)) => {
            return Err(CoreError::InvalidArgument(format!(
                "expected a pod, got resource type {kind:?}"
            )));
        }
        None => raw.to_string(),
    };
    let ns = session
        .namespace_for(namespace, false)
        .ok_or_else(|| CoreError::InvalidArgument("namespace required".to_string()))?;
    Ok((pod, ns))
}

// ---------------------------------------------------------------------------
// Mutating command implementations
// ---------------------------------------------------------------------------

pub async fn run_apply(cli: &Cli, args: ApplyArgs) -> Result<i32, CoreError> {
    ensure_writable(cli)?;
    let (session, catalog) = open_session(cli).await?;
    let mut exit = 0;
    let mut stdin_consumed = false;
    for filename in &args.filenames {
        if filename == "-" && stdin_consumed {
            return Err(CoreError::InvalidArgument(
                "stdin can only be read once".to_string(),
            ));
        }
        if filename == "-" {
            stdin_consumed = true;
        }
        let text = read_source(filename)?;
        let docs = parse_manifests(&text)?;
        if docs.is_empty() {
            return Err(CoreError::InvalidArgument(format!(
                "no manifests found in {filename}"
            )));
        }
        for manifest in docs {
            let result = plan_flow(
                cli,
                &session,
                &catalog,
                ChangeRequest::Apply { manifest },
                "cli",
                None,
            )
            .await?;
            exit = result.exit_code;
            if exit != 0 {
                return Ok(exit);
            }
        }
    }
    Ok(exit)
}

pub async fn run_delete(cli: &Cli, args: DeleteArgs) -> Result<i32, CoreError> {
    ensure_writable(cli)?;
    let (session, catalog) = open_session(cli).await?;
    let mut requests = Vec::new();
    if !args.filenames.is_empty() {
        for filename in &args.filenames {
            let text = read_source(filename)?;
            for manifest in parse_manifests(&text)? {
                let kind = manifest
                    .get("kind")
                    .and_then(Value::as_str)
                    .ok_or_else(|| CoreError::InvalidArgument("manifest missing kind".to_string()))?
                    .to_string();
                let name = manifest
                    .get("metadata")
                    .and_then(|m| m.get("name"))
                    .and_then(Value::as_str)
                    .ok_or_else(|| {
                        CoreError::InvalidArgument("manifest metadata.name required".to_string())
                    })?
                    .to_string();
                let namespace = manifest
                    .get("metadata")
                    .and_then(|m| m.get("namespace"))
                    .and_then(Value::as_str)
                    .map(str::to_string);
                requests.push(ChangeRequest::Delete {
                    kind,
                    name,
                    namespace,
                    force: args.force,
                    grace_period_seconds: args.grace_period,
                    propagation_policy: args.cascade.clone(),
                });
            }
        }
    }
    let mut index = 0;
    let mut targets = Vec::new();
    while index < args.targets.len() {
        let item = &args.targets[index];
        if let Some((resource, name)) = item.split_once('/')
            && !resource.is_empty()
            && !name.is_empty()
        {
            targets.push((resource.to_string(), name.to_string()));
            index += 1;
            continue;
        }
        let name = args.targets.get(index + 1).ok_or_else(|| {
            CoreError::InvalidArgument(format!(
                "target {item:?} must be RESOURCE/NAME or RESOURCE NAME"
            ))
        })?;
        targets.push((item.clone(), name.clone()));
        index += 2;
    }
    for (resource, name) in targets {
        requests.push(ChangeRequest::Delete {
            kind: resource,
            name,
            namespace: cli.namespace.clone(),
            force: args.force,
            grace_period_seconds: args.grace_period,
            propagation_policy: args.cascade.clone(),
        });
    }
    if requests.is_empty() {
        return Err(CoreError::InvalidArgument(
            "delete requires targets or -f".to_string(),
        ));
    }
    for request in requests {
        let result = plan_flow(cli, &session, &catalog, request, "cli", None).await?;
        if result.exit_code != 0 {
            return Ok(result.exit_code);
        }
    }
    Ok(0)
}

pub async fn run_scale(cli: &Cli, args: ScaleArgs) -> Result<i32, CoreError> {
    ensure_writable(cli)?;
    let (session, catalog) = open_session(cli).await?;
    let (kind, name) = target_parts(&args.resource, args.name.as_deref())?;
    let request = ChangeRequest::Scale {
        kind,
        name,
        namespace: cli.namespace.clone(),
        replicas: args.replicas,
    };
    Ok(plan_flow(cli, &session, &catalog, request, "cli", None)
        .await?
        .exit_code)
}

pub async fn run_patch(cli: &Cli, args: PatchArgs) -> Result<i32, CoreError> {
    ensure_writable(cli)?;
    let (session, catalog) = open_session(cli).await?;
    let (kind, name) = target_parts(&args.target, args.name.as_deref())?;
    let patch = parse_patch_value(&args.patch)?;
    let patch_type = parse_patch_type(&args.patch_type)?;
    let request = ChangeRequest::Patch {
        kind,
        name,
        namespace: cli.namespace.clone(),
        patch,
        patch_type,
    };
    Ok(plan_flow(cli, &session, &catalog, request, "cli", None)
        .await?
        .exit_code)
}

pub async fn run_edit(cli: &Cli, args: EditArgs) -> Result<i32, CoreError> {
    ensure_writable(cli)?;
    let (session, catalog) = open_session(cli).await?;
    let (kind_query, name) = target_parts(&args.target, args.name.as_deref())?;
    let descriptor = catalog.resolve(&kind_query)?;
    let namespace = if descriptor.namespaced {
        session.namespace_for(cli.namespace.as_deref(), false)
    } else {
        None
    };
    let object = get_resource(&session, &descriptor, &name, namespace.as_deref(), false).await?;
    let value = serde_json::to_value(&object)?;
    let yaml = serde_yaml_ng::to_string(&value)?;
    let mut temp = tempfile::Builder::new()
        .prefix("freelens-edit-")
        .suffix(".yaml")
        .tempfile()
        .map_err(CoreError::from)?;
    temp.write_all(yaml.as_bytes())?;
    temp.flush()?;
    let editor = std::env::var("VISUAL")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            std::env::var("EDITOR")
                .ok()
                .filter(|s| !s.trim().is_empty())
        })
        .unwrap_or_else(|| "vi".to_string());
    let status = std::process::Command::new(&editor)
        .arg(temp.path())
        .status()
        .map_err(|err| CoreError::Other(format!("could not launch editor {editor:?}: {err}")))?;
    if !status.success() {
        return Err(CoreError::Other(format!(
            "editor exited with status {status}"
        )));
    }
    let edited = std::fs::read_to_string(temp.path())?;
    let manifest: Value = serde_yaml_ng::from_str(&edited)
        .map_err(|err| CoreError::InvalidArgument(format!("edited YAML is invalid: {err}")))?;
    plan_flow(
        cli,
        &session,
        &catalog,
        ChangeRequest::Apply { manifest },
        "cli",
        None,
    )
    .await
    .map(|result| result.exit_code)
}

pub async fn run_cordon(cli: &Cli, args: CordonArgs) -> Result<i32, CoreError> {
    ensure_writable(cli)?;
    let (session, catalog) = open_session(cli).await?;
    let request = ChangeRequest::Cordon {
        node: args.node,
        unschedulable: true,
    };
    Ok(plan_flow(cli, &session, &catalog, request, "cli", None)
        .await?
        .exit_code)
}

pub async fn run_uncordon(cli: &Cli, args: UncordonArgs) -> Result<i32, CoreError> {
    ensure_writable(cli)?;
    let (session, catalog) = open_session(cli).await?;
    let request = ChangeRequest::Cordon {
        node: args.node,
        unschedulable: false,
    };
    Ok(plan_flow(cli, &session, &catalog, request, "cli", None)
        .await?
        .exit_code)
}

pub async fn run_taint(cli: &Cli, args: TaintArgs) -> Result<i32, CoreError> {
    ensure_writable(cli)?;
    let (session, catalog) = open_session(cli).await?;
    let (key, value, effect) = parse_taint_spec(&args.taint)?;
    let request = ChangeRequest::Taint {
        node: args.node,
        key,
        value,
        effect,
    };
    Ok(plan_flow(cli, &session, &catalog, request, "cli", None)
        .await?
        .exit_code)
}

pub async fn run_drain(cli: &Cli, args: DrainArgs) -> Result<i32, CoreError> {
    ensure_writable(cli)?;
    let (session, catalog) = open_session(cli).await?;
    let request = ChangeRequest::Drain {
        node: args.node,
        ignore_daemonsets: args.ignore_daemonsets,
        delete_emptydir_data: args.delete_emptydir_data,
        force: args.force,
        timeout_seconds: args.timeout.or(Some(300)),
    };
    Ok(plan_flow(cli, &session, &catalog, request, "cli", None)
        .await?
        .exit_code)
}

pub async fn run_debug(cli: &Cli, args: DebugArgs) -> Result<i32, CoreError> {
    ensure_writable(cli)?;
    let (session, catalog) = open_session(cli).await?;
    let pod = if let Some(name) = args.name.as_deref() {
        if !matches!(
            args.pod.to_ascii_lowercase().as_str(),
            "pod" | "pods" | "po"
        ) {
            return Err(CoreError::InvalidArgument(format!(
                "debug targets a pod, got {:?}",
                args.pod
            )));
        }
        name.to_string()
    } else {
        match args.pod.split_once('/') {
            Some((kind, name))
                if matches!(kind.to_ascii_lowercase().as_str(), "pod" | "pods" | "po") =>
            {
                name.to_string()
            }
            Some((kind, _)) => {
                return Err(CoreError::InvalidArgument(format!(
                    "debug targets a pod, got {kind:?}"
                )));
            }
            None => args.pod.clone(),
        }
    };
    let request = ChangeRequest::Debug {
        pod,
        namespace: cli.namespace.clone(),
        container_name: None,
        image: args.image.clone(),
        container: args.container.clone(),
        target: args.target.clone(),
        command: if args.command.is_empty() {
            None
        } else {
            Some(args.command.clone())
        },
    };
    let result = plan_flow(cli, &session, &catalog, request, "cli", None).await?;
    if args.attach
        && result.execution.is_some()
        && let ChangeRequest::Debug {
            pod,
            namespace,
            container_name: Some(container_name),
            command,
            ..
        } = &result.plan.request
    {
        let ns = session
            .namespace_for(namespace.as_deref(), false)
            .unwrap_or_else(|| session.default_namespace().to_string());
        let argv = command
            .clone()
            .unwrap_or_else(|| vec!["/bin/sh".to_string()]);
        let code =
            exec_interactive(&session, &ns, pod, Some(container_name), argv, args.tty).await?;
        return Ok(code);
    }
    Ok(result.exit_code)
}

pub async fn run_rollout(cli: &Cli, command: RolloutCommand) -> Result<i32, CoreError> {
    match command {
        RolloutCommand::Restart { resource, name } => {
            ensure_writable(cli)?;
            let (session, catalog) = open_session(cli).await?;
            let (kind, name) = target_parts(&resource, name.as_deref())?;
            let request = ChangeRequest::Restart {
                kind,
                name,
                namespace: cli.namespace.clone(),
            };
            Ok(plan_flow(cli, &session, &catalog, request, "cli", None)
                .await?
                .exit_code)
        }
        RolloutCommand::Status { resource, name } => {
            let (session, catalog) = open_session(cli).await?;
            let (kind, name) = target_parts(&resource, name.as_deref())?;
            let descriptor = catalog.resolve(&kind)?;
            let ns = if descriptor.namespaced {
                session.namespace_for(cli.namespace.as_deref(), false)
            } else {
                None
            };
            let object = get_resource(&session, &descriptor, &name, ns.as_deref(), false).await?;
            let value = serde_json::to_value(&object)?;
            let summary = summarize_resource(&value, chrono::Utc::now());
            let conditions = value
                .get("status")
                .and_then(|s| s.get("conditions"))
                .cloned()
                .unwrap_or_else(|| json!([]));
            let format = parse_output(cli.output.as_deref(), OutputFormat::Table)?;
            match format {
                OutputFormat::Json | OutputFormat::Yaml => {
                    let envelope = Envelope::new(
                        json!({"summary": summary, "conditions": conditions}),
                        Some(session.identity()),
                    )?;
                    print_envelope(&envelope, format)?;
                }
                _ => {
                    println!(
                        "{}/{}: {} (ready {})",
                        descriptor.kind,
                        summary.name,
                        summary.status,
                        summary.ready.clone().unwrap_or_else(|| "-".to_string())
                    );
                    if let Some(items) = conditions.as_array() {
                        for condition in items {
                            println!(
                                "  {}: {} {}",
                                condition.get("type").and_then(Value::as_str).unwrap_or(""),
                                condition
                                    .get("status")
                                    .and_then(Value::as_str)
                                    .unwrap_or(""),
                                condition
                                    .get("message")
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                            );
                        }
                    }
                }
            }
            Ok(0)
        }
    }
}

/// Build a plan for an arbitrary change request and run the standard dry-run/TTY/--yes flow.
/// Used by GitOps/insight actions so they share the same plan/approval/audit guarantees.
pub async fn execute_change_request(
    cli: &Cli,
    request: ChangeRequest,
    client: &str,
) -> Result<i32, CoreError> {
    let (session, catalog) = open_session(cli).await?;
    let result = plan_flow(cli, &session, &catalog, request, client, None).await?;
    Ok(result.exit_code)
}

pub async fn run_apply_plan(cli: &Cli, args: ApplyPlanArgs) -> Result<i32, CoreError> {
    ensure_writable(cli)?;
    let paths = StatePaths::default();
    let bridge_running = freelens_bridge::is_running_default().await;
    let plan: ActionPlan = if bridge_running {
        let data =
            freelens_bridge::request_default("approvals.get", json!({"plan_id": args.plan_id}))
                .await
                .map_err(crate::bridge_cmd::bridge_err)?;
        serde_json::from_value(data)?
    } else {
        load_plan(&paths, &args.plan_id)?
    };
    let format = parse_output(cli.output.as_deref(), OutputFormat::Table)?;
    let execution: ActionExecution = if bridge_running {
        let data = freelens_bridge::request_default(
            "actions.execute",
            json!({
                "plan_id": args.plan_id,
                "approval_id": args.approval_id,
                "client": "cli",
            }),
        )
        .await
        .map_err(crate::bridge_cmd::bridge_err)?;
        serde_json::from_value(data)?
    } else {
        let mut options = connect_options(cli)?;
        options.context = Some(plan.context.context.clone());
        let mut session = Session::connect(&options).await?;
        session.enrich_identity().await;
        let catalog = ResourceCatalog::discover(session.client()).await?;
        execute_plan(
            &session,
            &catalog,
            &paths,
            &args.plan_id,
            &args.approval_id,
            Some("cli"),
        )
        .await?
    };
    print_execution(cli, &plan, &execution, format)?;
    Ok(0)
}

// ---------------------------------------------------------------------------
// Remote operations
// ---------------------------------------------------------------------------

pub async fn run_exec(cli: &Cli, args: ExecArgs) -> Result<i32, CoreError> {
    ensure_writable(cli)?;
    let session = open_plain_session(cli).await?;
    let (pod, namespace) = parse_pod_ref(&args.pod, &session, cli.namespace.as_deref())?;
    let audit_target = format!("pod/{namespace}/{pod}");
    if args.stdin || args.tty {
        let code = exec_interactive(
            &session,
            &namespace,
            &pod,
            args.container.as_deref(),
            args.command.clone(),
            args.tty,
        )
        .await?;
        append_direct_audit(
            &session,
            "exec",
            vec![audit_target],
            Some(format!("interactive exec ({} args)", args.command.len())),
        );
        return Ok(code);
    }
    let options = ExecOptions {
        container: args.container.clone(),
        timeout: Some(Duration::from_secs(args.timeout.unwrap_or(45))),
        max_output_bytes: args.max_bytes,
    };
    let result =
        exec_non_interactive(&session, &namespace, &pod, args.command.clone(), &options).await?;
    append_direct_audit(
        &session,
        "exec",
        vec![audit_target],
        Some(format!(
            "non-interactive exec ({} args, exit {:?})",
            args.command.len(),
            result.exit_code
        )),
    );
    let format = parse_output(cli.output.as_deref(), OutputFormat::Table)?;
    match format {
        OutputFormat::Json | OutputFormat::Yaml => {
            let envelope = Envelope::new(&result, Some(session.identity()))?;
            print_envelope(&envelope, format)?;
        }
        _ => {
            print!("{}", result.stdout);
            eprint!("{}", result.stderr);
            if result.timed_out {
                eprintln!("exec timed out");
                return Ok(1);
            }
            if result.truncated {
                eprintln!(
                    "note: exec output truncated ({} bytes omitted)",
                    result.omitted_bytes
                );
            }
        }
    }
    if result.timed_out {
        return Ok(1);
    }
    Ok(result.exit_code.unwrap_or(1))
}

pub async fn run_attach(cli: &Cli, args: AttachArgs) -> Result<i32, CoreError> {
    ensure_writable(cli)?;
    let session = open_plain_session(cli).await?;
    let (pod, namespace) = parse_pod_ref(&args.pod, &session, cli.namespace.as_deref())?;
    let code = attach_interactive(
        &session,
        &namespace,
        &pod,
        args.container.as_deref(),
        args.tty || args.stdin,
    )
    .await?;
    append_direct_audit(
        &session,
        "attach",
        vec![format!("pod/{namespace}/{pod}")],
        None,
    );
    Ok(code)
}

fn parse_pod_file_spec(spec: &str) -> Result<(Option<String>, String, String), CoreError> {
    let (pod_part, path) = spec.split_once(':').ok_or_else(|| {
        CoreError::InvalidArgument(format!(
            "expected POD:/PATH or NAMESPACE/POD:/PATH, got {spec:?}"
        ))
    })?;
    if path.is_empty() {
        return Err(CoreError::InvalidArgument(
            "remote path cannot be empty".to_string(),
        ));
    }
    let (namespace, pod) = match pod_part.rsplit_once('/') {
        Some((namespace, pod)) if !pod.is_empty() => {
            let namespace = if namespace.is_empty() {
                None
            } else {
                Some(namespace.to_string())
            };
            (namespace, pod.to_string())
        }
        _ => (None, pod_part.to_string()),
    };
    if pod.is_empty() {
        return Err(CoreError::InvalidArgument(
            "pod name is required".to_string(),
        ));
    }
    Ok((namespace, pod, path.to_string()))
}

pub async fn run_cp(cli: &Cli, args: CpArgs) -> Result<i32, CoreError> {
    ensure_writable(cli)?;
    let session = open_plain_session(cli).await?;
    let src_remote = args.source.contains(':');
    let dst_remote = args.destination.contains(':');
    let summary = match (src_remote, dst_remote) {
        (true, false) => {
            let (ns, pod, path) = parse_pod_file_spec(&args.source)?;
            let namespace = session
                .namespace_for(ns.as_deref().or(cli.namespace.as_deref()), false)
                .ok_or_else(|| CoreError::InvalidArgument("namespace required".to_string()))?;
            let summary = copy_from_pod(
                &session,
                &namespace,
                &pod,
                args.container.as_deref(),
                &path,
                std::path::Path::new(&args.destination),
            )
            .await?;
            append_direct_audit(
                &session,
                "cp",
                vec![format!("pod/{namespace}/{pod}")],
                Some("download from pod".to_string()),
            );
            summary
        }
        (false, true) => {
            let (ns, pod, path) = parse_pod_file_spec(&args.destination)?;
            let namespace = session
                .namespace_for(ns.as_deref().or(cli.namespace.as_deref()), false)
                .ok_or_else(|| CoreError::InvalidArgument("namespace required".to_string()))?;
            let summary = copy_to_pod(
                &session,
                &namespace,
                &pod,
                args.container.as_deref(),
                std::path::Path::new(&args.source),
                &path,
            )
            .await?;
            append_direct_audit(
                &session,
                "cp",
                vec![format!("pod/{namespace}/{pod}")],
                Some("upload to pod".to_string()),
            );
            summary
        }
        _ => {
            return Err(CoreError::InvalidArgument(
                "one side of cp must be POD:/PATH".to_string(),
            ));
        }
    };
    let format = parse_output(cli.output.as_deref(), OutputFormat::Table)?;
    match format {
        OutputFormat::Json | OutputFormat::Yaml => {
            let envelope = Envelope::new(
                json!({"status": "copied", "summary": summary}),
                Some(session.identity()),
            )?;
            print_envelope(&envelope, format)?;
        }
        _ => println!("{summary}"),
    }
    Ok(0)
}

pub async fn run_port_forward(cli: &Cli, args: PortForwardArgs) -> Result<i32, CoreError> {
    ensure_writable(cli)?;
    let (session, catalog) = open_session(cli).await?;
    let (resource_query, name) = match args.target.split_once('/') {
        Some((kind, name)) if !kind.is_empty() && !name.is_empty() => {
            (kind.to_string(), name.to_string())
        }
        _ => ("pod".to_string(), args.target.clone()),
    };
    let (local_port, remote_port) = args.ports.split_once(':').ok_or_else(|| {
        CoreError::InvalidArgument(format!(
            "invalid ports {:?}; expected LOCAL:REMOTE",
            args.ports
        ))
    })?;
    let local_port: u16 = local_port
        .parse()
        .map_err(|_| CoreError::InvalidArgument(format!("invalid local port {local_port:?}")))?;
    let remote_port: u16 = remote_port
        .parse()
        .map_err(|_| CoreError::InvalidArgument(format!("invalid remote port {remote_port:?}")))?;
    let handle = start_port_forward(
        &session,
        &catalog,
        &resource_query,
        &name,
        cli.namespace.as_deref(),
        local_port,
        remote_port,
        &args.address,
    )
    .await?;
    eprintln!(
        "Forwarding from {} -> {}/{}:{} (pod {}/{})",
        handle.local_addr,
        resource_query,
        name,
        handle.remote_port,
        handle.pod_namespace,
        handle.pod_name
    );
    append_direct_audit(
        &session,
        "port_forward",
        vec![format!("pod/{}/{}", handle.pod_namespace, handle.pod_name)],
        Some(format!(
            "{} -> {}:{}",
            handle.local_addr, handle.pod_name, handle.remote_port
        )),
    );
    if !args.command.is_empty() {
        let status = tokio::process::Command::new(&args.command[0])
            .args(&args.command[1..])
            .env(
                "FREELENS_PORT_FORWARD_LOCAL_PORT",
                handle.local_addr.port().to_string(),
            )
            .status()
            .await
            .map_err(CoreError::Io)?;
        handle.stop().await;
        return Ok(status.code().unwrap_or(1));
    }
    let _ = tokio::signal::ctrl_c().await;
    eprintln!("Stopping port-forward");
    handle.stop().await;
    Ok(0)
}

// ---------------------------------------------------------------------------
// Helm
// ---------------------------------------------------------------------------

fn helm_namespace(cli: &Cli, session: &Session) -> String {
    session
        .namespace_for(cli.namespace.as_deref(), false)
        .unwrap_or_else(|| session.default_namespace().to_string())
}

fn release_table(releases: &[Value]) -> String {
    let headers: Vec<String> = [
        "NAME",
        "NAMESPACE",
        "REVISION",
        "UPDATED",
        "STATUS",
        "CHART",
        "APP VERSION",
    ]
    .into_iter()
    .map(str::to_string)
    .collect();
    let rows: Vec<Vec<String>> = releases
        .iter()
        .map(|release| {
            let get = |key: &str| {
                release
                    .get(key)
                    .map(|v| match v {
                        Value::String(s) => s.clone(),
                        other => other.to_string(),
                    })
                    .unwrap_or_default()
            };
            vec![
                get("name"),
                get("namespace"),
                get("revision"),
                get("updated"),
                get("status"),
                get("chart"),
                get("app_version"),
            ]
        })
        .collect();
    render_table(&headers, &rows)
}

pub async fn run_helm(cli: &Cli, command: HelmCommand) -> Result<i32, CoreError> {
    match command {
        HelmCommand::List => {
            let session = open_plain_session(cli).await?;
            let releases =
                helm::list_releases(&session, cli.namespace.as_deref(), cli.all_namespaces).await?;
            let format = parse_output(cli.output.as_deref(), OutputFormat::Table)?;
            match format {
                OutputFormat::Json | OutputFormat::Yaml => {
                    let envelope = Envelope::new(&releases, Some(session.identity()))?;
                    print_envelope(&envelope, format)?;
                }
                OutputFormat::Name => {
                    for release in &releases {
                        if let Some(name) = release.get("name").and_then(Value::as_str) {
                            println!("{name}");
                        }
                    }
                }
                _ => print!("{}", release_table(&releases)),
            }
            Ok(0)
        }
        HelmCommand::History { release } => {
            let session = open_plain_session(cli).await?;
            let ns = helm_namespace(cli, &session);
            let history = helm::release_history(&session, &release, &ns).await?;
            let format = parse_output(cli.output.as_deref(), OutputFormat::Table)?;
            match format {
                OutputFormat::Json | OutputFormat::Yaml => {
                    let envelope = Envelope::new(&history, Some(session.identity()))?;
                    print_envelope(&envelope, format)?;
                }
                _ => {
                    let headers: Vec<String> = [
                        "REVISION",
                        "UPDATED",
                        "STATUS",
                        "CHART",
                        "APP VERSION",
                        "DESCRIPTION",
                    ]
                    .into_iter()
                    .map(str::to_string)
                    .collect();
                    let rows: Vec<Vec<String>> = history
                        .iter()
                        .map(|entry| {
                            vec![
                                entry
                                    .get("revision")
                                    .map(Value::to_string)
                                    .unwrap_or_default(),
                                entry
                                    .get("updated")
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .to_string(),
                                entry
                                    .get("status")
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .to_string(),
                                entry
                                    .get("chart")
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .to_string(),
                                entry
                                    .get("app_version")
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .to_string(),
                                entry
                                    .get("description")
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .to_string(),
                            ]
                        })
                        .collect();
                    print!("{}", render_table(&headers, &rows));
                }
            }
            Ok(0)
        }
        HelmCommand::Values {
            release,
            all_values,
        } => {
            let session = open_plain_session(cli).await?;
            let ns = helm_namespace(cli, &session);
            let values = helm::get_values(&session, &release, &ns, all_values).await?;
            let format = parse_output(cli.output.as_deref(), OutputFormat::Table)?;
            match format {
                OutputFormat::Json | OutputFormat::Yaml => {
                    let value: Value = serde_yaml_ng::from_str(&values)
                        .unwrap_or_else(|_| Value::String(values.clone()));
                    let envelope = Envelope::new(value, Some(session.identity()))?;
                    print_envelope(&envelope, format)?;
                }
                _ => print!("{values}"),
            }
            Ok(0)
        }
        HelmCommand::Manifest { release } => {
            let session = open_plain_session(cli).await?;
            let ns = helm_namespace(cli, &session);
            let manifest = helm::get_manifest(&session, &release, &ns).await?;
            let format = parse_output(cli.output.as_deref(), OutputFormat::Table)?;
            match format {
                OutputFormat::Json | OutputFormat::Yaml => {
                    let envelope =
                        Envelope::new(json!({"manifest": manifest}), Some(session.identity()))?;
                    print_envelope(&envelope, format)?;
                }
                _ => print!("{manifest}"),
            }
            Ok(0)
        }
        HelmCommand::Install(args) => {
            run_helm_write(cli, HelmOperation::Install, args, None, false).await
        }
        HelmCommand::Upgrade(args) => {
            run_helm_write(cli, HelmOperation::Upgrade, args, None, false).await
        }
        HelmCommand::Rollback {
            release,
            revision,
            wait,
        } => {
            ensure_writable(cli)?;
            let (session, catalog) = open_session(cli).await?;
            let ns = helm_namespace(cli, &session);
            let request = ChangeRequest::Helm {
                operation: HelmOperation::Rollback,
                release,
                namespace: Some(ns),
                chart: None,
                version: None,
                repo: None,
                values_yaml: None,
                values_files: Vec::new(),
                set_values: Vec::new(),
                revision: Some(revision),
                wait,
                create_namespace: false,
                extra_args: Vec::new(),
            };
            Ok(plan_flow(cli, &session, &catalog, request, "cli", None)
                .await?
                .exit_code)
        }
        HelmCommand::Uninstall { release } => {
            ensure_writable(cli)?;
            let (session, catalog) = open_session(cli).await?;
            let ns = helm_namespace(cli, &session);
            let request = ChangeRequest::Helm {
                operation: HelmOperation::Uninstall,
                release,
                namespace: Some(ns),
                chart: None,
                version: None,
                repo: None,
                values_yaml: None,
                values_files: Vec::new(),
                set_values: Vec::new(),
                revision: None,
                wait: false,
                create_namespace: false,
                extra_args: Vec::new(),
            };
            Ok(plan_flow(cli, &session, &catalog, request, "cli", None)
                .await?
                .exit_code)
        }
    }
}

async fn run_helm_write(
    cli: &Cli,
    operation: HelmOperation,
    args: HelmWriteArgs,
    values_yaml: Option<String>,
    wait_override: bool,
) -> Result<i32, CoreError> {
    ensure_writable(cli)?;
    let (session, catalog) = open_session(cli).await?;
    let ns = helm_namespace(cli, &session);
    let mut values_files = Vec::new();
    let mut inline_yaml = values_yaml;
    for file in &args.values_files {
        if file == "-" {
            let text = read_source("-")?;
            inline_yaml = Some(match inline_yaml {
                Some(existing) => format!("{existing}\n{text}"),
                None => text,
            });
        } else {
            values_files.push(file.clone());
        }
    }
    let request = ChangeRequest::Helm {
        operation,
        release: args.release,
        namespace: Some(ns),
        chart: Some(args.chart),
        version: args.version,
        repo: args.repo,
        values_yaml: inline_yaml,
        values_files,
        set_values: args.set_values,
        revision: None,
        wait: args.wait || wait_override,
        create_namespace: args.create_namespace,
        extra_args: args.extra_args,
    };
    Ok(plan_flow(cli, &session, &catalog, request, "cli", None)
        .await?
        .exit_code)
}

// ---------------------------------------------------------------------------
// Plan alias, approvals and audit
// ---------------------------------------------------------------------------

pub async fn run_plan(cli: &Cli, command: PlanCommand) -> Result<i32, CoreError> {
    let mut cli = cli.clone();
    cli.dry_run = Some("client".to_string());
    match command {
        PlanCommand::Apply(args) => run_apply(&cli, args).await,
        PlanCommand::Delete(args) => run_delete(&cli, args).await,
        PlanCommand::Scale(args) => run_scale(&cli, args).await,
        PlanCommand::Rollout { command } => run_rollout(&cli, command).await,
        PlanCommand::Patch(args) => run_patch(&cli, args).await,
        PlanCommand::Cordon(args) => run_cordon(&cli, args).await,
        PlanCommand::Uncordon(args) => run_uncordon(&cli, args).await,
        PlanCommand::Taint(args) => run_taint(&cli, args).await,
        PlanCommand::Drain(args) => run_drain(&cli, args).await,
        PlanCommand::Debug(args) => run_debug(&cli, args).await,
        PlanCommand::Helm { command } => run_helm(&cli, command).await,
    }
}

pub async fn run_approvals(cli: &Cli, command: ApprovalsCommand) -> Result<i32, CoreError> {
    let paths = StatePaths::default();
    let format = parse_output(cli.output.as_deref(), OutputFormat::Table)?;
    match command {
        ApprovalsCommand::List { limit } => {
            let plans = list_plans(&paths, Some(limit))?;
            match format {
                OutputFormat::Json | OutputFormat::Yaml => {
                    let envelope = Envelope::new(&plans, None)?;
                    print_envelope(&envelope, format)?;
                }
                OutputFormat::Name => {
                    for plan in &plans {
                        println!("{}", plan.plan_id);
                    }
                }
                OutputFormat::Ndjson => {
                    for plan in &plans {
                        println!("{}", serde_json::to_string(plan)?);
                    }
                }
                _ => {
                    let headers: Vec<String> =
                        ["PLAN", "STATUS", "RISK", "ACTION", "SUMMARY", "EXPIRES"]
                            .into_iter()
                            .map(str::to_string)
                            .collect();
                    let rows: Vec<Vec<String>> = plans
                        .iter()
                        .map(|plan| {
                            vec![
                                plan.plan_id.clone(),
                                format!("{:?}", plan.status).to_lowercase(),
                                plan.risk.as_str().to_string(),
                                plan.request.action_name().to_string(),
                                plan.summary.clone(),
                                plan.expires_at.clone(),
                            ]
                        })
                        .collect();
                    print!("{}", render_table(&headers, &rows));
                }
            }
            Ok(0)
        }
        ApprovalsCommand::Show { plan_id } => {
            let plan = load_plan(&paths, &plan_id)?;
            print_plan(cli, &plan, format)?;
            Ok(0)
        }
        ApprovalsCommand::Approve { plan_id, yes } => {
            let plan = load_plan(&paths, &plan_id)?;
            let confirmed = yes
                || cli.yes
                || (std::io::stdin().is_terminal()
                    && std::io::stdout().is_terminal()
                    && !cli.no_input
                    && {
                        print_plan(cli, &plan, OutputFormat::Table)?;
                        eprint!("Approve plan {}? [y/N] ", plan.plan_id);
                        let _ = std::io::stderr().flush();
                        let mut answer = String::new();
                        let _ = std::io::stdin().read_line(&mut answer);
                        matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes")
                    });
            if !confirmed {
                return Err(CoreError::Approval(format!(
                    "approval for plan {plan_id} requires a TTY confirmation or --yes"
                )));
            }
            let decided_by = if yes || cli.yes { "cli-yes" } else { "cli-tty" };
            let approval: PlanApproval = if freelens_bridge::is_running_default().await {
                let data = freelens_bridge::request_default(
                    "approvals.decide",
                    json!({
                        "plan_id": plan_id,
                        "decision": "approve",
                        "decided_by": decided_by,
                    }),
                )
                .await
                .map_err(crate::bridge_cmd::bridge_err)?;
                let approval_value = data.get("approval").cloned().ok_or_else(|| {
                    CoreError::Other("bridge approvals.decide returned no approval".to_string())
                })?;
                serde_json::from_value(approval_value)?
            } else {
                approve_plan(&paths, &plan_id, decided_by)?
            };
            match format {
                OutputFormat::Json | OutputFormat::Yaml => {
                    let envelope = Envelope::new(&approval, None)?;
                    print_envelope(&envelope, format)?;
                }
                _ => {
                    println!("Approved plan {plan_id}");
                    println!("approval_id: {}", approval.approval_id);
                    println!("plan_hash:   {}", approval.plan_hash);
                    println!("expires_at:  {}", approval.expires_at);
                    println!(
                        "apply with:  freelens apply-plan {plan_id} --approval-id {}",
                        approval.approval_id
                    );
                }
            }
            Ok(0)
        }
        ApprovalsCommand::Deny { plan_id, reason } => {
            let plan: ActionPlan = if freelens_bridge::is_running_default().await {
                let data = freelens_bridge::request_default(
                    "approvals.decide",
                    json!({
                        "plan_id": plan_id,
                        "decision": "deny",
                        "decided_by": "cli-tty",
                        "reason": reason,
                    }),
                )
                .await
                .map_err(crate::bridge_cmd::bridge_err)?;
                let plan_value = data.get("plan").cloned().ok_or_else(|| {
                    CoreError::Other("bridge approvals.decide returned no plan".to_string())
                })?;
                serde_json::from_value(plan_value)?
            } else {
                deny_plan(&paths, &plan_id, "cli-tty", reason.as_deref())?
            };
            match format {
                OutputFormat::Json | OutputFormat::Yaml => {
                    let envelope = Envelope::new(&plan, None)?;
                    print_envelope(&envelope, format)?;
                }
                _ => println!("Denied plan {}", plan.plan_id),
            }
            Ok(0)
        }
        ApprovalsCommand::Wait { plan_id, timeout } => {
            let timeout = timeout.clamp(1, 300);
            let plan: ActionPlan = if freelens_bridge::is_running_default().await {
                let data = freelens_bridge::request_with_timeout(
                    &freelens_bridge::default_socket_path(),
                    &freelens_bridge::default_token_path(),
                    "approvals.wait",
                    json!({
                        "plan_id": plan_id,
                        "timeout_seconds": timeout,
                        "poll_ms": 200,
                    }),
                    Duration::from_secs(timeout + 5),
                )
                .await
                .map_err(crate::bridge_cmd::bridge_err)?;
                serde_json::from_value(data)?
            } else {
                let deadline = tokio::time::Instant::now() + Duration::from_secs(timeout);
                loop {
                    let plan = load_plan(&paths, &plan_id)?;
                    if plan.status != PlanStatus::Pending {
                        break plan;
                    }
                    if freelens_core::plan_is_expired(&plan) {
                        return Err(CoreError::Timeout(format!(
                            "approval for plan {plan_id} expired"
                        )));
                    }
                    if tokio::time::Instant::now() >= deadline {
                        return Err(CoreError::Timeout(format!(
                            "approval timed out for plan {plan_id}"
                        )));
                    }
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
            };
            print_plan(cli, &plan, format)?;
            if let Some(approval_id) = plan.approval_id.as_deref()
                && format == OutputFormat::Table
            {
                println!("approval_id: {approval_id}");
                println!(
                    "apply with:  freelens apply-plan {} --approval-id {approval_id}",
                    plan.plan_id
                );
            }
            Ok(match plan.status {
                PlanStatus::Approved | PlanStatus::Executed => 0,
                PlanStatus::Denied => 6,
                _ => 1,
            })
        }
    }
}

pub async fn run_audit(cli: &Cli, command: AuditCommand) -> Result<i32, CoreError> {
    let paths = StatePaths::default();
    let format = parse_output(cli.output.as_deref(), OutputFormat::Table)?;
    match command {
        AuditCommand::Tail { limit } => {
            let events = read_audit(&paths, Some(limit))?;
            match format {
                OutputFormat::Json | OutputFormat::Yaml => {
                    let envelope = Envelope::new(&events, None)?;
                    print_envelope(&envelope, format)?;
                }
                OutputFormat::Ndjson => {
                    for event in &events {
                        println!("{}", serde_json::to_string(event)?);
                    }
                }
                _ => {
                    let headers: Vec<String> =
                        ["TIME", "EVENT", "ACTION", "OUTCOME", "PLAN", "DETAIL"]
                            .into_iter()
                            .map(str::to_string)
                            .collect();
                    let rows: Vec<Vec<String>> = events
                        .iter()
                        .map(|event| {
                            vec![
                                event.ts.clone(),
                                event.event.clone(),
                                event.action.clone().unwrap_or_default(),
                                event.outcome.clone().unwrap_or_default(),
                                event.plan_id.clone().unwrap_or_default(),
                                truncate_chars(event.detail.as_deref().unwrap_or(""), 80),
                            ]
                        })
                        .collect();
                    print!("{}", render_table(&headers, &rows));
                }
            }
            Ok(0)
        }
        AuditCommand::Export => {
            let events = read_audit(&paths, None)?;
            for event in events {
                println!("{}", serde_json::to_string(&event)?);
            }
            Ok(0)
        }
    }
}

// ---------------------------------------------------------------------------
// Dispatch bridge called from commands.rs
// ---------------------------------------------------------------------------

pub async fn dispatch(cli: &Cli, command: Command) -> Option<Result<i32, CoreError>> {
    match command {
        Command::Apply(args) => Some(run_apply(cli, args).await),
        Command::Delete(args) => Some(run_delete(cli, args).await),
        Command::Scale(args) => Some(run_scale(cli, args).await),
        Command::Rollout(command) => Some(run_rollout(cli, command).await),
        Command::Patch(args) => Some(run_patch(cli, args).await),
        Command::Edit(args) => Some(run_edit(cli, args).await),
        Command::Plan(command) => Some(run_plan(cli, command).await),
        Command::ApplyPlan(args) => Some(run_apply_plan(cli, args).await),
        Command::Cordon(args) => Some(run_cordon(cli, args).await),
        Command::Uncordon(args) => Some(run_uncordon(cli, args).await),
        Command::Taint(args) => Some(run_taint(cli, args).await),
        Command::Drain(args) => Some(run_drain(cli, args).await),
        Command::Debug(args) => Some(run_debug(cli, args).await),
        Command::Exec(args) => Some(run_exec(cli, args).await),
        Command::Attach(args) => Some(run_attach(cli, args).await),
        Command::Cp(args) => Some(run_cp(cli, args).await),
        Command::PortForward(args) => Some(run_port_forward(cli, args).await),
        Command::Helm(command) => Some(run_helm(cli, command).await),
        Command::Approvals(command) => Some(run_approvals(cli, command).await),
        Command::Audit(command) => Some(run_audit(cli, command).await),
        _ => None,
    }
}
