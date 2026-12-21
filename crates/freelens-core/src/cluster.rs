//! Cluster-level overview used by `cluster_summary` / `diagnose` and the CLI.

use chrono::Utc;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::catalog::ResourceCatalog;
use crate::error::{CoreError, Result};
use crate::events::{EventQuery, list_events};
use crate::resources::{ResourceQuery, list_resources};
use crate::session::{ClusterIdentity, Session};
use crate::summary::{ResourceSummary, summarize_resource};

/// Compact health summary of the connected cluster.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ClusterSummary {
    pub context: ClusterIdentity,
    pub nodes_total: usize,
    pub nodes_ready: usize,
    pub namespaces: usize,
    pub pods_total: usize,
    pub pods_running: usize,
    pub pods_pending: usize,
    pub pods_failed: usize,
    pub pods_succeeded: usize,
    pub pods_unknown: usize,
    pub warning_events: usize,
    pub degraded_workloads: Vec<ResourceSummary>,
    pub recent_warnings: Vec<ResourceSummary>,
    pub warnings: Vec<String>,
}

fn is_forbidden(err: &CoreError) -> bool {
    matches!(err, CoreError::Kube(kube::Error::Api(status)) if status.is_forbidden() || status.code == 403)
}

fn is_not_found(err: &CoreError) -> bool {
    matches!(err, CoreError::NotFound(_))
        || matches!(err, CoreError::Kube(kube::Error::Api(status)) if status.is_not_found() || status.code == 404)
}

/// Summarize cluster health with read-only list calls, tolerating RBAC gaps.
pub async fn cluster_summary(
    session: &Session,
    catalog: &ResourceCatalog,
) -> Result<ClusterSummary> {
    let now = Utc::now();
    let mut warnings = Vec::new();

    let mut nodes_total = 0;
    let mut nodes_ready = 0;
    if let Ok(nodes) = catalog.resolve("nodes") {
        match list_resources(session, &nodes, None, &ResourceQuery::default()).await {
            Ok(listed) => {
                nodes_total = listed.items().len();
                for node in listed.items() {
                    let value = serde_json::to_value(node)?;
                    let summary = summarize_resource(&value, now);
                    if summary.status == "Ready" {
                        nodes_ready += 1;
                    }
                }
            }
            Err(err) if is_forbidden(&err) || is_not_found(&err) => {
                warnings.push(format!("cannot list nodes: {err}"));
            }
            Err(err) => return Err(err),
        }
    }

    let mut namespaces = 0;
    if let Ok(ns_desc) = catalog.resolve("namespaces") {
        match list_resources(session, &ns_desc, None, &ResourceQuery::default()).await {
            Ok(listed) => namespaces = listed.items().len(),
            Err(err) if is_forbidden(&err) || is_not_found(&err) => {
                warnings.push(format!("cannot list namespaces: {err}"));
            }
            Err(err) => return Err(err),
        }
    }

    let mut pods_total = 0;
    let mut pods_running = 0;
    let mut pods_pending = 0;
    let mut pods_failed = 0;
    let mut pods_succeeded = 0;
    let mut pods_unknown = 0;
    if let Ok(pods_desc) = catalog.resolve("pods") {
        match list_resources(session, &pods_desc, None, &ResourceQuery::default()).await {
            Ok(listed) => {
                pods_total = listed.items().len();
                for pod in listed.items() {
                    let value = serde_json::to_value(pod)?;
                    let phase = value
                        .get("status")
                        .and_then(|s| s.get("phase"))
                        .and_then(Value::as_str)
                        .unwrap_or("Unknown");
                    match phase {
                        "Running" => pods_running += 1,
                        "Pending" => pods_pending += 1,
                        "Failed" => pods_failed += 1,
                        "Succeeded" => pods_succeeded += 1,
                        _ => pods_unknown += 1,
                    }
                }
            }
            Err(err) if is_forbidden(&err) || is_not_found(&err) => {
                warnings.push(format!("cannot list pods: {err}"));
            }
            Err(err) => return Err(err),
        }
    }

    let mut degraded_workloads = Vec::new();
    if let Ok(deployments_desc) = catalog.resolve("deployments")
        && let Ok(listed) =
            list_resources(session, &deployments_desc, None, &ResourceQuery::default()).await
    {
        for deployment in listed.items() {
            let value = serde_json::to_value(deployment)?;
            let summary = summarize_resource(&value, now);
            if summary.status == "Progressing" || summary.status == "NotReady" {
                degraded_workloads.push(summary);
            }
            if degraded_workloads.len() >= 20 {
                break;
            }
        }
    }

    let mut warning_events = 0;
    let mut recent_warnings = Vec::new();
    match list_events(
        session,
        catalog,
        &EventQuery {
            namespace: None,
            all_namespaces: true,
            field_selector: None,
            warning_only: true,
            limit: Some(200),
        },
    )
    .await
    {
        Ok(events) => {
            warning_events = events.len();
            for event in events.iter().take(10) {
                recent_warnings.push(summarize_resource(event, now));
            }
        }
        Err(err) if is_forbidden(&err) || is_not_found(&err) => {
            warnings.push(format!("cannot list events: {err}"));
        }
        Err(err) => return Err(err),
    }

    Ok(ClusterSummary {
        context: session.identity().clone(),
        nodes_total,
        nodes_ready,
        namespaces,
        pods_total,
        pods_running,
        pods_pending,
        pods_failed,
        pods_succeeded,
        pods_unknown,
        warning_events,
        degraded_workloads,
        recent_warnings,
        warnings,
    })
}
