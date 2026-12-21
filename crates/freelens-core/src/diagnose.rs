//! Deterministic workload diagnosis: status, pods, events, logs and findings.

use std::collections::BTreeMap;

use chrono::Utc;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::catalog::ResourceCatalog;
use crate::error::{CoreError, Result};
use crate::events::{EventQuery, events_for_object, list_events};
use crate::logs::{LogOptions, pod_logs, truncate_log_text};
use crate::redact::{redact_for_agent, redact_text};
use crate::resources::{ResourceQuery, get_resource, list_resources, resource_value};
use crate::session::{ClusterIdentity, Session};
use crate::summary::{ResourceSummary, summarize_resource};

/// One prioritized diagnosis finding.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Finding {
    pub severity: String,
    pub code: String,
    pub message: String,
}

/// Result of a workload diagnosis workflow.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Diagnosis {
    pub context: ClusterIdentity,
    pub kind: String,
    pub name: String,
    pub namespace: Option<String>,
    pub target: ResourceSummary,
    pub pods: Vec<ResourceSummary>,
    pub events: Vec<ResourceSummary>,
    pub logs_excerpt: Option<String>,
    pub logs_pod: Option<String>,
    pub findings: Vec<Finding>,
    pub next: Vec<String>,
    pub coverage: BTreeMap<String, bool>,
}

fn label_selector_from_workload(value: &Value) -> Option<String> {
    let selector = value
        .get("spec")
        .and_then(|s| s.get("selector"))
        .and_then(|s| s.get("matchLabels"))
        .and_then(Value::as_object)?;
    if selector.is_empty() {
        return None;
    }
    Some(
        selector
            .iter()
            .filter_map(|(k, v)| v.as_str().map(|v| format!("{k}={v}")))
            .collect::<Vec<_>>()
            .join(","),
    )
}

fn pod_matches_owner(pod: &Value, target: &Value) -> bool {
    let target_name = target
        .get("metadata")
        .and_then(|m| m.get("name"))
        .and_then(Value::as_str);
    let target_uid = target
        .get("metadata")
        .and_then(|m| m.get("uid"))
        .and_then(Value::as_str);
    let owners = pod
        .get("metadata")
        .and_then(|m| m.get("ownerReferences"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    owners.iter().any(|owner| {
        let name_match =
            target_name.is_some_and(|name| owner.get("name").and_then(Value::as_str) == Some(name));
        let uid_match =
            target_uid.is_some_and(|uid| owner.get("uid").and_then(Value::as_str) == Some(uid));
        name_match || uid_match
    })
}

fn condition_findings(value: &Value, findings: &mut Vec<Finding>) {
    let Some(conditions) = value
        .get("status")
        .and_then(|s| s.get("conditions"))
        .and_then(Value::as_array)
    else {
        return;
    };
    for condition in conditions {
        let condition_type = condition.get("type").and_then(Value::as_str).unwrap_or("");
        let status = condition
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("");
        if status == "False" || status == "Unknown" {
            let reason = condition
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or("");
            let message = condition
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("");
            findings.push(Finding {
                severity: if status == "False" { "warning" } else { "info" }.to_string(),
                code: format!("Condition{condition_type}{status}"),
                message: format!(
                    "{condition_type} condition is {status}: {}",
                    [reason, message]
                        .into_iter()
                        .filter(|s| !s.is_empty())
                        .collect::<Vec<_>>()
                        .join(" - ")
                ),
            });
        }
    }
}

/// Diagnose a workload (Pod, Deployment, StatefulSet, DaemonSet, Job, ReplicaSet, CronJob).
pub async fn diagnose_workload(
    session: &Session,
    catalog: &ResourceCatalog,
    kind_query: &str,
    name: &str,
    namespace: Option<&str>,
    all_namespaces: bool,
) -> Result<Diagnosis> {
    let now = Utc::now();
    let descriptor = catalog.resolve(kind_query)?;
    if !descriptor.namespaced && all_namespaces {
        return Err(CoreError::InvalidArgument(
            "--all-namespaces is not valid for cluster-scoped resources".to_string(),
        ));
    }
    let namespace = if descriptor.namespaced {
        session.namespace_for(namespace, false)
    } else {
        None
    };
    let target_object =
        get_resource(session, &descriptor, name, namespace.as_deref(), false).await?;
    let target_value = resource_value(&target_object)?;
    let target = summarize_resource(&target_value, now);

    let mut findings = Vec::new();
    let mut coverage = BTreeMap::new();

    condition_findings(&target_value, &mut findings);

    let kind = descriptor.kind.clone();
    let mut pods: Vec<ResourceSummary> = Vec::new();
    let mut pod_values: Vec<Value> = Vec::new();
    let mut events: Vec<ResourceSummary> = Vec::new();
    let mut logs_excerpt: Option<String> = None;
    let mut logs_pod: Option<String> = None;

    if kind == "Pod" {
        pod_values.push(target_value.clone());
        coverage.insert("pods".to_string(), true);
    } else if descriptor.namespaced
        && let Ok(pods_desc) = catalog.resolve("pods")
    {
        let selector = label_selector_from_workload(&target_value);
        let query = ResourceQuery {
            label_selector: selector,
            ..ResourceQuery::default()
        };
        match list_resources(session, &pods_desc, namespace.as_deref(), &query).await {
            Ok(listed) => {
                for pod in listed.items() {
                    let value = serde_json::to_value(pod)?;
                    if query_label_selector_needs_owner_filter(&target_value, &kind)
                        && !pod_matches_owner(&value, &target_value)
                    {
                        continue;
                    }
                    pod_values.push(value);
                }
                coverage.insert("pods".to_string(), true);
            }
            Err(err) => {
                coverage.insert("pods".to_string(), false);
                findings.push(Finding {
                    severity: "info".to_string(),
                    code: "PodsUnavailable".to_string(),
                    message: format!("could not list pods: {err}"),
                });
            }
        }
    }

    for pod_value in &pod_values {
        let summary = summarize_resource(pod_value, now);
        let pod_name = summary.name.clone();
        if matches!(
            summary.status.as_str(),
            "CrashLoopBackOff"
                | "ImagePullBackOff"
                | "ErrImagePull"
                | "OOMKilled"
                | "Error"
                | "Failed"
                | "Pending"
                | "CreateContainerConfigError"
                | "CreateContainerError"
                | "InvalidImageName"
        ) {
            findings.push(Finding {
                severity: "error".to_string(),
                code: format!("Pod{}", summary.status),
                message: format!("pod {pod_name} is in state {}", summary.status),
            });
        }
        if let Some(status) = pod_value
            .get("status")
            .and_then(|s| s.get("message"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            && summary.status == "Pending"
        {
            findings.push(Finding {
                severity: "warning".to_string(),
                code: "PodPendingMessage".to_string(),
                message: format!("pod {pod_name}: {}", redact_text(status)),
            });
        }
        if let Some(restarts) = summary.restarts
            && restarts >= 3
            && summary.status != "Succeeded"
        {
            findings.push(Finding {
                severity: "warning".to_string(),
                code: "PodHighRestarts".to_string(),
                message: format!("pod {pod_name} has restarted {restarts} times"),
            });
        }
        pods.push(summary);
    }

    // Collect namespace events once, then filter to the target and its pods.
    if descriptor.namespaced {
        match list_events(
            session,
            catalog,
            &EventQuery {
                namespace: namespace.clone(),
                all_namespaces: false,
                field_selector: None,
                warning_only: false,
                limit: Some(300),
            },
        )
        .await
        {
            Ok(all_events) => {
                coverage.insert("events".to_string(), true);
                let target_uid = target_object.metadata.uid.as_deref();
                let mut relevant: Vec<&Value> =
                    events_for_object(&all_events, Some(&kind), name, target_uid);
                for pod in &pod_values {
                    let pod_name = pod
                        .get("metadata")
                        .and_then(|m| m.get("name"))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let pod_uid = pod
                        .get("metadata")
                        .and_then(|m| m.get("uid"))
                        .and_then(Value::as_str);
                    for event in events_for_object(&all_events, Some("Pod"), pod_name, pod_uid) {
                        if !relevant.iter().any(|e| std::ptr::eq(*e, event)) {
                            relevant.push(event);
                        }
                    }
                }
                let mut warning_groups: BTreeMap<String, (usize, String)> = BTreeMap::new();
                for event in relevant.iter().take(50) {
                    let summary = summarize_resource(event, now);
                    if summary.status.eq_ignore_ascii_case("Warning") {
                        let reason = summary.column("reason");
                        let message = summary.column("message");
                        let entry = warning_groups.entry(reason).or_insert((0, message));
                        entry.0 += 1;
                    }
                    events.push(summary);
                }
                for (reason, (count, message)) in warning_groups {
                    findings.push(Finding {
                        severity: "warning".to_string(),
                        code: format!("Event{reason}"),
                        message: format!("{count}x {reason}: {}", redact_text(&message)),
                    });
                }
            }
            Err(err) => {
                coverage.insert("events".to_string(), false);
                findings.push(Finding {
                    severity: "info".to_string(),
                    code: "EventsUnavailable".to_string(),
                    message: format!("could not list events: {err}"),
                });
            }
        }
    }

    // Fetch a bounded log excerpt from the most suspicious pod.
    if let Some((pod_name, _pod_value)) = pod_values
        .iter()
        .filter_map(|pod| {
            let name = pod
                .get("metadata")
                .and_then(|m| m.get("name"))
                .and_then(Value::as_str)?
                .to_string();
            Some((name, pod))
        })
        .max_by_key(|(_, pod)| {
            let summary = summarize_resource(pod, now);
            let failing = if summary.status == "Running" { 0 } else { 1 };
            failing * 10_000 + summary.restarts.unwrap_or(0)
        })
        && let Some(pod_namespace) = namespace.as_deref()
    {
        let logs = pod_logs(
            session,
            pod_namespace,
            &pod_name,
            &LogOptions {
                tail_lines: Some(80),
                ..LogOptions::default()
            },
        )
        .await;
        match logs {
            Ok(text) => {
                coverage.insert("logs".to_string(), true);
                let redacted = redact_text(&text);
                let (excerpt, _, _) = truncate_log_text(&redacted, 4096);
                logs_excerpt = Some(excerpt);
                logs_pod = Some(pod_name.clone());
            }
            Err(err) => {
                coverage.insert("logs".to_string(), false);
                findings.push(Finding {
                    severity: "info".to_string(),
                    code: "LogsUnavailable".to_string(),
                    message: format!("could not fetch logs for pod {pod_name}: {err}"),
                });
            }
        }
    }

    if findings.is_empty() {
        findings.push(Finding {
            severity: "info".to_string(),
            code: "NoIssuesDetected".to_string(),
            message: format!("no obvious problems found for {kind}/{name}"),
        });
    }

    let mut next = Vec::new();
    let qualified = format!("{}/{}", descriptor.plural, name);
    if descriptor.namespaced {
        if let Some(ns) = namespace.as_deref() {
            next.push(format!("freelens describe {qualified} -n {ns}"));
            next.push(format!("freelens events -n {ns} --warning-only"));
            if let Some(pod) = logs_pod.as_deref() {
                next.push(format!("freelens logs pod/{pod} -n {ns} --tail 200"));
            }
        }
    } else {
        next.push(format!("freelens describe {qualified}"));
    }

    Ok(Diagnosis {
        context: session.identity().clone(),
        kind,
        name: name.to_string(),
        namespace,
        target,
        pods,
        events,
        logs_excerpt,
        logs_pod,
        findings,
        next,
        coverage,
    })
}

fn query_label_selector_needs_owner_filter(target_value: &Value, kind: &str) -> bool {
    // Label selectors can match unrelated pods; for ReplicaSet/Job/CronJob owner
    // references are the precise relation. Deployments rely on their selector.
    !matches!(kind, "Deployment" | "StatefulSet" | "DaemonSet")
        && label_selector_from_workload(target_value).is_none()
}

/// Redact a resource for agent output (re-export helper for callers).
pub fn redact_resource(value: &Value, detailed: bool) -> Value {
    redact_for_agent(value, detailed)
}
