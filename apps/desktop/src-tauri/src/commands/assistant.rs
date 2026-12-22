//! assistant context: local read-only analysis and a copyable prompt.

use chrono::Utc;
use freelens_core::{
    EventQuery, LogOptions, ResourceCatalog, ResourceDescriptor, ResourceSummary, Session,
    cluster_summary, diagnose_workload, events_for_object, get_resource, list_events, pod_logs,
    redact_for_agent, redact_text, summarize_resource, truncate_log_text,
};
use serde_json::{Value, json};

use crate::commands::{ApiResult, connect, non_empty, util};

const WORKLOAD_KINDS: [&str; 7] = [
    "Pod",
    "Deployment",
    "StatefulSet",
    "DaemonSet",
    "Job",
    "ReplicaSet",
    "CronJob",
];
const MAX_EVENTS: usize = 50;
const MAX_LOG_EXCERPT_BYTES: usize = 4096;

fn is_workload_kind(kind: &str) -> bool {
    WORKLOAD_KINDS.contains(&kind)
}

fn redact_json_strings(value: &mut Value) {
    match value {
        Value::String(text) => {
            let redacted = redact_text(text);
            if redacted != *text {
                *text = redacted;
            }
        }
        Value::Array(items) => {
            for item in items {
                redact_json_strings(item);
            }
        }
        Value::Object(map) => {
            for value in map.values_mut() {
                redact_json_strings(value);
            }
        }
        _ => {}
    }
}

fn container_images(redacted: &Value) -> Vec<String> {
    let mut images = Vec::new();
    let mut collect = |path: &[&str]| {
        let mut current = redacted;
        for segment in path {
            match current.get(*segment) {
                Some(next) => current = next,
                None => return,
            }
        }
        if let Some(containers) = current.as_array() {
            for container in containers {
                let name = container.get("name").and_then(Value::as_str).unwrap_or("");
                let image = container.get("image").and_then(Value::as_str).unwrap_or("");
                if !image.is_empty() {
                    images.push(if name.is_empty() {
                        image.to_string()
                    } else {
                        format!("{name}={image}")
                    });
                }
            }
        }
    };
    collect(&["spec", "containers"]);
    collect(&["spec", "initContainers"]);
    collect(&["spec", "template", "spec", "containers"]);
    collect(&["spec", "template", "spec", "initContainers"]);
    images.truncate(10);
    images
}

#[allow(clippy::too_many_arguments)]
fn collect_facts(
    session: &Session,
    descriptor: &ResourceDescriptor,
    namespace: Option<&str>,
    summary: &ResourceSummary,
    redacted: &Value,
) -> Vec<String> {
    let identity = session.identity();
    let mut facts = Vec::new();
    facts.push(format!(
        "Context: {} (cluster {}, server {})",
        identity.context, identity.cluster, identity.server
    ));
    match namespace {
        Some(namespace) => facts.push(format!("Namespace: {namespace}")),
        None => facts.push("Scope: cluster-wide".to_string()),
    }
    facts.push(format!(
        "Resource: {} (apiVersion {})",
        descriptor.kind, descriptor.api_version
    ));
    facts.push(format!("Status: {}", redact_text(&summary.status)));
    if let Some(ready) = summary.ready.as_deref() {
        facts.push(format!("Ready: {}", redact_text(ready)));
    }
    if let Some(restarts) = summary.restarts {
        facts.push(format!("Restarts: {restarts}"));
    }
    if let Some(created_at) = summary.created_at.as_deref() {
        facts.push(format!("Created: {created_at} (age {})", summary.age));
    }
    if let Some(uid) = summary.uid.as_deref() {
        facts.push(format!("UID: {uid}"));
    }
    if let Some(labels) = redacted
        .pointer("/metadata/labels")
        .and_then(Value::as_object)
        .filter(|labels| !labels.is_empty())
    {
        let mut pairs: Vec<String> = labels
            .iter()
            .take(8)
            .map(|(key, value)| {
                format!(
                    "{key}={}",
                    redact_text(value.as_str().unwrap_or(&value.to_string()))
                )
            })
            .collect();
        pairs.sort();
        facts.push(format!("Labels: {}", pairs.join(", ")));
    }
    if !summary.columns.is_empty() {
        let columns: Vec<String> = summary
            .columns
            .iter()
            .take(12)
            .map(|(key, value)| format!("{key}: {}", redact_text(value)))
            .collect();
        facts.push(format!("Details: {}", columns.join("; ")));
    }
    let images = container_images(redacted);
    if !images.is_empty() {
        facts.push(format!("Images: {}", redact_text(&images.join(", "))));
    }
    facts
}

fn summary_text(summary: &ResourceSummary, namespace: Option<&str>) -> String {
    let mut parts = vec![format!("{} {}", summary.kind, summary.name)];
    if let Some(namespace) = namespace {
        parts.push(format!("namespace={namespace}"));
    }
    parts.push(format!("status={}", summary.status));
    if let Some(ready) = summary.ready.as_deref() {
        parts.push(format!("ready={ready}"));
    }
    if let Some(restarts) = summary.restarts {
        parts.push(format!("restarts={restarts}"));
    }
    if !summary.api_version.is_empty() {
        parts.push(format!("apiVersion={}", summary.api_version));
    }
    parts.push(format!("age={}", summary.age));
    parts.join(", ")
}

fn event_line(event: &Value) -> String {
    let columns = event.get("columns").and_then(Value::as_object);
    let column = |name: &str| {
        columns
            .and_then(|columns| columns.get(name))
            .and_then(Value::as_str)
            .unwrap_or("")
    };
    let event_type = event.get("status").and_then(Value::as_str).unwrap_or("");
    let name = event.get("name").and_then(Value::as_str).unwrap_or("");
    let reason = column("reason");
    let object = column("object");
    let message = column("message");
    let mut parts = Vec::new();
    if !event_type.is_empty() {
        parts.push(event_type.to_string());
    }
    if !reason.is_empty() {
        parts.push(reason.to_string());
    }
    if !object.is_empty() {
        parts.push(format!("object={object}"));
    }
    if !message.is_empty() {
        parts.push(message.to_string());
    }
    let body = parts.join(" ");
    if body.is_empty() {
        return event.to_string().chars().take(200).collect();
    }
    if name.is_empty() {
        body
    } else {
        format!("{name}: {body}")
    }
}

/// Build the copyable local-analysis prompt for an AI assistant.
#[allow(clippy::too_many_arguments)]
pub(crate) fn build_assistant_prompt(
    question: Option<&str>,
    title: &str,
    summary_text: &str,
    facts: &[String],
    observations: &[String],
    events: &[Value],
    logs_excerpt: &str,
    suggested_actions: &[String],
) -> String {
    let mut prompt = String::new();
    prompt.push_str(
        "You are assisting with a Kubernetes troubleshooting session. Use the local context below (already redacted) to answer concisely and suggest safe, read-first next steps. Do not invent cluster state.\n\n",
    );
    if let Some(question) = question.map(str::trim).filter(|q| !q.is_empty()) {
        prompt.push_str("Question: ");
        prompt.push_str(question);
        prompt.push_str("\n\n");
    }
    prompt.push_str(&format!("Resource: {title}\n"));
    prompt.push_str(&format!("Summary: {summary_text}\n\n"));
    prompt.push_str("Facts:\n");
    if facts.is_empty() {
        prompt.push_str("- (none recorded)\n");
    } else {
        for fact in facts {
            prompt.push_str(&format!("- {fact}\n"));
        }
    }
    prompt.push_str("\nObservations:\n");
    if observations.is_empty() {
        prompt.push_str("- (none)\n");
    } else {
        for observation in observations {
            prompt.push_str(&format!("- {observation}\n"));
        }
    }
    prompt.push_str("\nRecent events:\n");
    if events.is_empty() {
        prompt.push_str("- (none)\n");
    } else {
        for event in events {
            prompt.push_str(&format!("- {}\n", event_line(event)));
        }
    }
    prompt.push_str("\nLogs excerpt:\n");
    if logs_excerpt.trim().is_empty() {
        prompt.push_str("(no logs captured)\n");
    } else {
        prompt.push_str("```\n");
        prompt.push_str(logs_excerpt.trim_end());
        prompt.push_str("\n```\n");
    }
    prompt.push_str("\nSuggested next steps:\n");
    if suggested_actions.is_empty() {
        prompt.push_str("- (none)\n");
    } else {
        for action in suggested_actions {
            prompt.push_str(&format!("- {action}\n"));
        }
    }
    prompt
}

fn push_unique(actions: &mut Vec<String>, action: String) {
    if !action.trim().is_empty() && !actions.iter().any(|existing| existing == &action) {
        actions.push(action);
    }
}

/// Collect local, offline-friendly context for a resource plus a copyable prompt.
#[tauri::command]
pub async fn assistant_context(
    context: Option<String>,
    kind: String,
    name: String,
    namespace: String,
    question: Option<String>,
) -> ApiResult<Value> {
    let kind = util::require_non_empty(&kind, "kind")?;
    let name = util::require_non_empty(&name, "name")?;
    let question = non_empty(question);
    let namespace = non_empty(Some(namespace));

    let session = connect(context, None).await?;
    let catalog = ResourceCatalog::discover(session.client()).await?;
    let descriptor = catalog.resolve(&kind)?;
    let effective_ns = if descriptor.namespaced {
        session.namespace_for(namespace.as_deref(), false)
    } else {
        None
    };
    let object = get_resource(&session, &descriptor, &name, effective_ns.as_deref(), false).await?;
    let raw_value = serde_json::to_value(&object)?;
    let now = Utc::now();
    let summary = summarize_resource(&raw_value, now);
    let summary_value = serde_json::to_value(&summary)?;
    let redacted = redact_for_agent(&raw_value, true);
    let uid = raw_value
        .pointer("/metadata/uid")
        .and_then(Value::as_str)
        .map(str::to_string);

    let title = match effective_ns.as_deref() {
        Some(namespace) => format!("{}/{name} (namespace {namespace})", descriptor.kind),
        None => format!("{}/{name}", descriptor.kind),
    };
    let facts = collect_facts(
        &session,
        &descriptor,
        effective_ns.as_deref(),
        &summary,
        &redacted,
    );

    let mut observations: Vec<String> = Vec::new();
    let mut finding_codes: Vec<String> = Vec::new();
    let mut events: Vec<Value> = Vec::new();
    let mut logs_excerpt = String::new();
    let mut suggested_actions: Vec<String> = Vec::new();

    let workload = descriptor.namespaced && is_workload_kind(&descriptor.kind);
    let mut diagnosis_succeeded = false;
    if workload {
        match diagnose_workload(
            &session,
            &catalog,
            &descriptor.plural,
            &name,
            effective_ns.as_deref(),
            false,
        )
        .await
        {
            Ok(diagnosis) => {
                diagnosis_succeeded = true;
                for finding in &diagnosis.findings {
                    let code = format!("{}:{}", finding.severity, finding.code);
                    if !finding_codes.iter().any(|existing| existing == &code) {
                        finding_codes.push(code);
                    }
                    observations.push(format!(
                        "[{}] {}: {}",
                        finding.severity,
                        finding.code,
                        redact_text(&finding.message)
                    ));
                }
                if descriptor.kind != "Pod" && !diagnosis.pods.is_empty() {
                    let pods: Vec<String> = diagnosis
                        .pods
                        .iter()
                        .take(12)
                        .map(|pod| {
                            let restarts = pod
                                .restarts
                                .map(|r| format!(" restarts={r}"))
                                .unwrap_or_default();
                            format!("{} {}{}", pod.name, pod.status, restarts)
                        })
                        .collect();
                    observations.push(format!(
                        "Pods ({}): {}",
                        diagnosis.pods.len(),
                        pods.join(", ")
                    ));
                }
                for event in &diagnosis.events {
                    let mut value = serde_json::to_value(event)?;
                    redact_json_strings(&mut value);
                    events.push(value);
                }
                events.truncate(MAX_EVENTS);
                if let Some(excerpt) = diagnosis.logs_excerpt {
                    let redacted_excerpt = redact_text(&excerpt);
                    logs_excerpt = truncate_log_text(&redacted_excerpt, MAX_LOG_EXCERPT_BYTES).0;
                }
                for action in diagnosis.next {
                    push_unique(&mut suggested_actions, action);
                }
            }
            Err(err) => {
                observations.push(format!("Automatic diagnosis unavailable: {err}"));
            }
        }
    }

    if events.is_empty() {
        let query = EventQuery {
            namespace: effective_ns.clone(),
            all_namespaces: !descriptor.namespaced,
            field_selector: None,
            warning_only: false,
            limit: Some(300),
        };
        match list_events(&session, &catalog, &query).await {
            Ok(all_events) => {
                let relevant =
                    events_for_object(&all_events, Some(&descriptor.kind), &name, uid.as_deref());
                for event in relevant.into_iter().take(MAX_EVENTS) {
                    let summary_value = summarize_resource(event, now);
                    let mut value = serde_json::to_value(&summary_value)?;
                    redact_json_strings(&mut value);
                    events.push(value);
                }
            }
            Err(err) => {
                observations.push(format!("Events unavailable: {err}"));
            }
        }
    }

    if logs_excerpt.is_empty()
        && descriptor.kind == "Pod"
        && let Some(namespace) = effective_ns.as_deref()
    {
        match pod_logs(
            &session,
            namespace,
            &name,
            &LogOptions {
                tail_lines: Some(100),
                ..LogOptions::default()
            },
        )
        .await
        {
            Ok(text) => {
                let redacted_text = redact_text(&text);
                logs_excerpt = truncate_log_text(&redacted_text, MAX_LOG_EXCERPT_BYTES).0;
            }
            Err(err) => {
                observations.push(format!("Pod logs unavailable: {err}"));
            }
        }
    }

    let qualified = format!("{}/{}", descriptor.plural, name);
    match effective_ns.as_deref() {
        Some(namespace) if descriptor.namespaced => {
            push_unique(
                &mut suggested_actions,
                format!("freelens describe {qualified} -n {namespace}"),
            );
            push_unique(
                &mut suggested_actions,
                format!("freelens events -n {namespace} --warning-only"),
            );
            if descriptor.kind == "Pod" {
                push_unique(
                    &mut suggested_actions,
                    format!("freelens logs pod/{name} -n {namespace} --tail 200"),
                );
            }
        }
        _ => {
            push_unique(
                &mut suggested_actions,
                format!("freelens describe {qualified}"),
            );
        }
    }
    push_unique(
        &mut suggested_actions,
        match effective_ns.as_deref() {
            Some(namespace) => format!(
                "Review recent events for {}/{} in namespace {namespace}",
                descriptor.kind, name
            ),
            None => format!(
                "Review recent events involving {}/{}",
                descriptor.kind, name
            ),
        },
    );
    if workload && descriptor.kind != "Pod" {
        push_unique(
            &mut suggested_actions,
            "Inspect pod status, restart counts and conditions for this workload".to_string(),
        );
    }
    if descriptor.kind == "Pod" {
        push_unique(
            &mut suggested_actions,
            "Check previous container logs if the pod is in CrashLoopBackOff".to_string(),
        );
    }
    if descriptor.kind == "Secret" && !diagnosis_succeeded {
        push_unique(
            &mut suggested_actions,
            "Secret payloads are redacted; inspect the Secret with kubectl if needed".to_string(),
        );
    }
    if !workload && descriptor.kind == "Node" {
        push_unique(
            &mut suggested_actions,
            "Review node conditions, pressure signals and kubelet health".to_string(),
        );
    }
    push_unique(
        &mut suggested_actions,
        "Compare the current spec with the desired manifest and recent changes".to_string(),
    );
    suggested_actions.truncate(10);

    let summary_line = summary_text(&summary, effective_ns.as_deref());
    let prompt = build_assistant_prompt(
        question.as_deref(),
        &title,
        &summary_line,
        &facts,
        &observations,
        &events,
        &logs_excerpt,
        &suggested_actions,
    );

    Ok(json!({
        "title": title,
        "summary": summary_value,
        "facts": facts,
        "observations": observations,
        "finding_codes": finding_codes,
        "events": events,
        "logs_excerpt": logs_excerpt,
        "prompt": prompt,
        "suggested_actions": suggested_actions,
    }))
}

/// Collect local, offline-friendly cluster-wide context for an open-ended question.
#[tauri::command]
pub async fn assistant_cluster_context(
    context: Option<String>,
    question: Option<String>,
) -> ApiResult<Value> {
    let question = non_empty(question);
    let session = connect(context, None).await?;
    let catalog = ResourceCatalog::discover(session.client()).await?;
    let summary = cluster_summary(&session, &catalog).await?;
    let identity = session.identity();
    let facts = vec![
        format!(
            "Context: {} (cluster {}, server {})",
            identity.context, identity.cluster, identity.server
        ),
        format!(
            "Nodes: {} ready / {} total",
            summary.nodes_ready, summary.nodes_total
        ),
        format!(
            "Pods: {} running, {} pending, {} failed, {} succeeded, {} unknown ({} total)",
            summary.pods_running,
            summary.pods_pending,
            summary.pods_failed,
            summary.pods_succeeded,
            summary.pods_unknown,
            summary.pods_total
        ),
        format!("Namespaces: {}", summary.namespaces),
        format!("Warning events: {}", summary.warning_events),
    ];
    let mut observations: Vec<String> = Vec::new();
    let mut finding_codes: Vec<String> = Vec::new();
    if summary.warning_events > 0 {
        finding_codes.push("EventClusterWarnings".to_string());
        observations.push(format!(
            "{} warning event(s) reported in the cluster",
            summary.warning_events
        ));
    }
    if !summary.degraded_workloads.is_empty() {
        finding_codes.push("ClusterDegradedWorkloads".to_string());
        let names: Vec<String> = summary
            .degraded_workloads
            .iter()
            .take(12)
            .map(|workload| {
                format!(
                    "{} {}/{}",
                    workload.kind,
                    workload.namespace.as_deref().unwrap_or("-"),
                    workload.name
                )
            })
            .collect();
        observations.push(format!(
            "Degraded workloads ({}): {}",
            summary.degraded_workloads.len(),
            names.join(", ")
        ));
    }
    let mut events: Vec<Value> = Vec::new();
    for event in summary.recent_warnings.iter().take(MAX_EVENTS) {
        let mut value = serde_json::to_value(event)?;
        redact_json_strings(&mut value);
        events.push(value);
    }
    let mut suggested_actions: Vec<String> = Vec::new();
    push_unique(
        &mut suggested_actions,
        "Open Events with warning-only filtering to review recent cluster warnings".to_string(),
    );
    push_unique(
        &mut suggested_actions,
        "Inspect degraded workloads and their pods, restarts and events".to_string(),
    );
    push_unique(
        &mut suggested_actions,
        "Check node readiness, pressure conditions and kubelet health".to_string(),
    );
    let summary_line = format!(
        "nodes {}/{} ready, pods {} running / {} pending / {} failed ({} total), namespaces {}, warning events {}",
        summary.nodes_ready,
        summary.nodes_total,
        summary.pods_running,
        summary.pods_pending,
        summary.pods_failed,
        summary.pods_total,
        summary.namespaces,
        summary.warning_events
    );
    let prompt = build_assistant_prompt(
        question.as_deref(),
        "Cluster",
        &summary_line,
        &facts,
        &observations,
        &events,
        "",
        &suggested_actions,
    );
    Ok(json!({
        "title": "Cluster",
        "summary": summary_line,
        "facts": facts,
        "observations": observations,
        "finding_codes": finding_codes,
        "events": events,
        "logs_excerpt": "",
        "prompt": prompt,
        "suggested_actions": suggested_actions,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_includes_question_context_logs_and_actions() {
        let events = vec![json!({
            "name": "api-1.abc",
            "status": "Warning",
            "columns": {
                "reason": "BackOff",
                "object": "Pod/api-1",
                "message": "Back-off restarting failed container"
            }
        })];
        let prompt = build_assistant_prompt(
            Some("Why is the pod restarting?"),
            "Pod/api-1 (namespace shop)",
            "Pod api-1, namespace=shop, status=CrashLoopBackOff, ready=0/1, restarts=4",
            &[
                "Context: kind-dev".to_string(),
                "Namespace: shop".to_string(),
            ],
            &["[error] PodCrashLoopBackOff: pod api-1 is in state CrashLoopBackOff".to_string()],
            &events,
            "panic: cannot connect to database",
            &["freelens logs pod/api-1 -n shop --tail 200".to_string()],
        );
        assert!(prompt.contains("Question: Why is the pod restarting?"));
        assert!(prompt.contains("Resource: Pod/api-1 (namespace shop)"));
        assert!(prompt.contains("Facts:"));
        assert!(prompt.contains("- Context: kind-dev"));
        assert!(prompt.contains("Observations:"));
        assert!(prompt.contains("PodCrashLoopBackOff"));
        assert!(prompt.contains("api-1.abc: Warning BackOff object=Pod/api-1 Back-off"));
        assert!(prompt.contains("panic: cannot connect to database"));
        assert!(prompt.contains("freelens logs pod/api-1 -n shop --tail 200"));
        assert!(
            prompt.ends_with(
                "- Compare the current spec with the desired manifest and recent changes\n"
            ) || prompt.contains("Suggested next steps:")
        );
    }

    #[test]
    fn prompt_handles_missing_optional_sections() {
        let prompt = build_assistant_prompt(
            None,
            "Namespace/default",
            "Namespace default, status=Active",
            &[],
            &[],
            &[],
            "",
            &[],
        );
        assert!(!prompt.contains("Question:"));
        assert!(prompt.contains("- (none recorded)"));
        assert!(prompt.contains("(no logs captured)"));
        assert!(prompt.contains("- (none)"));
    }

    #[test]
    fn redacts_secret_looking_strings_in_event_values() {
        let mut value = json!({
            "columns": {"message": "Authorization: Bearer abcdefghijklmnopqrstuvwxyz"},
            "name": "evt"
        });
        redact_json_strings(&mut value);
        assert!(
            !value["columns"]["message"]
                .as_str()
                .unwrap_or("")
                .contains("abcdefghijklmnopqrstuvwxyz")
        );
        assert!(
            value["columns"]["message"]
                .as_str()
                .unwrap_or("")
                .contains("[REDACTED]")
        );
    }

    #[test]
    fn workload_kind_matching() {
        assert!(is_workload_kind("Pod"));
        assert!(is_workload_kind("Deployment"));
        assert!(is_workload_kind("CronJob"));
        assert!(!is_workload_kind("Service"));
        assert!(!is_workload_kind("ConfigMap"));
    }
}
