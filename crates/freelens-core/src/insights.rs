//! Read-only insights: GitOps status, Gateway API, security posture, cloud metadata and cost estimates.

use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::catalog::ResourceCatalog;
use crate::error::{CoreError, Result};
use crate::metrics::parse_quantity;
use crate::plan::{ChangeRequest, PatchType};
use crate::resources::{ResourceQuery, list_resources};
use crate::session::Session;

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct GitOpsApp {
    pub engine: String,
    pub kind: String,
    pub namespace: String,
    pub name: String,
    pub health: String,
    pub sync: Option<String>,
    pub message: Option<String>,
    pub revision: Option<String>,
    pub suspended: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct GitOpsTotals {
    pub total: usize,
    pub healthy: usize,
    pub degraded: usize,
    pub progressing: usize,
    pub suspended: usize,
    pub unknown: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct GitOpsStatus {
    pub flux_available: bool,
    pub argo_available: bool,
    pub apps: Vec<GitOpsApp>,
    pub totals: GitOpsTotals,
    pub sources: Vec<String>,
    pub warnings: Vec<String>,
}

fn meta_str(value: &Value, key: &str) -> Option<String> {
    value
        .get("metadata")
        .and_then(|m| m.get(key))
        .and_then(Value::as_str)
        .map(str::to_string)
}

fn condition_status<'a>(
    value: &'a Value,
    condition_type: &str,
) -> Option<(&'a str, Option<&'a str>, Option<&'a str>)> {
    let conditions = value
        .get("status")
        .and_then(|s| s.get("conditions"))
        .and_then(Value::as_array)?;
    for condition in conditions {
        if condition.get("type").and_then(Value::as_str) == Some(condition_type) {
            return Some((
                condition
                    .get("status")
                    .and_then(Value::as_str)
                    .unwrap_or(""),
                condition.get("reason").and_then(Value::as_str),
                condition.get("message").and_then(Value::as_str),
            ));
        }
    }
    None
}

/// Parse a Flux Kustomization or HelmRelease object into a GitOps app row.
pub fn parse_flux_app(kind: &str, value: &Value) -> GitOpsApp {
    let suspended = value
        .get("spec")
        .and_then(|s| s.get("suspend"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let ready = condition_status(value, "Ready");
    let health = if suspended {
        "Suspended".to_string()
    } else {
        match ready.map(|(status, _, _)| status) {
            Some("True") => "Healthy".to_string(),
            Some("False") => "Degraded".to_string(),
            Some("Unknown") => "Progressing".to_string(),
            _ => "Unknown".to_string(),
        }
    };
    let message = ready.and_then(|(_, _, message)| message.map(str::to_string));
    let revision = value
        .get("status")
        .and_then(|s| {
            s.get("lastAppliedRevision")
                .or_else(|| s.get("lastAttemptedRevision"))
        })
        .and_then(Value::as_str)
        .map(str::to_string);
    GitOpsApp {
        engine: "flux".to_string(),
        kind: kind.to_string(),
        namespace: meta_str(value, "namespace").unwrap_or_else(|| "default".to_string()),
        name: meta_str(value, "name").unwrap_or_default(),
        health,
        sync: None,
        message,
        revision,
        suspended,
    }
}

/// Parse an Argo CD Application object into a GitOps app row.
pub fn parse_argo_app(value: &Value) -> GitOpsApp {
    let sync = value
        .get("status")
        .and_then(|s| s.get("sync"))
        .and_then(|s| s.get("status"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let health = value
        .get("status")
        .and_then(|s| s.get("health"))
        .and_then(|h| h.get("status"))
        .and_then(Value::as_str)
        .unwrap_or("Unknown")
        .to_string();
    let revision = value
        .get("status")
        .and_then(|s| s.get("sync"))
        .and_then(|s| s.get("revision"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let message = value
        .get("status")
        .and_then(|s| s.get("conditions"))
        .and_then(Value::as_array)
        .and_then(|conditions| {
            conditions
                .iter()
                .find(|c| c.get("type").and_then(Value::as_str) == Some("ErrorOccurred"))
                .and_then(|c| c.get("message"))
                .and_then(Value::as_str)
        })
        .map(str::to_string);
    let health = match health.as_str() {
        "Healthy" => "Healthy",
        "Degraded" | "Missing" => "Degraded",
        "Progressing" => "Progressing",
        "Suspended" => "Suspended",
        _ => "Unknown",
    }
    .to_string();
    let suspended = health == "Suspended";
    GitOpsApp {
        engine: "argo".to_string(),
        kind: "Application".to_string(),
        namespace: meta_str(value, "namespace").unwrap_or_else(|| "default".to_string()),
        name: meta_str(value, "name").unwrap_or_default(),
        health,
        sync,
        message,
        revision,
        suspended,
    }
}

async fn list_kind_values(
    session: &Session,
    catalog: &ResourceCatalog,
    plural: &str,
    warnings: &mut Vec<String>,
) -> Result<Vec<Value>> {
    let descriptor = match catalog.resolve(plural) {
        Ok(descriptor) => descriptor,
        Err(_) => return Ok(Vec::new()),
    };
    match list_resources(session, &descriptor, None, &ResourceQuery::default()).await {
        Ok(listed) => listed
            .items()
            .iter()
            .map(serde_json::to_value)
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(CoreError::from),
        Err(CoreError::Kube(kube::Error::Api(status)))
            if status.is_forbidden() || status.code == 403 =>
        {
            warnings.push(format!("cannot list {}: forbidden", descriptor.plural));
            Ok(Vec::new())
        }
        Err(err) => Err(err),
    }
}

/// Summarize Flux and Argo CD applications discovered in the cluster (read-only).
pub async fn gitops_status(session: &Session, catalog: &ResourceCatalog) -> Result<GitOpsStatus> {
    let mut warnings = Vec::new();
    let mut apps = Vec::new();
    let mut sources = Vec::new();
    let mut flux_available = false;
    let mut argo_available = false;

    let flux_kinds = [
        ("Kustomization", "kustomizations"),
        ("HelmRelease", "helmreleases"),
    ];
    for (kind, plural) in flux_kinds {
        let values = list_kind_values(session, catalog, plural, &mut warnings).await?;
        if !values.is_empty() {
            flux_available = true;
            sources.push(format!("flux.io/{kind}"));
        } else if catalog.resolve(plural).is_ok() {
            flux_available = true;
        }
        for value in values {
            apps.push(parse_flux_app(kind, &value));
        }
    }

    let argo_values = list_kind_values(session, catalog, "applications", &mut warnings).await?;
    if catalog.resolve("applications").is_ok() {
        argo_available = true;
        sources.push("argoproj.io/Application".to_string());
    }
    for value in argo_values {
        // Avoid treating unrelated CRDs named applications as Argo CD apps.
        if value
            .get("apiVersion")
            .and_then(Value::as_str)
            .is_some_and(|v| v.starts_with("argoproj.io/"))
        {
            apps.push(parse_argo_app(&value));
        }
    }

    apps.sort_by(|a, b| {
        a.engine
            .cmp(&b.engine)
            .then_with(|| a.namespace.cmp(&b.namespace))
            .then_with(|| a.name.cmp(&b.name))
    });
    let mut totals = GitOpsTotals::default();
    for app in &apps {
        totals.total += 1;
        match app.health.as_str() {
            "Healthy" => totals.healthy += 1,
            "Degraded" => totals.degraded += 1,
            "Progressing" => totals.progressing += 1,
            "Suspended" => totals.suspended += 1,
            _ => totals.unknown += 1,
        }
    }
    Ok(GitOpsStatus {
        flux_available,
        argo_available,
        apps,
        totals,
        sources,
        warnings,
    })
}

// ---------------------------------------------------------------------------
// Gateway API
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct GatewaySummary {
    pub namespace: Option<String>,
    pub name: String,
    pub gateway_class: Option<String>,
    pub addresses: Vec<String>,
    pub accepted: bool,
    pub programmed: bool,
    pub listeners: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct GatewayRoute {
    pub kind: String,
    pub namespace: Option<String>,
    pub name: String,
    pub gateway_refs: Vec<String>,
    pub hostnames: Vec<String>,
    pub accepted: bool,
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct GatewayStatus {
    pub available: bool,
    pub gateways: Vec<GatewaySummary>,
    pub routes: Vec<GatewayRoute>,
    pub warnings: Vec<String>,
}

fn condition_true(value: &Value, condition_type: &str) -> bool {
    condition_status(value, condition_type)
        .map(|(status, _, _)| status == "True")
        .unwrap_or(false)
}

fn condition_state(value: &Value, condition_type: &str) -> String {
    condition_status(value, condition_type)
        .map(|(status, _, _)| status.to_string())
        .unwrap_or_else(|| "Unknown".to_string())
}

pub fn parse_gateway(value: &Value) -> GatewaySummary {
    let addresses = value
        .get("status")
        .and_then(|s| s.get("addresses"))
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|a| a.get("value").and_then(Value::as_str).map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let listeners = value
        .get("spec")
        .and_then(|s| s.get("listeners"))
        .and_then(Value::as_array)
        .map(Vec::len)
        .unwrap_or(0);
    GatewaySummary {
        namespace: meta_str(value, "namespace"),
        name: meta_str(value, "name").unwrap_or_default(),
        gateway_class: value
            .get("spec")
            .and_then(|s| s.get("gatewayClassName"))
            .and_then(Value::as_str)
            .map(str::to_string),
        addresses,
        accepted: condition_true(value, "Accepted"),
        programmed: condition_true(value, "Programmed"),
        listeners,
    }
}

pub fn parse_gateway_route(kind: &str, value: &Value) -> GatewayRoute {
    let gateway_refs = value
        .get("spec")
        .and_then(|s| s.get("parentRefs"))
        .and_then(Value::as_array)
        .map(|refs| {
            refs.iter()
                .filter_map(|r| {
                    let name = r.get("name").and_then(Value::as_str)?;
                    let ns = r
                        .get("namespace")
                        .and_then(Value::as_str)
                        .map(|ns| format!("{ns}/"))
                        .unwrap_or_default();
                    Some(format!("{ns}{name}"))
                })
                .collect()
        })
        .unwrap_or_default();
    let hostnames = value
        .get("spec")
        .and_then(|s| s.get("hostnames"))
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|h| h.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    GatewayRoute {
        kind: kind.to_string(),
        namespace: meta_str(value, "namespace"),
        name: meta_str(value, "name").unwrap_or_default(),
        gateway_refs,
        hostnames,
        accepted: condition_true(value, "Accepted"),
        status: condition_state(value, "Accepted"),
    }
}

/// Summarize Gateway API resources (Gateways and Routes) if the CRDs are installed.
pub async fn gateway_status(session: &Session, catalog: &ResourceCatalog) -> Result<GatewayStatus> {
    let mut warnings = Vec::new();
    let mut gateways = Vec::new();
    let mut routes = Vec::new();
    let mut available = false;

    if catalog.resolve("gateways").is_ok() {
        available = true;
        for value in list_kind_values(session, catalog, "gateways", &mut warnings).await? {
            gateways.push(parse_gateway(&value));
        }
    } else {
        warnings.push("Gateway API CRDs (gateway.networking.k8s.io) are not installed".to_string());
    }
    for (kind, plural) in [
        ("HTTPRoute", "httproutes"),
        ("GRPCRoute", "grpcroutes"),
        ("TCPRoute", "tcproutes"),
        ("UDPRoute", "udproutes"),
        ("TLSRoute", "tlsroutes"),
    ] {
        for value in list_kind_values(session, catalog, plural, &mut warnings).await? {
            routes.push(parse_gateway_route(kind, &value));
        }
    }
    gateways.sort_by(|a, b| {
        a.namespace
            .cmp(&b.namespace)
            .then_with(|| a.name.cmp(&b.name))
    });
    routes.sort_by(|a, b| {
        a.kind
            .cmp(&b.kind)
            .then_with(|| a.namespace.cmp(&b.namespace))
            .then_with(|| a.name.cmp(&b.name))
    });
    Ok(GatewayStatus {
        available,
        gateways,
        routes,
        warnings,
    })
}

// ---------------------------------------------------------------------------
// Security posture + Trivy Operator VulnerabilityReports
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SecurityFinding {
    pub severity: String,
    pub code: String,
    pub resource: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SecuritySummary {
    pub trivy_available: bool,
    pub vulnerability_reports: usize,
    pub critical: u64,
    pub high: u64,
    pub medium: u64,
    pub low: u64,
    pub unknown: u64,
    pub pods_scanned: usize,
    pub privileged_containers: usize,
    pub host_namespace_pods: usize,
    pub latest_tag_containers: usize,
    pub root_containers: usize,
    pub privilege_escalation_allowed: usize,
    pub host_path_mounts: usize,
    pub cluster_admin_bindings: usize,
    pub wildcard_roles: usize,
    pub findings: Vec<SecurityFinding>,
    pub warnings: Vec<String>,
}

fn image_uses_latest(image: &str) -> bool {
    if image.contains('@') {
        return false;
    }
    let last = image.rsplit('/').next().unwrap_or(image);
    match last.rsplit_once(':') {
        Some((_, tag)) => tag == "latest",
        None => true,
    }
}

fn push_count(summary: &mut SecuritySummary, key: &str, value: &Value) {
    let count = value
        .get("report")
        .and_then(|r| r.get("summary"))
        .and_then(|s| s.get(key))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    match key {
        "criticalCount" => summary.critical += count,
        "highCount" => summary.high += count,
        "mediumCount" => summary.medium += count,
        "lowCount" => summary.low += count,
        _ => summary.unknown += count,
    }
}

/// Inspect Trivy Operator vulnerability reports and basic pod security posture.
pub async fn security_summary(
    session: &Session,
    catalog: &ResourceCatalog,
) -> Result<SecuritySummary> {
    let mut summary = SecuritySummary {
        trivy_available: false,
        vulnerability_reports: 0,
        critical: 0,
        high: 0,
        medium: 0,
        low: 0,
        unknown: 0,
        pods_scanned: 0,
        privileged_containers: 0,
        host_namespace_pods: 0,
        latest_tag_containers: 0,
        root_containers: 0,
        privilege_escalation_allowed: 0,
        host_path_mounts: 0,
        cluster_admin_bindings: 0,
        wildcard_roles: 0,
        findings: Vec::new(),
        warnings: Vec::new(),
    };

    if let Ok(descriptor) = catalog.resolve("vulnerabilityreports") {
        summary.trivy_available = true;
        match list_resources(session, &descriptor, None, &ResourceQuery::default()).await {
            Ok(listed) => {
                summary.vulnerability_reports = listed.items().len();
                for item in listed.items() {
                    let value = serde_json::to_value(item)?;
                    for key in [
                        "criticalCount",
                        "highCount",
                        "mediumCount",
                        "lowCount",
                        "unknownCount",
                    ] {
                        push_count(&mut summary, key, &value);
                    }
                    let critical = value
                        .get("report")
                        .and_then(|r| r.get("summary"))
                        .and_then(|s| s.get("criticalCount"))
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                    let high = value
                        .get("report")
                        .and_then(|r| r.get("summary"))
                        .and_then(|s| s.get("highCount"))
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                    if (critical > 0 || high > 0) && summary.findings.len() < 50 {
                        let target = value
                            .get("report")
                            .and_then(|r| r.get("artifact"))
                            .and_then(|a| a.get("repository"))
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        summary.findings.push(SecurityFinding {
                            severity: if critical > 0 {
                                "critical".to_string()
                            } else {
                                "high".to_string()
                            },
                            code: "VulnerabilityReport".to_string(),
                            resource: format!(
                                "{}/{}",
                                meta_str(&value, "namespace").unwrap_or_default(),
                                meta_str(&value, "name").unwrap_or_default()
                            ),
                            message: format!(
                                "{target}: {critical} critical, {high} high vulnerabilities"
                            ),
                        });
                    }
                }
            }
            Err(CoreError::Kube(kube::Error::Api(status)))
                if status.is_forbidden() || status.code == 403 =>
            {
                summary
                    .warnings
                    .push("cannot list VulnerabilityReports: forbidden".to_string());
            }
            Err(err) => return Err(err),
        }
    } else {
        summary
            .warnings
            .push("Trivy Operator CRDs (aquasecurity.github.io) are not installed".to_string());
    }

    if let Ok(descriptor) = catalog.resolve("pods") {
        let listed = list_resources(session, &descriptor, None, &ResourceQuery::default()).await?;
        summary.pods_scanned = listed.items().len();
        for pod in listed.items() {
            let value = serde_json::to_value(pod)?;
            let pod_name = meta_str(&value, "name").unwrap_or_default();
            let namespace = meta_str(&value, "namespace").unwrap_or_default();
            let resource = format!("{namespace}/{pod_name}");
            let spec = value.get("spec").cloned().unwrap_or(Value::Null);
            let host_network = spec
                .get("hostNetwork")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let host_pid = spec
                .get("hostPID")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let host_ipc = spec
                .get("hostIPC")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if host_network || host_pid || host_ipc {
                summary.host_namespace_pods += 1;
                if summary.findings.len() < 50 {
                    summary.findings.push(SecurityFinding {
                        severity: "medium".to_string(),
                        code: "HostNamespace".to_string(),
                        resource: resource.clone(),
                        message: format!(
                            "pod uses host namespaces (network={host_network}, pid={host_pid}, ipc={host_ipc})"
                        ),
                    });
                }
            }
            if let Some(volumes) = spec.get("volumes").and_then(Value::as_array) {
                for volume in volumes {
                    if let Some(host_path) = volume.get("hostPath") {
                        summary.host_path_mounts += 1;
                        if summary.findings.len() < 50 {
                            summary.findings.push(SecurityFinding {
                                severity: "medium".to_string(),
                                code: "HostPath".to_string(),
                                resource: resource.clone(),
                                message: format!(
                                    "volume {} mounts host path {}",
                                    volume.get("name").and_then(Value::as_str).unwrap_or(""),
                                    host_path.get("path").and_then(Value::as_str).unwrap_or("")
                                ),
                            });
                        }
                    }
                }
            }
            let pod_run_as_non_root = spec
                .get("securityContext")
                .and_then(|s| s.get("runAsNonRoot"))
                .and_then(Value::as_bool);
            let pod_run_as_user = spec
                .get("securityContext")
                .and_then(|s| s.get("runAsUser"))
                .and_then(Value::as_i64);
            for field in ["containers", "initContainers"] {
                let Some(containers) = spec.get(field).and_then(Value::as_array) else {
                    continue;
                };
                for container in containers {
                    let name = container.get("name").and_then(Value::as_str).unwrap_or("");
                    let image = container.get("image").and_then(Value::as_str).unwrap_or("");
                    let security_context = container.get("securityContext");
                    let run_as_user = security_context
                        .and_then(|s| s.get("runAsUser"))
                        .and_then(Value::as_i64)
                        .or(pod_run_as_user);
                    let run_as_non_root = security_context
                        .and_then(|s| s.get("runAsNonRoot"))
                        .and_then(Value::as_bool)
                        .or(pod_run_as_non_root);
                    let root = run_as_user == Some(0)
                        || (run_as_non_root == Some(false)
                            && run_as_user.is_none_or(|uid| uid == 0));
                    if root {
                        summary.root_containers += 1;
                        if summary.findings.len() < 50 {
                            summary.findings.push(SecurityFinding {
                                severity: "medium".to_string(),
                                code: "RunsAsRoot".to_string(),
                                resource: resource.clone(),
                                message: format!(
                                    "container {name} explicitly allows running as root"
                                ),
                            });
                        }
                    }
                    let allow_escalation = security_context
                        .and_then(|s| s.get("allowPrivilegeEscalation"))
                        .and_then(Value::as_bool)
                        .unwrap_or(true);
                    if allow_escalation {
                        summary.privilege_escalation_allowed += 1;
                        if summary.findings.len() < 50 && security_context.is_some() {
                            summary.findings.push(SecurityFinding {
                                severity: "medium".to_string(),
                                code: "AllowPrivilegeEscalation".to_string(),
                                resource: resource.clone(),
                                message: format!("container {name} allows privilege escalation"),
                            });
                        }
                    }
                    let privileged = container
                        .get("securityContext")
                        .and_then(|s| s.get("privileged"))
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    if privileged {
                        summary.privileged_containers += 1;
                        if summary.findings.len() < 50 {
                            summary.findings.push(SecurityFinding {
                                severity: "high".to_string(),
                                code: "PrivilegedContainer".to_string(),
                                resource: resource.clone(),
                                message: format!("container {name} is privileged"),
                            });
                        }
                    }
                    if image_uses_latest(image) {
                        summary.latest_tag_containers += 1;
                        if summary.findings.len() < 50 {
                            summary.findings.push(SecurityFinding {
                                severity: "low".to_string(),
                                code: "LatestImageTag".to_string(),
                                resource: resource.clone(),
                                message: format!(
                                    "container {name} uses untagged/latest image {image}"
                                ),
                            });
                        }
                    }
                }
            }
        }
    }

    // RBAC posture: cluster-admin bindings and wildcard roles.
    let mut rbac_seen: BTreeSet<(String, String)> = BTreeSet::new();
    for (plural, is_binding) in [
        ("clusterrolebindings", true),
        ("rolebindings", true),
        ("clusterroles", false),
        ("roles", false),
    ] {
        let Ok(descriptor) = catalog.resolve(plural) else {
            continue;
        };
        let values =
            match list_resources(session, &descriptor, None, &ResourceQuery::default()).await {
                Ok(listed) => listed
                    .items()
                    .iter()
                    .filter_map(|item| serde_json::to_value(item).ok())
                    .collect::<Vec<_>>(),
                Err(CoreError::Kube(kube::Error::Api(status)))
                    if status.is_forbidden() || status.code == 403 =>
                {
                    summary
                        .warnings
                        .push(format!("cannot list {plural}: forbidden"));
                    continue;
                }
                Err(err) => return Err(err),
            };
        for value in values {
            let name = meta_str(&value, "name").unwrap_or_default();
            if is_binding {
                let role_ref = value.get("roleRef");
                let role_name = role_ref
                    .and_then(|r| r.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let role_kind = role_ref
                    .and_then(|r| r.get("kind"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if role_name == "cluster-admin" && role_kind == "ClusterRole" {
                    summary.cluster_admin_bindings += 1;
                    let subjects = value
                        .get("subjects")
                        .and_then(Value::as_array)
                        .map(|subjects| {
                            subjects
                                .iter()
                                .map(|s| {
                                    let kind =
                                        s.get("kind").and_then(Value::as_str).unwrap_or("Subject");
                                    let name = s.get("name").and_then(Value::as_str).unwrap_or("");
                                    format!("{kind}/{name}")
                                })
                                .collect::<Vec<_>>()
                                .join(", ")
                        })
                        .unwrap_or_default();
                    if rbac_seen.insert(("cluster-admin".to_string(), name.clone()))
                        && summary.findings.len() < 50
                    {
                        summary.findings.push(SecurityFinding {
                            severity: "high".to_string(),
                            code: "ClusterAdminBinding".to_string(),
                            resource: format!("{plural}/{name}"),
                            message: format!("binds cluster-admin to {subjects}"),
                        });
                    }
                }
            } else {
                let wildcard =
                    value
                        .get("rules")
                        .and_then(Value::as_array)
                        .map(|rules| {
                            rules.iter().any(|rule| {
                                ["verbs", "resources", "apiGroups"].iter().any(|field| {
                                    rule.get(*field).and_then(Value::as_array).is_some_and(
                                        |values| values.iter().any(|v| v.as_str() == Some("*")),
                                    )
                                })
                            })
                        })
                        .unwrap_or(false);
                if wildcard {
                    summary.wildcard_roles += 1;
                    if rbac_seen.insert((plural.to_string(), name.clone()))
                        && summary.findings.len() < 50
                    {
                        summary.findings.push(SecurityFinding {
                            severity: "medium".to_string(),
                            code: "WildcardRole".to_string(),
                            resource: format!("{plural}/{name}"),
                            message: "role grants wildcard verbs/resources/apiGroups".to_string(),
                        });
                    }
                }
            }
        }
    }
    Ok(summary)
}

// ---------------------------------------------------------------------------
// Cost estimate from resource requests
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct CostOptions {
    pub hours: f64,
    pub cpu_core_hour_price: f64,
    pub memory_gib_hour_price: f64,
}

impl Default for CostOptions {
    fn default() -> Self {
        Self {
            hours: 730.0,
            cpu_core_hour_price: 0.04,
            memory_gib_hour_price: 0.005,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct NamespaceCost {
    pub namespace: String,
    pub pods: usize,
    pub cpu_cores: f64,
    pub memory_gib: f64,
    pub monthly_cost: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct CostEstimate {
    pub hours: f64,
    pub cpu_core_hour_price: f64,
    pub memory_gib_hour_price: f64,
    pub pods: usize,
    pub total_cpu_cores: f64,
    pub total_memory_gib: f64,
    pub total_cost: f64,
    pub namespaces: Vec<NamespaceCost>,
    pub note: String,
    pub warnings: Vec<String>,
}

/// Sum CPU cores and memory bytes requested (falling back to limits) by a pod.
pub fn extract_pod_requests(value: &Value) -> (f64, f64) {
    let mut cpu = 0.0;
    let mut memory = 0.0;
    let Some(spec) = value.get("spec") else {
        return (0.0, 0.0);
    };
    for field in ["containers", "initContainers"] {
        let Some(containers) = spec.get(field).and_then(Value::as_array) else {
            continue;
        };
        for container in containers {
            let resources = container.get("resources");
            let pick = |kind: &str| -> Option<f64> {
                let resources = resources?;
                resources
                    .get("requests")
                    .and_then(|r| r.get(kind))
                    .and_then(Value::as_str)
                    .or_else(|| {
                        resources
                            .get("limits")
                            .and_then(|r| r.get(kind))
                            .and_then(Value::as_str)
                    })
                    .and_then(parse_quantity)
            };
            cpu += pick("cpu").unwrap_or(0.0);
            memory += pick("memory").unwrap_or(0.0);
        }
    }
    (cpu, memory)
}

/// Estimate monthly cost from pod requests (not cloud billing; indicative only).
pub async fn cost_estimate(
    session: &Session,
    catalog: &ResourceCatalog,
    options: &CostOptions,
    namespace: Option<&str>,
) -> Result<CostEstimate> {
    let pods_desc = catalog.resolve("pods")?;
    let listed = list_resources(session, &pods_desc, namespace, &ResourceQuery::default()).await?;
    let mut by_namespace: BTreeMap<String, NamespaceCost> = BTreeMap::new();
    let mut warnings = Vec::new();
    for pod in listed.items() {
        let value = serde_json::to_value(pod)?;
        let ns = meta_str(&value, "namespace").unwrap_or_else(|| "default".to_string());
        let (cpu, memory_bytes) = extract_pod_requests(&value);
        if cpu == 0.0 && memory_bytes == 0.0 {
            warnings.push(format!(
                "pod {ns}/{} has no CPU/memory requests or limits",
                meta_str(&value, "name").unwrap_or_default()
            ));
        }
        let memory_gib = memory_bytes / (1024.0 * 1024.0 * 1024.0);
        let entry = by_namespace.entry(ns.clone()).or_insert(NamespaceCost {
            namespace: ns,
            pods: 0,
            cpu_cores: 0.0,
            memory_gib: 0.0,
            monthly_cost: 0.0,
        });
        entry.pods += 1;
        entry.cpu_cores += cpu;
        entry.memory_gib += memory_gib;
    }
    let mut namespaces: Vec<NamespaceCost> = by_namespace.into_values().collect();
    for entry in &mut namespaces {
        entry.monthly_cost = entry.cpu_cores * options.cpu_core_hour_price * options.hours
            + entry.memory_gib * options.memory_gib_hour_price * options.hours;
    }
    namespaces.sort_by(|a, b| {
        b.monthly_cost
            .partial_cmp(&a.monthly_cost)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let total_cpu_cores = namespaces.iter().map(|n| n.cpu_cores).sum();
    let total_memory_gib = namespaces.iter().map(|n| n.memory_gib).sum();
    let total_cost = namespaces.iter().map(|n| n.monthly_cost).sum();
    let pods = namespaces.iter().map(|n| n.pods).sum();
    Ok(CostEstimate {
        hours: options.hours,
        cpu_core_hour_price: options.cpu_core_hour_price,
        memory_gib_hour_price: options.memory_gib_hour_price,
        pods,
        total_cpu_cores,
        total_memory_gib,
        total_cost,
        namespaces,
        note: "Estimate from declared pod CPU/memory requests (limits fallback) at the supplied prices; it is not a cloud bill and excludes storage, network, idle capacity and discounts.".to_string(),
        warnings,
    })
}

// ---------------------------------------------------------------------------
// GitOps actions (plans only; execute via normal approval flow)
// ---------------------------------------------------------------------------

/// Build a merge-patch change request that asks Flux to reconcile a Kustomization or HelmRelease.
pub fn flux_reconcile_request(
    kind: &str,
    name: &str,
    namespace: &str,
    requested_at: &str,
) -> Result<ChangeRequest> {
    let normalized = match kind.to_ascii_lowercase().as_str() {
        "kustomization" | "kustomizations" | "ks" => "kustomization",
        "helmrelease" | "helmreleases" | "hr" => "helmrelease",
        other => {
            return Err(CoreError::InvalidArgument(format!(
                "unsupported Flux kind {other:?}; expected kustomization or helmrelease"
            )));
        }
    };
    Ok(ChangeRequest::Patch {
        kind: normalized.to_string(),
        name: name.to_string(),
        namespace: Some(namespace.to_string()),
        patch: serde_json::json!({
            "metadata": {
                "annotations": {
                    "reconcile.fluxcd.io/requestedAt": requested_at,
                }
            }
        }),
        patch_type: PatchType::Merge,
    })
}

/// Build a merge-patch change request that triggers an Argo CD Application sync.
pub fn argo_sync_request(name: &str, namespace: &str) -> ChangeRequest {
    ChangeRequest::Patch {
        kind: "application".to_string(),
        name: name.to_string(),
        namespace: Some(namespace.to_string()),
        patch: serde_json::json!({
            "operation": {
                "initiatedBy": {"username": "freelens"},
                "sync": {"revision": "HEAD", "prune": false}
            }
        }),
        patch_type: PatchType::Merge,
    }
}

/// Build a merge-patch change request that refreshes an Argo CD Application (`normal`/`hard`).
pub fn argo_refresh_request(name: &str, namespace: &str, mode: &str) -> Result<ChangeRequest> {
    let mode = match mode.to_ascii_lowercase().as_str() {
        "normal" | "hard" => mode.to_ascii_lowercase(),
        other => {
            return Err(CoreError::InvalidArgument(format!(
                "invalid Argo refresh mode {other:?}; expected normal or hard"
            )));
        }
    };
    Ok(ChangeRequest::Patch {
        kind: "application".to_string(),
        name: name.to_string(),
        namespace: Some(namespace.to_string()),
        patch: serde_json::json!({
            "metadata": {
                "annotations": {
                    "argocd.argoproj.io/refresh": mode,
                }
            }
        }),
        patch_type: PatchType::Merge,
    })
}

// ---------------------------------------------------------------------------
// Cloud discovery (read-only node metadata; no cloud API calls)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct CloudNodeInfo {
    pub name: String,
    pub provider: Option<String>,
    pub provider_id: Option<String>,
    pub region: Option<String>,
    pub zone: Option<String>,
    pub instance_id: Option<String>,
    pub instance_type: Option<String>,
    pub architecture: Option<String>,
    pub os_image: Option<String>,
    pub node_group: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct CloudStatus {
    pub provider: String,
    pub node_count: usize,
    pub nodes: Vec<CloudNodeInfo>,
    pub regions: Vec<String>,
    pub zones: Vec<String>,
    pub warnings: Vec<String>,
}

fn strip_zone_suffix(zone: &str) -> String {
    let mut chars = zone.chars();
    if let Some(last) = chars.next_back()
        && last.is_ascii_alphabetic()
    {
        return chars.as_str().trim_end_matches('-').to_string();
    }
    zone.trim_end_matches('-').to_string()
}

/// Parse a Kubernetes `providerID` into provider, region, zone and instance id.
pub fn parse_provider_id(
    provider_id: &str,
) -> (
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
) {
    let Some((scheme, rest)) = provider_id.split_once("://") else {
        return (None, None, None, None);
    };
    let provider = if scheme.is_empty() {
        None
    } else {
        Some(scheme.to_ascii_lowercase())
    };
    let parts: Vec<&str> = rest.split('/').filter(|p| !p.is_empty()).collect();
    match provider.as_deref() {
        Some("aws") => {
            let zone = parts.first().map(|s| s.to_string());
            let instance = parts.get(1).map(|s| s.to_string());
            let region = zone.as_deref().map(strip_zone_suffix);
            (provider, region, zone, instance)
        }
        Some("gcp") => {
            let zone = parts
                .iter()
                .position(|p| *p == "zones")
                .and_then(|idx| parts.get(idx + 1))
                .map(|s| s.to_string());
            let instance = parts
                .iter()
                .position(|p| *p == "instances")
                .and_then(|idx| parts.get(idx + 1))
                .map(|s| s.to_string())
                .or_else(|| parts.last().map(|s| s.to_string()));
            let region = zone.as_deref().map(strip_zone_suffix);
            (provider, region, zone, instance)
        }
        Some("azure") => {
            let instance = parts.last().map(|s| s.to_string());
            (provider, None, None, instance)
        }
        other => (
            other.map(str::to_string),
            None,
            None,
            parts.last().map(|s| s.to_string()),
        ),
    }
}

fn node_label(value: &Value, keys: &[&str]) -> Option<String> {
    let labels = value
        .get("metadata")
        .and_then(|m| m.get("labels"))
        .and_then(Value::as_object)?;
    keys.iter()
        .find_map(|key| labels.get(*key).and_then(Value::as_str).map(str::to_string))
}

/// Parse one Node object into a cloud metadata row.
pub fn parse_cloud_node(value: &Value) -> CloudNodeInfo {
    let provider_id = value
        .get("spec")
        .and_then(|s| s.get("providerID"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let (provider, parsed_region, parsed_zone, parsed_instance) = provider_id
        .as_deref()
        .map(parse_provider_id)
        .unwrap_or((None, None, None, None));
    let region = node_label(
        value,
        &[
            "topology.kubernetes.io/region",
            "failure-domain.beta.kubernetes.io/region",
        ],
    )
    .or(parsed_region);
    let zone = node_label(
        value,
        &[
            "topology.kubernetes.io/zone",
            "failure-domain.beta.kubernetes.io/zone",
        ],
    )
    .or(parsed_zone);
    let instance_type = node_label(value, &["node.kubernetes.io/instance-type"]);
    let architecture = node_label(value, &["kubernetes.io/arch"]);
    let os_image = node_label(value, &["kubernetes.io/os", "kubernetes.io/os-version"]);
    let node_group = node_label(
        value,
        &[
            "eks.amazonaws.com/nodegroup",
            "cloud.google.com/gke-nodepool",
            "kubernetes.azure.com/agentpool",
        ],
    );
    CloudNodeInfo {
        name: meta_str(value, "name").unwrap_or_default(),
        provider,
        provider_id,
        region,
        zone,
        instance_id: parsed_instance,
        instance_type,
        architecture,
        os_image,
        node_group,
    }
}

/// Summarize node cloud provider metadata (inferred from providerID/labels; no cloud API calls).
pub async fn cloud_status(session: &Session, catalog: &ResourceCatalog) -> Result<CloudStatus> {
    let descriptor = catalog.resolve("nodes")?;
    let listed = list_resources(session, &descriptor, None, &ResourceQuery::default()).await?;
    let mut nodes = Vec::new();
    let mut warnings = Vec::new();
    for node in listed.items() {
        nodes.push(parse_cloud_node(&serde_json::to_value(node)?));
    }
    let providers: BTreeSet<String> = nodes.iter().filter_map(|n| n.provider.clone()).collect();
    let provider = match providers.len() {
        0 => "unknown".to_string(),
        1 => providers
            .iter()
            .next()
            .cloned()
            .unwrap_or_else(|| "unknown".to_string()),
        _ => "mixed".to_string(),
    };
    let regions: BTreeSet<String> = nodes.iter().filter_map(|n| n.region.clone()).collect();
    let zones: BTreeSet<String> = nodes.iter().filter_map(|n| n.zone.clone()).collect();
    if nodes.is_empty() {
        warnings.push("no nodes found".to_string());
    }
    nodes.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(CloudStatus {
        provider,
        node_count: nodes.len(),
        nodes,
        regions: regions.into_iter().collect(),
        zones: zones.into_iter().collect(),
        warnings,
    })
}

/// Collect all discovered GitOps/Gateway-related resource kinds for schema/help.
pub fn insight_resource_kinds() -> Vec<&'static str> {
    vec![
        "kustomizations",
        "helmreleases",
        "applications",
        "gateways",
        "httproutes",
        "vulnerabilityreports",
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_flux_and_argo_apps() {
        let flux = json!({
            "apiVersion": "kustomize.toolkit.fluxcd.io/v1",
            "kind": "Kustomization",
            "metadata": {"name": "apps", "namespace": "flux-system"},
            "spec": {"suspend": false},
            "status": {
                "lastAppliedRevision": "main@sha1:abc",
                "conditions": [{"type": "Ready", "status": "True", "reason": "ReconciliationSucceeded", "message": "ok"}]
            }
        });
        let app = parse_flux_app("Kustomization", &flux);
        assert_eq!(app.engine, "flux");
        assert_eq!(app.health, "Healthy");
        assert_eq!(app.revision.as_deref(), Some("main@sha1:abc"));

        let argo = json!({
            "apiVersion": "argoproj.io/v1alpha1",
            "kind": "Application",
            "metadata": {"name": "shop", "namespace": "argocd"},
            "status": {
                "sync": {"status": "OutOfSync", "revision": "deadbeef"},
                "health": {"status": "Degraded"}
            }
        });
        let app = parse_argo_app(&argo);
        assert_eq!(app.engine, "argo");
        assert_eq!(app.health, "Degraded");
        assert_eq!(app.sync.as_deref(), Some("OutOfSync"));
        assert_eq!(app.revision.as_deref(), Some("deadbeef"));
    }

    #[test]
    fn parses_gateway_and_route() {
        let gateway = json!({
            "metadata": {"name": "gw", "namespace": "shop"},
            "spec": {"gatewayClassName": "nginx", "listeners": [{"name": "http"}, {"name": "https"}]},
            "status": {
                "addresses": [{"value": "10.0.0.10"}],
                "conditions": [
                    {"type": "Accepted", "status": "True"},
                    {"type": "Programmed", "status": "True"}
                ]
            }
        });
        let summary = parse_gateway(&gateway);
        assert_eq!(summary.name, "gw");
        assert_eq!(summary.listeners, 2);
        assert!(summary.accepted && summary.programmed);
        assert_eq!(summary.addresses, vec!["10.0.0.10".to_string()]);

        let route = json!({
            "metadata": {"name": "web-route", "namespace": "shop"},
            "spec": {
                "parentRefs": [{"name": "gw", "namespace": "shop"}],
                "hostnames": ["shop.example.com"]
            },
            "status": {"conditions": [{"type": "Accepted", "status": "False"}]}
        });
        let summary = parse_gateway_route("HTTPRoute", &route);
        assert!(!summary.accepted);
        assert_eq!(summary.gateway_refs, vec!["shop/gw".to_string()]);
        assert_eq!(summary.status, "False");
    }

    #[test]
    fn detects_latest_image_tags() {
        assert!(image_uses_latest("nginx"));
        assert!(image_uses_latest("nginx:latest"));
        assert!(image_uses_latest("registry.local:5000/team/app"));
        assert!(!image_uses_latest("nginx:1.27"));
        assert!(!image_uses_latest("nginx@sha256:abcd"));
        assert!(!image_uses_latest("registry.local:5000/team/app:1.0"));
    }

    #[test]
    fn sums_pod_requests_with_limit_fallback() {
        let pod = json!({
            "metadata": {"name": "p", "namespace": "shop"},
            "spec": {"containers": [
                {"name": "a", "resources": {"requests": {"cpu": "250m", "memory": "128Mi"}}},
                {"name": "b", "resources": {"limits": {"cpu": "1", "memory": "1Gi"}}},
                {"name": "c", "resources": {}}
            ]}
        });
        let (cpu, memory) = extract_pod_requests(&pod);
        assert!((cpu - 1.25).abs() < 1e-9);
        assert!((memory - (128.0 * 1024.0 * 1024.0 + 1024.0 * 1024.0 * 1024.0)).abs() < 1.0);
    }

    #[test]
    fn insight_kinds_are_listed() {
        assert!(insight_resource_kinds().contains(&"gateways"));
    }

    #[test]
    fn builds_gitops_action_requests() {
        let flux = flux_reconcile_request(
            "Kustomization",
            "apps",
            "flux-system",
            "2026-12-20T00:00:00Z",
        )
        .unwrap();
        match flux {
            ChangeRequest::Patch {
                kind,
                name,
                namespace,
                patch,
                patch_type,
            } => {
                assert_eq!(kind, "kustomization");
                assert_eq!(name, "apps");
                assert_eq!(namespace.as_deref(), Some("flux-system"));
                assert_eq!(patch_type, PatchType::Merge);
                assert_eq!(
                    patch["metadata"]["annotations"]["reconcile.fluxcd.io/requestedAt"],
                    "2026-12-20T00:00:00Z"
                );
            }
            other => panic!("unexpected request {other:?}"),
        }
        assert!(flux_reconcile_request("unknown", "x", "ns", "t").is_err());
        let argo = argo_sync_request("shop", "argocd");
        match argo {
            ChangeRequest::Patch { patch, .. } => {
                assert_eq!(patch["operation"]["sync"]["revision"], "HEAD")
            }
            other => panic!("unexpected request {other:?}"),
        }
        let refresh = argo_refresh_request("shop", "argocd", "hard").unwrap();
        match refresh {
            ChangeRequest::Patch { patch, .. } => assert_eq!(
                patch["metadata"]["annotations"]["argocd.argoproj.io/refresh"],
                "hard"
            ),
            other => panic!("unexpected request {other:?}"),
        }
        assert!(argo_refresh_request("shop", "argocd", "bad").is_err());
    }

    #[test]
    fn parses_cloud_nodes_and_provider_ids() {
        let (provider, region, zone, instance) =
            parse_provider_id("aws:///us-east-1a/i-0123456789abcdef0");
        assert_eq!(provider.as_deref(), Some("aws"));
        assert_eq!(region.as_deref(), Some("us-east-1"));
        assert_eq!(zone.as_deref(), Some("us-east-1a"));
        assert_eq!(instance.as_deref(), Some("i-0123456789abcdef0"));
        let (provider, region, zone, instance) =
            parse_provider_id("gcp://projects/p/zones/us-central1-a/instances/vm-1");
        assert_eq!(provider.as_deref(), Some("gcp"));
        assert_eq!(region.as_deref(), Some("us-central1"));
        assert_eq!(zone.as_deref(), Some("us-central1-a"));
        assert_eq!(instance.as_deref(), Some("vm-1"));
        let node = parse_cloud_node(&json!({
            "metadata": {"name": "node-1", "labels": {
                "topology.kubernetes.io/region": "eu-west-1",
                "node.kubernetes.io/instance-type": "m5.large",
                "eks.amazonaws.com/nodegroup": "workers"
            }},
            "spec": {"providerID": "aws:///eu-west-1b/i-0abc"}
        }));
        assert_eq!(node.name, "node-1");
        assert_eq!(node.provider.as_deref(), Some("aws"));
        assert_eq!(node.region.as_deref(), Some("eu-west-1"));
        assert_eq!(node.zone.as_deref(), Some("eu-west-1b"));
        assert_eq!(node.instance_type.as_deref(), Some("m5.large"));
        assert_eq!(node.node_group.as_deref(), Some("workers"));
    }
}
