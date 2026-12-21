//! Compact resource summaries shared by CLI tables, diagnosis and MCP tools.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Compact, token-efficient view of a Kubernetes object.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ResourceSummary {
    pub api_version: String,
    pub kind: String,
    pub name: String,
    pub namespace: Option<String>,
    pub uid: Option<String>,
    pub status: String,
    pub ready: Option<String>,
    pub restarts: Option<i64>,
    pub created_at: Option<String>,
    pub age: String,
    #[serde(default)]
    pub columns: BTreeMap<String, String>,
}

impl ResourceSummary {
    pub fn column(&self, name: &str) -> String {
        self.columns.get(name).cloned().unwrap_or_default()
    }
}

fn str_at<'a>(value: &'a Value, path: &[&str]) -> Option<&'a str> {
    let mut current = value;
    for segment in path {
        current = current.get(*segment)?;
    }
    current.as_str().filter(|s| !s.is_empty())
}

fn value_at<'a>(value: &'a Value, path: &[&str]) -> Option<&'a Value> {
    let mut current = value;
    for segment in path {
        current = current.get(*segment)?;
    }
    Some(current)
}

fn i64_at(value: &Value, path: &[&str]) -> Option<i64> {
    value_at(value, path).and_then(Value::as_i64)
}

fn array_at<'a>(value: &'a Value, path: &[&str]) -> &'a [Value] {
    value_at(value, path)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

/// Format an age from an RFC3339 timestamp relative to `now`.
pub fn age_from_timestamp(timestamp: Option<&str>, now: DateTime<Utc>) -> String {
    let Some(timestamp) = timestamp else {
        return "<unknown>".to_string();
    };
    match DateTime::parse_from_rfc3339(timestamp) {
        Ok(parsed) => format_age(now.signed_duration_since(parsed.with_timezone(&Utc))),
        Err(_) => "<unknown>".to_string(),
    }
}

/// Human-friendly short age (kubectl style: 30s, 5m, 3h, 2d, 1y).
pub fn format_age(duration: chrono::Duration) -> String {
    let seconds = duration.num_seconds().max(0);
    if seconds < 60 {
        format!("{seconds}s")
    } else if seconds < 3600 {
        format!("{}m", seconds / 60)
    } else if seconds < 86_400 {
        format!("{}h", seconds / 3600)
    } else if seconds < 365 * 86_400 {
        format!("{}d", seconds / 86_400)
    } else {
        format!("{}y", seconds / (365 * 86_400))
    }
}

/// Summarize any Kubernetes object JSON.
pub fn summarize_resource(value: &Value, now: DateTime<Utc>) -> ResourceSummary {
    let kind = str_at(value, &["kind"]).unwrap_or("Unknown").to_string();
    let api_version = str_at(value, &["apiVersion"]).unwrap_or("").to_string();
    let name = str_at(value, &["metadata", "name"])
        .unwrap_or("")
        .to_string();
    let namespace = str_at(value, &["metadata", "namespace"]).map(str::to_string);
    let uid = str_at(value, &["metadata", "uid"]).map(str::to_string);
    let created_at = str_at(value, &["metadata", "creationTimestamp"]).map(str::to_string);
    let age = age_from_timestamp(created_at.as_deref(), now);

    let mut summary = ResourceSummary {
        api_version,
        kind: kind.clone(),
        name,
        namespace,
        uid,
        status: String::new(),
        ready: None,
        restarts: None,
        created_at,
        age,
        columns: BTreeMap::new(),
    };

    match kind.as_str() {
        "Pod" => summarize_pod(value, &mut summary),
        "Deployment" => summarize_deployment(value, &mut summary),
        "StatefulSet" | "ReplicaSet" | "ReplicationController" => {
            summarize_replicated(value, &mut summary)
        }
        "DaemonSet" => summarize_daemonset(value, &mut summary),
        "Job" => summarize_job(value, &mut summary),
        "CronJob" => summarize_cronjob(value, &mut summary),
        "Service" => summarize_service(value, &mut summary),
        "Ingress" => summarize_ingress(value, &mut summary),
        "Node" => summarize_node(value, &mut summary),
        "Namespace" => {
            summary.status = str_at(value, &["status", "phase"])
                .unwrap_or("Active")
                .to_string();
        }
        "ConfigMap" => {
            let data = value
                .get("data")
                .and_then(Value::as_object)
                .map(|m| m.len())
                .unwrap_or(0)
                + value
                    .get("binaryData")
                    .and_then(Value::as_object)
                    .map(|m| m.len())
                    .unwrap_or(0);
            summary.columns.insert("data".to_string(), data.to_string());
            summary.status = "ConfigMap".to_string();
        }
        "Secret" => {
            let data_keys = value
                .get("data")
                .and_then(Value::as_object)
                .map(|m| m.len())
                .unwrap_or(0);
            let secret_type = str_at(value, &["type"]).unwrap_or("Opaque");
            summary.status = secret_type.to_string();
            summary
                .columns
                .insert("data".to_string(), data_keys.to_string());
        }
        "Event" => summarize_event(value, &mut summary, now),
        "PersistentVolumeClaim" | "PersistentVolume" => {
            summarize_volume(value, &mut summary);
        }
        "ServiceAccount" => {
            let secrets = array_at(value, &["secrets"]).len();
            summary
                .columns
                .insert("secrets".to_string(), secrets.to_string());
            summary.status = "Active".to_string();
        }
        "CustomResourceDefinition" => {
            let established = array_at(value, &["status", "conditions"])
                .iter()
                .find(|c| str_at(c, &["type"]) == Some("Established"))
                .and_then(|c| str_at(c, &["status"]))
                .unwrap_or("Unknown");
            summary.status = format!("Established={established}");
            let group = str_at(value, &["spec", "group"]).unwrap_or("");
            let kind_field = str_at(value, &["spec", "names", "kind"]).unwrap_or("");
            summary
                .columns
                .insert("group".to_string(), group.to_string());
            summary
                .columns
                .insert("kind".to_string(), kind_field.to_string());
        }
        _ => {
            if summary.status.is_empty() {
                summary.status = "Active".to_string();
            }
        }
    }

    summary
}

fn summarize_pod(value: &Value, summary: &mut ResourceSummary) {
    let mut waiting_reason: Option<&str> = None;
    let mut terminated_reason: Option<&str> = None;
    let mut ready_count = 0_i64;
    let mut restarts = 0_i64;
    let statuses = array_at(value, &["status", "containerStatuses"]);
    for container in statuses {
        restarts += i64_at(container, &["restartCount"]).unwrap_or(0);
        if value_at(container, &["ready"])
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            ready_count += 1;
        }
        if let Some(reason) = str_at(container, &["state", "waiting", "reason"]) {
            waiting_reason.get_or_insert(reason);
        }
        if let Some(reason) = str_at(container, &["state", "terminated", "reason"]) {
            terminated_reason.get_or_insert(reason);
        }
    }
    let total = if statuses.is_empty() {
        array_at(value, &["spec", "containers"]).len() as i64
    } else {
        statuses.len() as i64
    };
    let phase = str_at(value, &["status", "phase"]).unwrap_or("Unknown");
    let status = waiting_reason
        .or_else(|| {
            if phase == "Succeeded" {
                terminated_reason.or(Some("Completed"))
            } else {
                terminated_reason.filter(|r| *r != "Completed")
            }
        })
        .unwrap_or(phase);
    summary.status = status.to_string();
    summary.ready = Some(format!("{ready_count}/{total}"));
    summary.restarts = Some(restarts);
    if let Some(node) = str_at(value, &["spec", "nodeName"]) {
        summary.columns.insert("node".to_string(), node.to_string());
    }
    if let Some(pod_ip) = str_at(value, &["status", "podIP"]) {
        summary
            .columns
            .insert("pod_ip".to_string(), pod_ip.to_string());
    }
    if let Some(qos) = str_at(value, &["status", "qosClass"]) {
        summary.columns.insert("qos".to_string(), qos.to_string());
    }
}

fn summarize_deployment(value: &Value, summary: &mut ResourceSummary) {
    let desired = i64_at(value, &["spec", "replicas"]).unwrap_or(1);
    let ready = i64_at(value, &["status", "readyReplicas"]).unwrap_or(0);
    let updated = i64_at(value, &["status", "updatedReplicas"]).unwrap_or(0);
    let available = i64_at(value, &["status", "availableReplicas"]).unwrap_or(0);
    summary.ready = Some(format!("{ready}/{desired}"));
    summary.status = if available >= desired && updated >= desired && desired > 0 {
        "Available".to_string()
    } else if desired == 0 {
        "ScaledDown".to_string()
    } else {
        "Progressing".to_string()
    };
    summary
        .columns
        .insert("up_to_date".to_string(), updated.to_string());
    summary
        .columns
        .insert("available".to_string(), available.to_string());
}

fn summarize_replicated(value: &Value, summary: &mut ResourceSummary) {
    let desired = i64_at(value, &["spec", "replicas"]).unwrap_or(1);
    let ready = i64_at(value, &["status", "readyReplicas"]).unwrap_or(0);
    let current = i64_at(value, &["status", "replicas"]).unwrap_or(0);
    summary.ready = Some(format!("{ready}/{desired}"));
    summary.status = if ready >= desired && desired > 0 {
        "Ready".to_string()
    } else {
        "NotReady".to_string()
    };
    summary
        .columns
        .insert("current".to_string(), current.to_string());
}

fn summarize_daemonset(value: &Value, summary: &mut ResourceSummary) {
    let desired = i64_at(value, &["status", "desiredNumberScheduled"]).unwrap_or(0);
    let ready = i64_at(value, &["status", "numberReady"]).unwrap_or(0);
    let current = i64_at(value, &["status", "currentNumberScheduled"]).unwrap_or(0);
    let updated = i64_at(value, &["status", "updatedNumberScheduled"]).unwrap_or(0);
    let available = i64_at(value, &["status", "numberAvailable"]).unwrap_or(0);
    summary.ready = Some(format!("{ready}/{desired}"));
    summary.status = if ready >= desired && desired > 0 {
        "Ready".to_string()
    } else {
        "NotReady".to_string()
    };
    summary
        .columns
        .insert("desired".to_string(), desired.to_string());
    summary
        .columns
        .insert("current".to_string(), current.to_string());
    summary
        .columns
        .insert("up_to_date".to_string(), updated.to_string());
    summary
        .columns
        .insert("available".to_string(), available.to_string());
    if let Some(selector) =
        value_at(value, &["spec", "selector", "matchLabels"]).and_then(Value::as_object)
    {
        let selector_text = selector
            .iter()
            .filter_map(|(k, v)| v.as_str().map(|v| format!("{k}={v}")))
            .collect::<Vec<_>>()
            .join(",");
        summary
            .columns
            .insert("node_selector".to_string(), selector_text);
    }
}

fn summarize_job(value: &Value, summary: &mut ResourceSummary) {
    let completions = i64_at(value, &["spec", "completions"]).unwrap_or(1);
    let succeeded = i64_at(value, &["status", "succeeded"]).unwrap_or(0);
    let active = i64_at(value, &["status", "active"]).unwrap_or(0);
    let failed = i64_at(value, &["status", "failed"]).unwrap_or(0);
    summary.ready = Some(format!("{succeeded}/{completions}"));
    let complete = array_at(value, &["status", "conditions"]).iter().any(|c| {
        str_at(c, &["type"]) == Some("Complete") && str_at(c, &["status"]) == Some("True")
    });
    let failed_condition = array_at(value, &["status", "conditions"])
        .iter()
        .any(|c| str_at(c, &["type"]) == Some("Failed") && str_at(c, &["status"]) == Some("True"));
    summary.status = if complete {
        "Complete".to_string()
    } else if failed_condition {
        "Failed".to_string()
    } else if active > 0 {
        "Running".to_string()
    } else if failed > 0 {
        "Failed".to_string()
    } else {
        "Pending".to_string()
    };
    summary
        .columns
        .insert("active".to_string(), active.to_string());
    summary
        .columns
        .insert("succeeded".to_string(), succeeded.to_string());
    summary
        .columns
        .insert("failed".to_string(), failed.to_string());
}

fn summarize_cronjob(value: &Value, summary: &mut ResourceSummary) {
    let schedule = str_at(value, &["spec", "schedule"]).unwrap_or("");
    let suspended = value_at(value, &["spec", "suspend"])
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let active = array_at(value, &["status", "active"]).len();
    summary.status = if suspended {
        "Suspended".to_string()
    } else if active > 0 {
        "Active".to_string()
    } else {
        "Idle".to_string()
    };
    summary
        .columns
        .insert("schedule".to_string(), schedule.to_string());
    summary
        .columns
        .insert("suspend".to_string(), suspended.to_string());
    summary
        .columns
        .insert("active".to_string(), active.to_string());
    if let Some(last) = str_at(value, &["status", "lastScheduleTime"]) {
        summary
            .columns
            .insert("last_schedule".to_string(), last.to_string());
    }
}

fn summarize_service(value: &Value, summary: &mut ResourceSummary) {
    let service_type = str_at(value, &["spec", "type"]).unwrap_or("ClusterIP");
    let cluster_ip = str_at(value, &["spec", "clusterIP"]).unwrap_or("<none>");
    let mut external = Vec::new();
    for entry in array_at(value, &["status", "loadBalancer", "ingress"]) {
        if let Some(ip) = str_at(entry, &["ip"]) {
            external.push(ip.to_string());
        } else if let Some(host) = str_at(entry, &["hostname"]) {
            external.push(host.to_string());
        }
    }
    if let Some(external_ips) = value_at(value, &["spec", "externalIPs"]).and_then(Value::as_array)
    {
        for ip in external_ips {
            if let Some(ip) = ip.as_str() {
                external.push(ip.to_string());
            }
        }
    }
    let ports: Vec<String> = array_at(value, &["spec", "ports"])
        .iter()
        .filter_map(|port| {
            let p = port.get("port")?.as_i64()?;
            let protocol = str_at(port, &["protocol"]).unwrap_or("TCP");
            let target = port.get("nodePort").and_then(Value::as_i64);
            Some(match target {
                Some(np) => format!("{p}:{np}/{protocol}"),
                None => format!("{p}/{protocol}"),
            })
        })
        .collect();
    summary.status = service_type.to_string();
    summary.columns.insert(
        "cluster_ip".to_string(),
        if cluster_ip.is_empty() {
            "<none>".to_string()
        } else {
            cluster_ip.to_string()
        },
    );
    summary.columns.insert(
        "external_ip".to_string(),
        if external.is_empty() {
            "<none>".to_string()
        } else {
            external.join(",")
        },
    );
    summary.columns.insert("ports".to_string(), ports.join(","));
}

fn summarize_ingress(value: &Value, summary: &mut ResourceSummary) {
    let class = str_at(value, &["spec", "ingressClassName"])
        .or_else(|| {
            str_at(
                value,
                &["metadata", "annotations", "kubernetes.io/ingress.class"],
            )
        })
        .unwrap_or("<none>");
    let hosts: Vec<String> = array_at(value, &["spec", "rules"])
        .iter()
        .filter_map(|rule| str_at(rule, &["host"]).map(str::to_string))
        .collect();
    let addresses: Vec<String> = array_at(value, &["status", "loadBalancer", "ingress"])
        .iter()
        .filter_map(|entry| {
            str_at(entry, &["ip"])
                .or_else(|| str_at(entry, &["hostname"]))
                .map(str::to_string)
        })
        .collect();
    summary.status = if addresses.is_empty() {
        "<pending>".to_string()
    } else {
        addresses.join(",")
    };
    summary
        .columns
        .insert("class".to_string(), class.to_string());
    summary.columns.insert(
        "hosts".to_string(),
        if hosts.is_empty() {
            "*".to_string()
        } else {
            hosts.join(",")
        },
    );
    summary.columns.insert(
        "address".to_string(),
        if addresses.is_empty() {
            "<none>".to_string()
        } else {
            addresses.join(",")
        },
    );
}

fn summarize_node(value: &Value, summary: &mut ResourceSummary) {
    let ready_condition = array_at(value, &["status", "conditions"])
        .iter()
        .find(|c| str_at(c, &["type"]) == Some("Ready"));
    let status = match ready_condition.and_then(|c| str_at(c, &["status"])) {
        Some("True") => "Ready",
        Some("False") => "NotReady",
        Some("Unknown") => "Unknown",
        _ => "Unknown",
    };
    summary.status = status.to_string();
    let mut roles = Vec::new();
    if let Some(labels) = value_at(value, &["metadata", "labels"]).and_then(Value::as_object) {
        for key in labels.keys() {
            if let Some(role) = key.strip_prefix("node-role.kubernetes.io/")
                && !role.is_empty()
            {
                roles.push(role.to_string());
            }
        }
    }
    roles.sort();
    if roles.is_empty() {
        roles.push("<none>".to_string());
    }
    summary.columns.insert("roles".to_string(), roles.join(","));
    if let Some(version) = str_at(value, &["status", "nodeInfo", "kubeletVersion"]) {
        summary
            .columns
            .insert("version".to_string(), version.to_string());
    }
}

fn summarize_event(value: &Value, summary: &mut ResourceSummary, now: DateTime<Utc>) {
    let event_type = str_at(value, &["type"]).unwrap_or("Normal");
    let reason = str_at(value, &["reason"]).unwrap_or("");
    let message = str_at(value, &["message"]).unwrap_or("");
    let involved_kind = str_at(value, &["involvedObject", "kind"]).unwrap_or("");
    let involved_name = str_at(value, &["involvedObject", "name"]).unwrap_or("");
    let count = i64_at(value, &["count"]).unwrap_or(1);
    summary.status = event_type.to_string();
    summary
        .columns
        .insert("reason".to_string(), reason.to_string());
    summary.columns.insert(
        "object".to_string(),
        format!("{involved_kind}/{involved_name}"),
    );
    summary
        .columns
        .insert("message".to_string(), message.to_string());
    summary
        .columns
        .insert("count".to_string(), count.to_string());
    summary.columns.insert(
        "last_seen".to_string(),
        age_from_timestamp(
            str_at(value, &["lastTimestamp"]).or(summary.created_at.as_deref()),
            now,
        ),
    );
}

fn summarize_volume(value: &Value, summary: &mut ResourceSummary) {
    let phase = str_at(value, &["status", "phase"]).unwrap_or("Pending");
    summary.status = phase.to_string();
    if let Some(capacity) = str_at(value, &["status", "capacity", "storage"])
        .or_else(|| str_at(value, &["spec", "resources", "requests", "storage"]))
    {
        summary
            .columns
            .insert("capacity".to_string(), capacity.to_string());
    }
    if let Some(storage_class) = str_at(value, &["spec", "storageClassName"]) {
        summary
            .columns
            .insert("storage_class".to_string(), storage_class.to_string());
    }
    let access_modes: Vec<String> = array_at(value, &["spec", "accessModes"])
        .iter()
        .filter_map(|mode| mode.as_str().map(str::to_string))
        .collect();
    summary
        .columns
        .insert("access_modes".to_string(), access_modes.join(","));
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn now() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-12-20T10:00:00Z")
            .expect("valid time")
            .with_timezone(&Utc)
    }

    #[test]
    fn summarizes_pod_ready_and_restarts() {
        let pod = json!({
            "apiVersion": "v1",
            "kind": "Pod",
            "metadata": {
                "name": "api-1",
                "namespace": "shop",
                "creationTimestamp": "2026-12-20T09:55:00Z"
            },
            "spec": {"containers": [{"name": "api"}, {"name": "proxy"}]},
            "status": {
                "phase": "Running",
                "containerStatuses": [
                    {"ready": true, "restartCount": 2, "state": {"running": {}}},
                    {"ready": false, "restartCount": 1, "state": {"waiting": {"reason": "CrashLoopBackOff"}}}
                ]
            }
        });
        let summary = summarize_resource(&pod, now());
        assert_eq!(summary.kind, "Pod");
        assert_eq!(summary.name, "api-1");
        assert_eq!(summary.namespace.as_deref(), Some("shop"));
        assert_eq!(summary.age, "5m");
        assert_eq!(summary.ready.as_deref(), Some("1/2"));
        assert_eq!(summary.restarts, Some(3));
        assert_eq!(summary.status, "CrashLoopBackOff");
    }

    #[test]
    fn summarizes_deployment_and_service() {
        let deployment = json!({
            "apiVersion": "apps/v1",
            "kind": "Deployment",
            "metadata": {"name": "web", "namespace": "shop"},
            "spec": {"replicas": 3},
            "status": {"readyReplicas": 2, "updatedReplicas": 3, "availableReplicas": 2}
        });
        let summary = summarize_resource(&deployment, now());
        assert_eq!(summary.ready.as_deref(), Some("2/3"));
        assert_eq!(summary.status, "Progressing");
        assert_eq!(summary.column("available"), "2");

        let service = json!({
            "apiVersion": "v1",
            "kind": "Service",
            "metadata": {"name": "web", "namespace": "shop"},
            "spec": {
                "type": "ClusterIP",
                "clusterIP": "10.0.0.10",
                "ports": [{"port": 80, "protocol": "TCP"}]
            }
        });
        let summary = summarize_resource(&service, now());
        assert_eq!(summary.status, "ClusterIP");
        assert_eq!(summary.column("cluster_ip"), "10.0.0.10");
        assert_eq!(summary.column("ports"), "80/TCP");
    }

    #[test]
    fn formats_ages() {
        assert_eq!(format_age(chrono::Duration::seconds(30)), "30s");
        assert_eq!(format_age(chrono::Duration::minutes(5)), "5m");
        assert_eq!(format_age(chrono::Duration::hours(3)), "3h");
        assert_eq!(format_age(chrono::Duration::days(2)), "2d");
        assert_eq!(format_age(chrono::Duration::days(400)), "1y");
        assert_eq!(format_age(chrono::Duration::seconds(-5)), "0s");
        assert_eq!(age_from_timestamp(None, now()), "<unknown>");
    }
}
