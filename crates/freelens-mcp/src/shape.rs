//! Pure shaping helpers for compact, redacted MCP outputs.

use chrono::{DateTime, Utc};
use freelens_core::{
    NodeUsage, PodUsage, ResourceDescriptor, ResourceSummary, format_cpu_millicores,
    format_memory_mib, parse_manifests, redact_for_agent, redact_text, summarize_resource,
    truncate_log_text, value_to_yaml,
};
use serde_json::{Map, Value, json};

pub(crate) const MAX_HELM_VALUES_BYTES: usize = 64 * 1024;

pub(crate) fn is_secret_like_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    [
        "token",
        "password",
        "passwd",
        "secret",
        "credential",
        "api_key",
        "apikey",
        "access_key",
        "private_key",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

/// Recursively redact strings and secret-like keys and strip Secret data from
/// Kubernetes-shaped objects before returning tool results to an agent.
pub(crate) fn sanitize_json_value(value: Value) -> Value {
    match value {
        Value::String(text) => Value::String(redact_text(&text)),
        Value::Array(items) => Value::Array(items.into_iter().map(sanitize_json_value).collect()),
        Value::Object(map) => {
            let kind = map.get("kind").and_then(Value::as_str).map(str::to_string);
            let mut sanitized = Map::new();
            for (key, item) in map {
                if is_secret_like_key(&key) && !item.is_null() {
                    sanitized.insert(key, Value::String("[REDACTED]".to_string()));
                } else {
                    sanitized.insert(key, sanitize_json_value(item));
                }
            }
            let value = Value::Object(sanitized);
            match kind.as_deref() {
                Some(
                    "Secret"
                    | "ConfigMap"
                    | "Pod"
                    | "Deployment"
                    | "StatefulSet"
                    | "DaemonSet"
                    | "ReplicaSet"
                    | "ReplicationController"
                    | "Job"
                    | "CronJob"
                    | "PodTemplate",
                ) => redact_for_agent(&value, true),
                _ => value,
            }
        }
        other => other,
    }
}

/// Redact secret-like keys and token patterns from Helm values YAML; falls
/// back to text redaction when the YAML cannot be parsed into JSON values.
pub(crate) fn redact_helm_values_yaml(raw: &str) -> String {
    if raw.trim().is_empty() {
        return String::new();
    }
    match parse_manifests(raw) {
        Ok(mut docs) => {
            if docs.is_empty() {
                return redact_text(raw);
            }
            if docs.len() == 1
                && let Some(value) = docs.pop()
            {
                if value.is_null() {
                    return redact_text(raw);
                }
                let sanitized = sanitize_json_value(value);
                return value_to_yaml(&sanitized).unwrap_or_else(|_| redact_text(raw));
            }
            let mut parts = Vec::with_capacity(docs.len());
            for doc in docs {
                let sanitized = sanitize_json_value(doc);
                match value_to_yaml(&sanitized) {
                    Ok(yaml) => parts.push(yaml),
                    Err(_) => parts.push(String::new()),
                }
            }
            parts.join("---\n")
        }
        Err(_) => redact_text(raw),
    }
}

/// Redact and bound Helm values YAML to `max_bytes` with an explicit marker.
pub(crate) fn redact_and_bound_helm_values(raw: &str) -> (String, bool, usize) {
    let redacted = redact_helm_values_yaml(raw);
    truncate_log_text(&redacted, MAX_HELM_VALUES_BYTES)
}

fn value_i64(value: &Value, path: &[&str]) -> Option<i64> {
    let mut current = value;
    for segment in path {
        current = current.get(*segment)?;
    }
    current.as_i64()
}

fn value_str<'a>(value: &'a Value, path: &[&str]) -> Option<&'a str> {
    let mut current = value;
    for segment in path {
        current = current.get(*segment)?;
    }
    current.as_str().filter(|item| !item.is_empty())
}

/// Build compact rollout status fields for a Deployment, StatefulSet or DaemonSet.
pub(crate) fn build_rollout_status_fields(
    descriptor: &ResourceDescriptor,
    value: &Value,
    summary: &ResourceSummary,
) -> Map<String, Value> {
    let (counts, complete): (Value, bool) = match descriptor.kind.as_str() {
        "Deployment" => {
            let desired = value_i64(value, &["spec", "replicas"]).unwrap_or(1);
            let current = value_i64(value, &["status", "replicas"]).unwrap_or(0);
            let updated = value_i64(value, &["status", "updatedReplicas"]).unwrap_or(0);
            let ready = value_i64(value, &["status", "readyReplicas"]).unwrap_or(0);
            let available = value_i64(value, &["status", "availableReplicas"]).unwrap_or(0);
            let unavailable = value_i64(value, &["status", "unavailableReplicas"]).unwrap_or(0);
            let complete =
                desired == 0 || (updated >= desired && ready >= desired && available >= desired);
            (
                json!({
                    "desired": desired,
                    "current": current,
                    "updated": updated,
                    "ready": ready,
                    "available": available,
                    "unavailable": unavailable,
                }),
                complete,
            )
        }
        "StatefulSet" => {
            let desired = value_i64(value, &["spec", "replicas"]).unwrap_or(1);
            let current = value_i64(value, &["status", "currentReplicas"]).unwrap_or(0);
            let updated = value_i64(value, &["status", "updatedReplicas"]).unwrap_or(0);
            let ready = value_i64(value, &["status", "readyReplicas"]).unwrap_or(0);
            let current_revision = value_str(value, &["status", "currentRevision"]);
            let update_revision = value_str(value, &["status", "updateRevision"]);
            let revision_ok = match (current_revision, update_revision) {
                (Some(current), Some(updated)) => current == updated,
                _ => true,
            };
            let complete = desired == 0 || (updated >= desired && ready >= desired && revision_ok);
            (
                json!({
                    "desired": desired,
                    "current": current,
                    "updated": updated,
                    "ready": ready,
                    "current_revision": current_revision,
                    "update_revision": update_revision,
                }),
                complete,
            )
        }
        "DaemonSet" => {
            let desired = value_i64(value, &["status", "desiredNumberScheduled"]).unwrap_or(0);
            let current = value_i64(value, &["status", "currentNumberScheduled"]).unwrap_or(0);
            let updated = value_i64(value, &["status", "updatedNumberScheduled"]).unwrap_or(0);
            let ready = value_i64(value, &["status", "numberReady"]).unwrap_or(0);
            let available = value_i64(value, &["status", "numberAvailable"]).unwrap_or(0);
            let unavailable = value_i64(value, &["status", "numberUnavailable"]).unwrap_or(0);
            let misscheduled = value_i64(value, &["status", "numberMisscheduled"]).unwrap_or(0);
            let complete =
                updated >= desired && ready >= desired && available >= desired && misscheduled == 0;
            (
                json!({
                    "desired": desired,
                    "current": current,
                    "updated": updated,
                    "ready": ready,
                    "available": available,
                    "unavailable": unavailable,
                    "misscheduled": misscheduled,
                }),
                complete,
            )
        }
        _ => (json!({}), false),
    };
    let mut fields = Map::new();
    fields.insert("kind".to_string(), Value::String(descriptor.kind.clone()));
    fields.insert(
        "api_version".to_string(),
        Value::String(descriptor.api_version.clone()),
    );
    fields.insert("name".to_string(), Value::String(summary.name.clone()));
    fields.insert("namespace".to_string(), json!(summary.namespace));
    fields.insert("status".to_string(), Value::String(summary.status.clone()));
    fields.insert("ready".to_string(), json!(summary.ready));
    fields.insert("rollout_complete".to_string(), Value::Bool(complete));
    fields.insert(
        "state".to_string(),
        Value::String(if complete { "complete" } else { "in_progress" }.to_string()),
    );
    fields.insert("counts".to_string(), counts);
    fields.insert(
        "generation".to_string(),
        json!(value_i64(value, &["metadata", "generation"])),
    );
    fields.insert(
        "observed_generation".to_string(),
        json!(value_i64(value, &["status", "observedGeneration"])),
    );
    fields.insert(
        "conditions".to_string(),
        Value::Array(extract_conditions(value)),
    );
    fields
}

/// Ensure a dynamic object carries `apiVersion`/`kind` so summaries and redaction
/// recognize its concrete type even when the API response omitted type metadata.
pub(crate) fn with_type_meta(mut value: Value, descriptor: &ResourceDescriptor) -> Value {
    if let Value::Object(map) = &mut value {
        let missing_kind = map
            .get("kind")
            .and_then(Value::as_str)
            .is_none_or(str::is_empty);
        if missing_kind {
            map.insert("kind".to_string(), Value::String(descriptor.kind.clone()));
        }
        let missing_api_version = map
            .get("apiVersion")
            .and_then(Value::as_str)
            .is_none_or(str::is_empty);
        if missing_api_version {
            map.insert(
                "apiVersion".to_string(),
                Value::String(descriptor.api_version.clone()),
            );
        }
    }
    value
}

/// Build the structured payload for `resource_get`.
pub(crate) fn build_resource_fields(
    value: &Value,
    detailed: bool,
    now: DateTime<Utc>,
) -> Map<String, Value> {
    let resource = summarize_resource(value, now);
    let redacted = redact_for_agent(value, detailed);
    let object = if detailed {
        redacted
    } else {
        concise_object(redacted)
    };

    let mut fields = Map::new();
    fields.insert(
        "detail".to_string(),
        Value::String(if detailed { "detailed" } else { "concise" }.to_string()),
    );
    fields.insert(
        "resource".to_string(),
        serde_json::to_value(&resource).unwrap_or(Value::Null),
    );
    fields.insert("object".to_string(), object);
    fields.insert(
        "conditions".to_string(),
        Value::Array(extract_conditions(value)),
    );
    fields.insert("owners".to_string(), Value::Array(extract_owners(value)));
    fields.insert(
        "containers".to_string(),
        Value::Array(extract_containers(value)),
    );
    if !detailed {
        fields.insert(
            "note".to_string(),
            Value::String(
                "detail=concise omits spec/status from object; use detail=detailed for the full redacted object."
                    .to_string(),
            ),
        );
    }
    fields
}

fn concise_object(redacted: Value) -> Value {
    match redacted {
        Value::Object(mut map) => {
            map.remove("spec");
            map.remove("status");
            map.remove("data");
            map.remove("binaryData");
            Value::Object(map)
        }
        other => other,
    }
}

fn extract_conditions(value: &Value) -> Vec<Value> {
    let Some(conditions) = value
        .get("status")
        .and_then(|status| status.get("conditions"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    conditions
        .iter()
        .filter_map(|condition| {
            let object = condition.as_object()?;
            let mut compact = Map::new();
            for key in [
                "type",
                "status",
                "reason",
                "message",
                "lastTransitionTime",
                "lastUpdateTime",
                "observedGeneration",
            ] {
                let Some(field) = object.get(key) else {
                    continue;
                };
                if field.is_null() {
                    continue;
                }
                if key == "message"
                    && let Some(message) = field.as_str()
                {
                    compact.insert(key.to_string(), Value::String(redact_text(message)));
                    continue;
                }
                compact.insert(key.to_string(), field.clone());
            }
            Some(Value::Object(compact))
        })
        .collect()
}

fn extract_owners(value: &Value) -> Vec<Value> {
    let Some(owners) = value
        .get("metadata")
        .and_then(|metadata| metadata.get("ownerReferences"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    owners
        .iter()
        .filter_map(|owner| {
            let object = owner.as_object()?;
            let mut compact = Map::new();
            for key in [
                "apiVersion",
                "kind",
                "name",
                "uid",
                "controller",
                "blockOwnerDeletion",
            ] {
                if let Some(field) = object.get(key)
                    && !field.is_null()
                {
                    compact.insert(key.to_string(), field.clone());
                }
            }
            Some(Value::Object(compact))
        })
        .collect()
}

fn extract_containers(value: &Value) -> Vec<Value> {
    let Some(pod_spec) = value
        .get("spec")
        .filter(|spec| spec.get("containers").is_some() || spec.get("initContainers").is_some())
        .or_else(|| {
            value
                .get("spec")
                .and_then(|spec| spec.get("template"))
                .and_then(|template| template.get("spec"))
        })
    else {
        return Vec::new();
    };

    let mut containers = Vec::new();
    for (list_key, init, status_key) in [
        ("containers", false, "containerStatuses"),
        ("initContainers", true, "initContainerStatuses"),
    ] {
        let Some(list) = pod_spec.get(list_key).and_then(Value::as_array) else {
            continue;
        };
        for container in list {
            let name = container
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let mut entry = Map::new();
            entry.insert("name".to_string(), Value::String(name.to_string()));
            if let Some(image) = container.get("image").and_then(Value::as_str) {
                entry.insert("image".to_string(), Value::String(image.to_string()));
            }
            entry.insert("init".to_string(), Value::Bool(init));
            if let Some(status) = find_container_status(value, status_key, name) {
                if let Some(ready) = status.get("ready").and_then(Value::as_bool) {
                    entry.insert("ready".to_string(), Value::Bool(ready));
                }
                if let Some(restarts) = status.get("restartCount").and_then(Value::as_i64) {
                    entry.insert("restart_count".to_string(), json!(restarts));
                }
                if let Some(state) = container_state(status) {
                    entry.insert("state".to_string(), Value::String(state));
                }
            }
            containers.push(Value::Object(entry));
        }
    }
    containers
}

fn find_container_status<'a>(value: &'a Value, status_key: &str, name: &str) -> Option<&'a Value> {
    value
        .get("status")
        .and_then(|status| status.get(status_key))
        .and_then(Value::as_array)
        .and_then(|statuses| {
            statuses
                .iter()
                .find(|status| status.get("name").and_then(Value::as_str) == Some(name))
        })
}

fn container_state(status: &Value) -> Option<String> {
    let state = status.get("state")?;
    if let Some(waiting) = state.get("waiting").filter(|value| !value.is_null()) {
        let reason = waiting
            .get("reason")
            .and_then(Value::as_str)
            .unwrap_or("waiting");
        return Some(format!("waiting:{reason}"));
    }
    if let Some(terminated) = state.get("terminated").filter(|value| !value.is_null()) {
        let reason = terminated
            .get("reason")
            .and_then(Value::as_str)
            .unwrap_or("terminated");
        return Some(format!("terminated:{reason}"));
    }
    if state.get("running").is_some_and(|value| !value.is_null()) {
        return Some("running".to_string());
    }
    None
}

/// Compact pod metrics entry with human-readable quantities.
pub(crate) fn compact_pod_usage(usage: &PodUsage) -> Value {
    let containers: Vec<Value> = usage
        .containers
        .iter()
        .map(|container| {
            json!({
                "name": container.name,
                "cpu": format_cpu_millicores(container.cpu_millicores),
                "memory": format_memory_mib(container.memory_bytes),
            })
        })
        .collect();
    json!({
        "namespace": usage.namespace,
        "name": usage.name,
        "cpu": format_cpu_millicores(usage.cpu_millicores),
        "cpu_millicores": usage.cpu_millicores,
        "memory": format_memory_mib(usage.memory_bytes),
        "memory_bytes": usage.memory_bytes,
        "timestamp": usage.timestamp,
        "containers": containers,
    })
}

/// Compact node metrics entry with human-readable quantities.
pub(crate) fn compact_node_usage(usage: &NodeUsage) -> Value {
    json!({
        "name": usage.name,
        "cpu": format_cpu_millicores(usage.cpu_millicores),
        "cpu_millicores": usage.cpu_millicores,
        "memory": format_memory_mib(usage.memory_bytes),
        "memory_bytes": usage.memory_bytes,
        "timestamp": usage.timestamp,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use freelens_core::metrics::ContainerUsage;

    fn descriptor(kind: &str, api_version: &str) -> ResourceDescriptor {
        ResourceDescriptor {
            api_version: api_version.to_string(),
            group: String::new(),
            version: "v1".to_string(),
            kind: kind.to_string(),
            plural: format!("{}s", kind.to_ascii_lowercase()),
            namespaced: true,
            verbs: vec!["get".to_string(), "list".to_string()],
            short_names: Vec::new(),
        }
    }

    fn sample_pod() -> Value {
        json!({
            "apiVersion": "v1",
            "kind": "Pod",
            "metadata": {
                "name": "web-0",
                "namespace": "default",
                "creationTimestamp": "2026-12-20T00:00:00Z",
                "managedFields": [{"manager": "kubectl"}],
                "ownerReferences": [{
                    "apiVersion": "apps/v1",
                    "kind": "ReplicaSet",
                    "name": "web",
                    "uid": "rs-1",
                    "controller": true
                }]
            },
            "spec": {
                "containers": [{
                    "name": "app",
                    "image": "nginx:1.27",
                    "env": [{"name": "API_TOKEN", "value": "top-secret"}]
                }],
                "initContainers": [{"name": "init", "image": "busybox:1"}]
            },
            "status": {
                "phase": "Running",
                "conditions": [{
                    "type": "Ready",
                    "status": "True",
                    "reason": "ContainersReady",
                    "message": "token Bearer abcdefghijklmnop"
                }],
                "containerStatuses": [{
                    "name": "app",
                    "ready": true,
                    "restartCount": 2,
                    "state": {"running": {}}
                }],
                "initContainerStatuses": [{
                    "name": "init",
                    "ready": true,
                    "restartCount": 0,
                    "state": {"terminated": {"reason": "Completed"}}
                }]
            }
        })
    }

    #[test]
    fn with_type_meta_fills_missing_kind_and_api_version() {
        let value = json!({"metadata": {"name": "x"}});
        let shaped = with_type_meta(value, &descriptor("Pod", "v1"));
        assert_eq!(shaped["kind"], "Pod");
        assert_eq!(shaped["apiVersion"], "v1");
    }

    #[test]
    fn concise_resource_get_omits_spec_status_and_extracts_details() {
        let pod = sample_pod();
        let now = Utc::now();
        let fields = build_resource_fields(&pod, false, now);
        let resource = &fields["resource"];
        assert_eq!(resource["kind"], "Pod");
        assert_eq!(resource["name"], "web-0");
        let object = &fields["object"];
        assert!(object.get("spec").is_none());
        assert!(object.get("status").is_none());
        assert!(object["metadata"].get("managedFields").is_none());

        let conditions = fields["conditions"].as_array().expect("conditions array");
        assert_eq!(conditions.len(), 1);
        assert_eq!(conditions[0]["type"], "Ready");
        assert!(
            conditions[0]["message"]
                .as_str()
                .is_some_and(|msg| msg.contains("[REDACTED]"))
        );

        let owners = fields["owners"].as_array().expect("owners array");
        assert_eq!(owners.len(), 1);
        assert_eq!(owners[0]["kind"], "ReplicaSet");

        let containers = fields["containers"].as_array().expect("containers array");
        assert_eq!(containers.len(), 2);
        assert_eq!(containers[0]["name"], "app");
        assert_eq!(containers[0]["ready"], true);
        assert_eq!(containers[0]["restart_count"], 2);
        assert_eq!(containers[0]["state"], "running");
        assert_eq!(containers[1]["name"], "init");
        assert_eq!(containers[1]["init"], true);
        assert_eq!(containers[1]["state"], "terminated:Completed");
        assert_eq!(fields["detail"], "concise");
        assert!(fields.get("note").is_some());
    }

    #[test]
    fn detailed_resource_get_redacts_secret_values_and_token_env() {
        let pod = sample_pod();
        let fields = build_resource_fields(&pod, true, Utc::now());
        let object = &fields["object"];
        assert!(object.get("spec").is_some());
        assert!(object.get("status").is_some());
        let env = &object["spec"]["containers"][0]["env"];
        assert_eq!(env[0]["value"], "[REDACTED]");
        assert_eq!(fields["detail"], "detailed");
        assert!(fields.get("note").is_none());
    }

    #[test]
    fn secret_data_is_never_exposed() {
        let secret = json!({
            "apiVersion": "v1",
            "kind": "Secret",
            "metadata": {"name": "creds", "namespace": "default"},
            "type": "Opaque",
            "data": {"password": "c2VjcmV0"},
            "stringData": {"password": "plain"}
        });
        for detailed in [false, true] {
            let fields = build_resource_fields(&secret, detailed, Utc::now());
            let object = &fields["object"];
            assert!(object.get("data").is_none());
            assert!(object.get("stringData").is_none());
            assert_eq!(fields["resource"]["kind"], "Secret");
        }
    }

    #[test]
    fn configmap_concise_hides_data_and_detailed_redacts_secret_like_keys() {
        let config_map = json!({
            "apiVersion": "v1",
            "kind": "ConfigMap",
            "metadata": {"name": "cfg", "namespace": "default"},
            "data": {"API_TOKEN": "secret-value", "LOG_LEVEL": "info"},
            "binaryData": {"blob": "AA=="}
        });
        let concise = build_resource_fields(&config_map, false, Utc::now());
        assert!(concise["object"].get("data").is_none());
        assert!(concise["object"].get("binaryData").is_none());

        let detailed = build_resource_fields(&config_map, true, Utc::now());
        assert_eq!(detailed["object"]["data"]["API_TOKEN"], "[REDACTED]");
        assert_eq!(detailed["object"]["data"]["LOG_LEVEL"], "info");
        assert_eq!(detailed["object"]["binaryData"]["blob"], "AA==");
    }

    #[test]
    fn compact_metrics_format_quantities() {
        let pod = PodUsage {
            namespace: Some("default".to_string()),
            name: "web-0".to_string(),
            timestamp: Some("2026-12-20T00:00:00Z".to_string()),
            containers: vec![ContainerUsage {
                name: "app".to_string(),
                cpu_millicores: 250.0,
                memory_bytes: 128.0 * 1024.0 * 1024.0,
            }],
            cpu_millicores: 250.0,
            memory_bytes: 128.0 * 1024.0 * 1024.0,
        };
        let value = compact_pod_usage(&pod);
        assert_eq!(value["cpu"], "250m");
        assert_eq!(value["memory"], "128Mi");
        assert_eq!(value["containers"][0]["cpu"], "250m");

        let node = NodeUsage {
            name: "node-1".to_string(),
            timestamp: None,
            cpu_millicores: 1500.0,
            memory_bytes: 512.0 * 1024.0 * 1024.0,
        };
        let value = compact_node_usage(&node);
        assert_eq!(value["cpu"], "1500m");
        assert_eq!(value["memory"], "512Mi");
    }

    #[test]
    fn sanitize_json_value_redacts_secret_data_and_keys() {
        let value = json!({
            "status": "ok",
            "password": "hunter2",
            "nested": {
                "kind": "Secret",
                "apiVersion": "v1",
                "metadata": {"name": "creds"},
                "data": {"password": "c2VjcmV0"},
                "stringData": {"token": "plain"}
            },
            "message": "Authorization: Bearer abcdefghijklmnop"
        });
        let sanitized = sanitize_json_value(value);
        assert_eq!(sanitized["status"], "ok");
        assert_eq!(sanitized["password"], "[REDACTED]");
        assert!(sanitized["nested"].get("data").is_none());
        assert!(sanitized["nested"].get("stringData").is_none());
        assert!(
            sanitized["message"]
                .as_str()
                .is_some_and(|text| !text.contains("abcdefghijklmnop"))
        );
    }

    #[test]
    fn helm_values_are_redacted_and_bounded() {
        let yaml = "replicaCount: 2\npassword: hunter2\nimage:\n  tag: \"1.2.3\"\n";
        let redacted = redact_helm_values_yaml(yaml);
        assert!(!redacted.contains("hunter2"));
        assert!(redacted.contains("[REDACTED]"));
        assert!(redacted.contains("replicaCount"));

        let large = format!(
            "replicaCount: 2\nblob: {}\n",
            "y".repeat(MAX_HELM_VALUES_BYTES + 100)
        );
        let (bounded, truncated, omitted) = redact_and_bound_helm_values(&large);
        assert!(truncated);
        assert!(omitted > 0);
        assert!(bounded.contains("truncated"));
    }

    #[test]
    fn rollout_status_fields_summarize_workloads() {
        let deployment = json!({
            "apiVersion": "apps/v1",
            "kind": "Deployment",
            "metadata": {"name": "web", "namespace": "shop", "generation": 3},
            "spec": {"replicas": 3},
            "status": {
                "observedGeneration": 3,
                "replicas": 3,
                "updatedReplicas": 3,
                "readyReplicas": 3,
                "availableReplicas": 3,
                "conditions": [{
                    "type": "Available",
                    "status": "True",
                    "reason": "MinimumReplicasAvailable",
                    "message": "Deployment has minimum availability."
                }]
            }
        });
        let deployment_desc = descriptor("Deployment", "apps/v1");
        let summary = summarize_resource(&deployment, Utc::now());
        let fields = build_rollout_status_fields(&deployment_desc, &deployment, &summary);
        assert_eq!(fields["kind"], "Deployment");
        assert_eq!(fields["state"], "complete");
        assert_eq!(fields["rollout_complete"], true);
        assert_eq!(fields["counts"]["desired"], 3);
        assert_eq!(fields["counts"]["ready"], 3);
        assert_eq!(fields["conditions"][0]["type"], "Available");
        assert_eq!(fields["generation"], 3);
        assert_eq!(fields["observed_generation"], 3);

        let mut progressing = deployment.clone();
        progressing["status"]["readyReplicas"] = json!(2);
        let summary = summarize_resource(&progressing, Utc::now());
        let fields = build_rollout_status_fields(&deployment_desc, &progressing, &summary);
        assert_eq!(fields["state"], "in_progress");
        assert_eq!(fields["rollout_complete"], false);

        let sts = json!({
            "apiVersion": "apps/v1",
            "kind": "StatefulSet",
            "metadata": {"name": "db", "namespace": "shop"},
            "spec": {"replicas": 2},
            "status": {
                "readyReplicas": 2,
                "updatedReplicas": 2,
                "currentRevision": "db-2",
                "updateRevision": "db-2"
            }
        });
        let sts_desc = descriptor("StatefulSet", "apps/v1");
        let summary = summarize_resource(&sts, Utc::now());
        let fields = build_rollout_status_fields(&sts_desc, &sts, &summary);
        assert_eq!(fields["state"], "complete");
        assert_eq!(fields["counts"]["current_revision"], "db-2");

        let ds = json!({
            "apiVersion": "apps/v1",
            "kind": "DaemonSet",
            "metadata": {"name": "agent", "namespace": "kube-system"},
            "status": {
                "desiredNumberScheduled": 2,
                "currentNumberScheduled": 2,
                "updatedNumberScheduled": 1,
                "numberReady": 2,
                "numberAvailable": 2,
                "numberMisscheduled": 0
            }
        });
        let ds_desc = descriptor("DaemonSet", "apps/v1");
        let summary = summarize_resource(&ds, Utc::now());
        let fields = build_rollout_status_fields(&ds_desc, &ds, &summary);
        assert_eq!(fields["state"], "in_progress");
        assert_eq!(fields["counts"]["updated"], 1);
    }
}
