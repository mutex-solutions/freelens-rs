//! Unified text/JSON/YAML diffs used in approval plans.

use serde_json::Value;

use crate::error::{CoreError, Result};

/// Render a unified diff between two texts (current -> planned).
pub fn unified_diff(old: Option<&str>, new: &str) -> String {
    let old = old.unwrap_or("");
    if old.trim() == new.trim() {
        return String::new();
    }
    similar::TextDiff::from_lines(old, new)
        .unified_diff()
        .context_radius(3)
        .header("current", "planned")
        .to_string()
}

/// Convert JSON to pretty YAML for approval diffs.
pub fn value_to_yaml(value: &Value) -> Result<String> {
    serde_yaml_ng::to_string(value).map_err(CoreError::from)
}

/// Redact Secrets before showing object diffs to approvers.
pub fn yaml_for_approval(value: &Value) -> Result<String> {
    let kind = value.get("kind").and_then(Value::as_str).unwrap_or("");
    let detailed = kind != "Secret";
    let redacted = crate::redact::redact_for_agent(value, detailed);
    value_to_yaml(&redacted)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn generates_unified_diff() {
        let diff = unified_diff(Some("a: 1\nb: 2\n"), "a: 1\nb: 3\n");
        assert!(diff.contains("-b: 2"));
        assert!(diff.contains("+b: 3"));
        assert!(unified_diff(Some("same\n"), "same\n").is_empty());
    }

    #[test]
    fn redacts_secret_yaml() {
        let secret = json!({
            "apiVersion": "v1",
            "kind": "Secret",
            "metadata": {"name": "s"},
            "data": {"password": "c2VjcmV0"}
        });
        let yaml = yaml_for_approval(&secret).expect("yaml");
        assert!(!yaml.contains("c2VjcmV0"));
        assert!(yaml.contains("kind: Secret"));
    }
}
