//! Redaction for agent-facing outputs (MCP, diagnosis, audit).

use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

const REDACTED: &str = "[REDACTED]";

fn is_secret_like_key(key: &str) -> bool {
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

fn strip_metadata(metadata: &mut serde_json::Map<String, Value>) {
    metadata.remove("managedFields");
    if let Some(Value::Object(annotations)) = metadata.get_mut("annotations") {
        annotations.remove("kubectl.kubernetes.io/last-applied-configuration");
    }
}

fn redact_containers(containers: &mut [Value]) {
    for container in containers {
        if let Some(env) = container.get_mut("env").and_then(Value::as_array_mut) {
            for entry in env {
                let Some(obj) = entry.as_object_mut() else {
                    continue;
                };
                let key_like = obj
                    .get("name")
                    .and_then(Value::as_str)
                    .is_some_and(is_secret_like_key);
                if key_like && obj.contains_key("value") {
                    obj.insert("value".to_string(), Value::String(REDACTED.to_string()));
                }
            }
        }
    }
}

fn redact_pod_specs(value: &mut Value) {
    if let Some(containers) = value
        .get_mut("spec")
        .and_then(|spec| spec.get_mut("containers"))
        .and_then(Value::as_array_mut)
    {
        redact_containers(containers);
    }
    if let Some(containers) = value
        .get_mut("spec")
        .and_then(|spec| spec.get_mut("initContainers"))
        .and_then(Value::as_array_mut)
    {
        redact_containers(containers);
    }
    if let Some(containers) = value
        .get_mut("spec")
        .and_then(|spec| spec.get_mut("template"))
        .and_then(|spec| spec.get_mut("spec"))
        .and_then(|spec| spec.get_mut("containers"))
        .and_then(Value::as_array_mut)
    {
        redact_containers(containers);
    }
    if let Some(containers) = value
        .get_mut("spec")
        .and_then(|spec| spec.get_mut("template"))
        .and_then(|spec| spec.get_mut("spec"))
        .and_then(|spec| spec.get_mut("initContainers"))
        .and_then(Value::as_array_mut)
    {
        redact_containers(containers);
    }
}

/// Redact sensitive fields from a Kubernetes object before showing it to an agent.
/// Secrets never expose `data`/`stringData`; ConfigMap data is omitted unless `detailed`.
pub fn redact_for_agent(value: &Value, detailed: bool) -> Value {
    let mut redacted = value.clone();
    let kind = redacted
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();

    if let Some(obj) = redacted.as_object_mut() {
        if let Some(Value::Object(metadata)) = obj.get_mut("metadata") {
            strip_metadata(metadata);
        }
        match kind.as_str() {
            "Secret" => {
                obj.remove("data");
                obj.remove("stringData");
            }
            "ConfigMap" => {
                if !detailed {
                    obj.remove("data");
                    obj.remove("binaryData");
                } else if let Some(Value::Object(data)) = obj.get_mut("data") {
                    for (key, value) in data.iter_mut() {
                        if is_secret_like_key(key) {
                            *value = Value::String(REDACTED.to_string());
                        }
                    }
                }
            }
            _ => {}
        }
    }
    match kind.as_str() {
        "Pod"
        | "Deployment"
        | "StatefulSet"
        | "DaemonSet"
        | "ReplicaSet"
        | "ReplicationController"
        | "Job"
        | "CronJob"
        | "PodTemplate" => {
            redact_pod_specs(&mut redacted);
        }
        _ => {}
    }
    redacted
}

/// Redact secret-looking content from log lines and error messages.
pub fn redact_text(text: &str) -> String {
    static PATTERNS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
        vec![
            Regex::new(r"(?i)\b(bearer|basic)\s+[A-Za-z0-9._~+/=-]{8,}")
                .expect("valid bearer regex"),
            Regex::new(r"\beyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{4,}\b")
                .expect("valid jwt regex"),
            Regex::new(r"\b(AKIA|ASIA)[0-9A-Z]{16}\b").expect("valid aws key regex"),
            Regex::new(r"-----BEGIN [A-Z ]*PRIVATE KEY-----").expect("valid pem regex"),
        ]
    });
    let mut output = text.to_string();
    for pattern in PATTERNS.iter() {
        output = pattern.replace_all(&output, REDACTED).into_owned();
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn strips_secret_data_and_managed_fields() {
        let secret = json!({
            "apiVersion": "v1",
            "kind": "Secret",
            "metadata": {
                "name": "s",
                "managedFields": [{"manager": "kubectl"}],
                "annotations": {"kubectl.kubernetes.io/last-applied-configuration": "{}", "keep": "yes"}
            },
            "type": "Opaque",
            "data": {"password": "c2VjcmV0"}
        });
        let redacted = redact_for_agent(&secret, false);
        assert!(redacted.get("data").is_none());
        assert!(redacted["metadata"].get("managedFields").is_none());
        assert!(
            redacted["metadata"]["annotations"]
                .get("kubectl.kubernetes.io/last-applied-configuration")
                .is_none()
        );
        assert_eq!(redacted["metadata"]["annotations"]["keep"], "yes");
    }

    #[test]
    fn redacts_secret_like_env_values() {
        let pod = json!({
            "apiVersion": "v1",
            "kind": "Pod",
            "metadata": {"name": "p"},
            "spec": {"containers": [{"name": "c", "env": [
                {"name": "API_TOKEN", "value": "abc"},
                {"name": "LOG_LEVEL", "value": "info"}
            ]}]}
        });
        let redacted = redact_for_agent(&pod, true);
        let env = &redacted["spec"]["containers"][0]["env"];
        assert_eq!(env[0]["value"], "[REDACTED]");
        assert_eq!(env[1]["value"], "info");
    }

    #[test]
    fn redacts_common_tokens_in_text() {
        let text = "Authorization: Bearer abcdefghijklmnop\nkey AKIAABCDEFGHIJKLMNOP";
        let redacted = redact_text(text);
        assert!(!redacted.contains("abcdefghijklmnop"));
        assert!(!redacted.contains("AKIAABCDEFGHIJKLMNOP"));
    }
}
