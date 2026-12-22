//! Read-only insights: GitOps status, Gateway API, security, cloud metadata and cost.
//! GitOps actions require approval.

use chrono::Utc;
use clap::{Args, Subcommand};
use freelens_core::{
    CoreError, CostOptions, argo_refresh_request, argo_sync_request, cloud_status, cost_estimate,
    flux_reconcile_request, gateway_status, gitops_status, security_summary,
};

use crate::commands::open_session;
use crate::format::{Envelope, OutputFormat, parse_output, print_envelope, render_table};
use crate::{Cli, Command};

#[derive(Debug, Clone, Subcommand)]
pub enum GitopsCommand {
    /// Show Flux/Argo CD application health and sync status (read-only)
    Status,
    /// Request a Flux reconciliation for a Kustomization/HelmRelease (approval-gated plan)
    Reconcile {
        /// kustomization or helmrelease
        kind: String,
        /// namespace/name (or name with -n/--namespace)
        target: String,
    },
    /// Trigger an Argo CD Application sync (approval-gated plan)
    Sync {
        /// namespace/name (or name with -n/--namespace)
        target: String,
    },
    /// Refresh an Argo CD Application (`normal` or `hard`) (approval-gated plan)
    Refresh {
        target: String,
        #[arg(long, default_value = "normal", value_name = "MODE")]
        mode: String,
    },
}

#[derive(Debug, Clone, Subcommand)]
pub enum CloudCommand {
    /// Show cloud provider metadata inferred from node providerIDs/labels (read-only)
    Status,
}

#[derive(Debug, Clone, Subcommand)]
pub enum GatewayCommand {
    /// Show Gateway API gateways and routes
    Status,
}

#[derive(Debug, Clone, Subcommand)]
pub enum SecurityCommand {
    /// Show Trivy vulnerability totals and pod security posture findings
    Summary,
}

#[derive(Debug, Clone, Args)]
pub struct CostArgs {
    /// Hours per month used for the estimate
    #[arg(long, default_value_t = 730.0)]
    pub hours: f64,
    /// Price per CPU core-hour
    #[arg(long = "cpu-price-hour", default_value_t = 0.04)]
    pub cpu_price_hour: f64,
    /// Price per GiB memory-hour
    #[arg(long = "memory-gib-hour", default_value_t = 0.005)]
    pub memory_price_hour: f64,
}

#[derive(Debug, Clone, Subcommand)]
pub enum CostCommand {
    /// Estimate cost from declared pod CPU/memory requests
    Estimate(CostArgs),
}

pub async fn dispatch(cli: &Cli, command: Command) -> Option<Result<i32, CoreError>> {
    match command {
        Command::Gitops(command) => Some(run_gitops(cli, command).await),
        Command::Gateway(command) => Some(run_gateway(cli, command).await),
        Command::Security(command) => Some(run_security(cli, command).await),
        Command::Cost(command) => Some(run_cost(cli, command).await),
        Command::Cloud(command) => Some(run_cloud(cli, command).await),
        _ => None,
    }
}

fn split_gitops_target(cli: &Cli, target: &str) -> Result<(String, String), CoreError> {
    if let Some((namespace, name)) = target.split_once('/') {
        if namespace.is_empty() || name.is_empty() {
            return Err(CoreError::InvalidArgument(format!(
                "invalid target {target:?}; expected namespace/name"
            )));
        }
        return Ok((namespace.to_string(), name.to_string()));
    }
    let namespace = cli.namespace.clone().ok_or_else(|| {
        CoreError::InvalidArgument(
            "use namespace/name or pass -n/--namespace with the resource name".to_string(),
        )
    })?;
    Ok((namespace, target.to_string()))
}

async fn run_gitops(cli: &Cli, command: GitopsCommand) -> Result<i32, CoreError> {
    match command {
        GitopsCommand::Reconcile { kind, target } => {
            let (namespace, name) = split_gitops_target(cli, &target)?;
            let requested_at = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
            let request = flux_reconcile_request(&kind, &name, &namespace, &requested_at)?;
            crate::mutate::execute_change_request(cli, request, "cli").await
        }
        GitopsCommand::Sync { target } => {
            let (namespace, name) = split_gitops_target(cli, &target)?;
            let request = argo_sync_request(&name, &namespace);
            crate::mutate::execute_change_request(cli, request, "cli").await
        }
        GitopsCommand::Refresh { target, mode } => {
            let (namespace, name) = split_gitops_target(cli, &target)?;
            let request = argo_refresh_request(&name, &namespace, &mode)?;
            crate::mutate::execute_change_request(cli, request, "cli").await
        }
        GitopsCommand::Status => {
            let (session, catalog) = open_session(cli).await?;
            let status = gitops_status(&session, &catalog).await?;
            let format = parse_output(cli.output.as_deref(), OutputFormat::Table)?;
            match format {
                OutputFormat::Json | OutputFormat::Yaml => {
                    let envelope = Envelope::new(&status, Some(session.identity()))?
                        .with_warnings(status.warnings.clone());
                    print_envelope(&envelope, format)?;
                }
                _ => {
                    println!(
                        "Flux: {} | Argo CD: {} | apps: {} (healthy {}, degraded {}, progressing {}, suspended {}, unknown {})",
                        if status.flux_available {
                            "installed"
                        } else {
                            "not found"
                        },
                        if status.argo_available {
                            "installed"
                        } else {
                            "not found"
                        },
                        status.totals.total,
                        status.totals.healthy,
                        status.totals.degraded,
                        status.totals.progressing,
                        status.totals.suspended,
                        status.totals.unknown,
                    );
                    let headers: Vec<String> = [
                        "ENGINE",
                        "KIND",
                        "NAMESPACE",
                        "NAME",
                        "HEALTH",
                        "SYNC",
                        "REVISION",
                        "MESSAGE",
                    ]
                    .into_iter()
                    .map(str::to_string)
                    .collect();
                    let rows: Vec<Vec<String>> = status
                        .apps
                        .iter()
                        .map(|app| {
                            vec![
                                app.engine.clone(),
                                app.kind.clone(),
                                app.namespace.clone(),
                                app.name.clone(),
                                app.health.clone(),
                                app.sync.clone().unwrap_or_default(),
                                app.revision.clone().unwrap_or_default(),
                                app.message.clone().unwrap_or_default(),
                            ]
                        })
                        .collect();
                    print!("{}", render_table(&headers, &rows));
                    for warning in &status.warnings {
                        eprintln!("warning: {warning}");
                    }
                }
            }
            Ok(0)
        }
    }
}

async fn run_gateway(cli: &Cli, command: GatewayCommand) -> Result<i32, CoreError> {
    match command {
        GatewayCommand::Status => {
            let (session, catalog) = open_session(cli).await?;
            let status = gateway_status(&session, &catalog).await?;
            let format = parse_output(cli.output.as_deref(), OutputFormat::Table)?;
            match format {
                OutputFormat::Json | OutputFormat::Yaml => {
                    let envelope = Envelope::new(&status, Some(session.identity()))?
                        .with_warnings(status.warnings.clone());
                    print_envelope(&envelope, format)?;
                }
                _ => {
                    println!(
                        "Gateway API: {} | gateways: {} | routes: {}",
                        if status.available {
                            "installed"
                        } else {
                            "not found"
                        },
                        status.gateways.len(),
                        status.routes.len()
                    );
                    let headers: Vec<String> = [
                        "NAMESPACE",
                        "NAME",
                        "CLASS",
                        "ADDRESSES",
                        "LISTENERS",
                        "ACCEPTED",
                        "PROGRAMMED",
                    ]
                    .into_iter()
                    .map(str::to_string)
                    .collect();
                    let rows: Vec<Vec<String>> = status
                        .gateways
                        .iter()
                        .map(|gw| {
                            vec![
                                gw.namespace.clone().unwrap_or_default(),
                                gw.name.clone(),
                                gw.gateway_class.clone().unwrap_or_default(),
                                gw.addresses.join(","),
                                gw.listeners.to_string(),
                                gw.accepted.to_string(),
                                gw.programmed.to_string(),
                            ]
                        })
                        .collect();
                    print!("{}", render_table(&headers, &rows));
                    if !status.routes.is_empty() {
                        println!("\nRoutes:");
                        let headers: Vec<String> = [
                            "KIND",
                            "NAMESPACE",
                            "NAME",
                            "GATEWAYS",
                            "HOSTNAMES",
                            "ACCEPTED",
                        ]
                        .into_iter()
                        .map(str::to_string)
                        .collect();
                        let rows: Vec<Vec<String>> = status
                            .routes
                            .iter()
                            .map(|route| {
                                vec![
                                    route.kind.clone(),
                                    route.namespace.clone().unwrap_or_default(),
                                    route.name.clone(),
                                    route.gateway_refs.join(","),
                                    route.hostnames.join(","),
                                    route.status.clone(),
                                ]
                            })
                            .collect();
                        print!("{}", render_table(&headers, &rows));
                    }
                    for warning in &status.warnings {
                        eprintln!("warning: {warning}");
                    }
                }
            }
            Ok(0)
        }
    }
}

async fn run_security(cli: &Cli, command: SecurityCommand) -> Result<i32, CoreError> {
    match command {
        SecurityCommand::Summary => {
            let (session, catalog) = open_session(cli).await?;
            let summary = security_summary(&session, &catalog).await?;
            let format = parse_output(cli.output.as_deref(), OutputFormat::Table)?;
            match format {
                OutputFormat::Json | OutputFormat::Yaml => {
                    let envelope = Envelope::new(&summary, Some(session.identity()))?
                        .with_warnings(summary.warnings.clone());
                    print_envelope(&envelope, format)?;
                }
                _ => {
                    println!(
                        "Trivy: {} | reports: {} | critical: {} | high: {} | medium: {} | low: {} | unknown: {}",
                        if summary.trivy_available {
                            "installed"
                        } else {
                            "not found"
                        },
                        summary.vulnerability_reports,
                        summary.critical,
                        summary.high,
                        summary.medium,
                        summary.low,
                        summary.unknown,
                    );
                    println!(
                        "Pods: {} | privileged containers: {} | host-namespace pods: {} | latest/untagged images: {}",
                        summary.pods_scanned,
                        summary.privileged_containers,
                        summary.host_namespace_pods,
                        summary.latest_tag_containers,
                    );
                    println!(
                        "Hardening: root containers: {} | privilege-escalation allowed: {} | hostPath volumes: {} | cluster-admin bindings: {} | wildcard roles: {}",
                        summary.root_containers,
                        summary.privilege_escalation_allowed,
                        summary.host_path_mounts,
                        summary.cluster_admin_bindings,
                        summary.wildcard_roles,
                    );
                    if !summary.findings.is_empty() {
                        println!();
                        let headers: Vec<String> = ["SEVERITY", "CODE", "RESOURCE", "MESSAGE"]
                            .into_iter()
                            .map(str::to_string)
                            .collect();
                        let rows: Vec<Vec<String>> = summary
                            .findings
                            .iter()
                            .take(50)
                            .map(|finding| {
                                vec![
                                    finding.severity.clone(),
                                    finding.code.clone(),
                                    finding.resource.clone(),
                                    finding.message.clone(),
                                ]
                            })
                            .collect();
                        print!("{}", render_table(&headers, &rows));
                    }
                    for warning in &summary.warnings {
                        eprintln!("warning: {warning}");
                    }
                }
            }
            Ok(0)
        }
    }
}

async fn run_cost(cli: &Cli, command: CostCommand) -> Result<i32, CoreError> {
    match command {
        CostCommand::Estimate(args) => {
            let (session, catalog) = open_session(cli).await?;
            let namespace = if cli.all_namespaces {
                None
            } else {
                cli.namespace.clone()
            };
            let options = CostOptions {
                hours: args.hours,
                cpu_core_hour_price: args.cpu_price_hour,
                memory_gib_hour_price: args.memory_price_hour,
            };
            let estimate =
                cost_estimate(&session, &catalog, &options, namespace.as_deref()).await?;
            let format = parse_output(cli.output.as_deref(), OutputFormat::Table)?;
            match format {
                OutputFormat::Json | OutputFormat::Yaml => {
                    let envelope = Envelope::new(&estimate, Some(session.identity()))?
                        .with_warnings(estimate.warnings.clone());
                    print_envelope(&envelope, format)?;
                }
                _ => {
                    println!(
                        "Estimate: {:.2}/month over {:.0}h ({} pods, {:.2} CPU cores, {:.2} GiB memory)",
                        estimate.total_cost,
                        estimate.hours,
                        estimate.pods,
                        estimate.total_cpu_cores,
                        estimate.total_memory_gib
                    );
                    println!("Note: {}", estimate.note);
                    let headers: Vec<String> =
                        ["NAMESPACE", "PODS", "CPU", "MEMORY(GiB)", "COST/MONTH"]
                            .into_iter()
                            .map(str::to_string)
                            .collect();
                    let rows: Vec<Vec<String>> = estimate
                        .namespaces
                        .iter()
                        .map(|ns| {
                            vec![
                                ns.namespace.clone(),
                                ns.pods.to_string(),
                                format!("{:.2}", ns.cpu_cores),
                                format!("{:.2}", ns.memory_gib),
                                format!("{:.2}", ns.monthly_cost),
                            ]
                        })
                        .collect();
                    print!("{}", render_table(&headers, &rows));
                    for warning in estimate.warnings.iter().take(10) {
                        eprintln!("warning: {warning}");
                    }
                }
            }
            Ok(0)
        }
    }
}

async fn run_cloud(cli: &Cli, command: CloudCommand) -> Result<i32, CoreError> {
    match command {
        CloudCommand::Status => {
            let (session, catalog) = open_session(cli).await?;
            let status = cloud_status(&session, &catalog).await?;
            let format = parse_output(cli.output.as_deref(), OutputFormat::Table)?;
            match format {
                OutputFormat::Json | OutputFormat::Yaml => {
                    let envelope = Envelope::new(&status, Some(session.identity()))?
                        .with_warnings(status.warnings.clone());
                    print_envelope(&envelope, format)?;
                }
                _ => {
                    println!(
                        "Cloud provider: {} | nodes: {} | regions: {} | zones: {}",
                        status.provider,
                        status.node_count,
                        status.regions.join(","),
                        status.zones.join(",")
                    );
                    let headers: Vec<String> = [
                        "NODE",
                        "PROVIDER",
                        "REGION",
                        "ZONE",
                        "INSTANCE",
                        "TYPE",
                        "ARCH",
                        "OS",
                        "NODE GROUP",
                    ]
                    .into_iter()
                    .map(str::to_string)
                    .collect();
                    let rows: Vec<Vec<String>> = status
                        .nodes
                        .iter()
                        .map(|node| {
                            vec![
                                node.name.clone(),
                                node.provider.clone().unwrap_or_default(),
                                node.region.clone().unwrap_or_default(),
                                node.zone.clone().unwrap_or_default(),
                                node.instance_id.clone().unwrap_or_default(),
                                node.instance_type.clone().unwrap_or_default(),
                                node.architecture.clone().unwrap_or_default(),
                                node.os_image.clone().unwrap_or_default(),
                                node.node_group.clone().unwrap_or_default(),
                            ]
                        })
                        .collect();
                    print!("{}", render_table(&headers, &rows));
                    for warning in &status.warnings {
                        eprintln!("warning: {warning}");
                    }
                }
            }
            Ok(0)
        }
    }
}
