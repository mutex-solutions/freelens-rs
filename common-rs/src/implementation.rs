//! Core Rust implementation.

#![forbid(unsafe_code)]

use crate::js::{as_number, is_undefined, number_to_string, string_units, undefined};
use serde_json::{Value, json};

fn entity_error(target: &Value, key: &str) -> String {
    let kind = ["undefined", "null"][usize::from(target.is_null())];
    format!("TypeError: Cannot read properties of {kind} (reading '{key}')")
}

/// Reads a property of a JS value, throwing on `null` and `undefined` as JS does.
fn js_get(target: &Value, key: &str) -> Result<Value, String> {
    if target.is_null() || is_undefined(target) {
        return Err(entity_error(target, key));
    }
    match target {
        Value::Object(map) => Ok(map.get(key).cloned().unwrap_or_else(undefined)),
        _ => Ok(undefined()),
    }
}

fn element(value: &Value) -> String {
    match value.is_null() || is_undefined(value) {
        true => String::new(),
        false => js_to_string(value),
    }
}

/// JS `String(value)`, including `Array.prototype.toString`'s comma join.
fn js_to_string(value: &Value) -> String {
    if is_undefined(value) {
        return "undefined".to_string();
    }
    if let Some(units) = string_units(value) {
        return String::from_utf16_lossy(&units);
    }
    if let Some(n) = as_number(value) {
        return number_to_string(n);
    }
    match value {
        Value::Null => "null".to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Array(items) => items.iter().map(element).collect::<Vec<_>>().join(","),
        _ => "[object Object]".to_string(),
    }
}

/// JS truthiness for the JSON values the bridge passes.
fn is_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::String(s) => !s.is_empty(),
        Value::Number(n) => n.as_f64().is_some_and(|x| x != 0.0 && !x.is_nan()),
        Value::Array(_) => true,
        Value::Object(_) if is_undefined(value) => false,
        Value::Object(_) => {
            string_units(value).is_none_or(|u| !u.is_empty())
                && as_number(value).is_none_or(|n| n != 0.0 && !n.is_nan())
        }
    }
}

/// Reads `.length` and compares it with 253, throwing as JS does on `null`/`undefined`.
fn length_over_253(value: &Value) -> Result<bool, String> {
    if value.is_null() || is_undefined(value) {
        return Err(entity_error(value, "length"));
    }
    if let Some(units) = string_units(value) {
        return Ok(units.len() > 253);
    }
    match value {
        Value::Array(items) => Ok(items.len() > 253),
        Value::Object(map) => Ok(match map.get("length") {
            Some(Value::Number(n)) => n.as_f64().is_some_and(|x| x > 253.0),
            Some(Value::String(s)) => s.trim().parse::<f64>().is_ok_and(|x| x > 253.0),
            _ => false,
        }),
        _ => Ok(false),
    }
}

fn is_dns_chars(b: &[u8]) -> bool {
    if b.is_empty() || b[0] == b'-' || b[b.len() - 1] == b'-' {
        return false;
    }
    b.iter()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
}

/// RFC 1123 label, as the RFC 1123 label regex matches it.
fn is_dns_label(s: &str) -> bool {
    s.len() <= 63 && is_dns_chars(s.as_bytes())
}

/// RFC 1123 subdomain, as the RFC 1123 subdomain regex matches it.
fn is_dns_subdomain(s: &str) -> bool {
    !s.is_empty() && s.split('.').all(|label| is_dns_chars(label.as_bytes()))
}

fn pick(flag: bool, value: Value) -> Value {
    if flag { value } else { undefined() }
}

/// Implementation of `podTerminalQuery`.
pub fn pod_terminal_query(target: Value) -> Result<Value, String> {
    let mode = js_get(&target, "mode")?;
    let query_type = match js_to_string(&mode).as_str() {
        "exec" => Value::from("pod-exec"),
        "attach" => Value::from("pod-attach"),
        _ => undefined(),
    };
    let namespace = js_get(&target, "namespace")?;
    let pod = js_get(&target, "pod")?;
    let container = js_get(&target, "container")?;
    let container = pick(is_truthy(&container), container);
    let windows = js_get(&target, "windows")?;
    let os = pick(is_truthy(&windows), Value::from("windows"));
    let out = json!({"type": query_type, "namespace": namespace, "pod": pod, "container": container, "os": os});
    Ok(out)
}

fn invalid(what: &str, value: &str) -> Option<String> {
    Some(format!("invalid {what} name \"{value}\""))
}

/// Implementation of `podTerminalTargetError`.
pub fn pod_terminal_target_error(target: Value) -> Result<Option<String>, String> {
    let namespace = js_to_string(&js_get(&target, "namespace")?);
    if !is_dns_label(&namespace) {
        return Ok(invalid("namespace", &namespace));
    }
    let pod = js_get(&target, "pod")?;
    let pod_text = js_to_string(&pod);
    if length_over_253(&pod)? || !is_dns_subdomain(&pod_text) {
        return Ok(invalid("pod", &pod_text));
    }
    let container = js_get(&target, "container")?;
    if !is_undefined(&container) {
        let container = js_to_string(&container);
        if !is_dns_label(&container) {
            return Ok(invalid("container", &container));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queries_like_js() {
        let exec = json!({"mode": "exec", "namespace": "ns", "pod": "app", "container": "main", "windows": false});
        let want = json!({"type": "pod-exec", "namespace": "ns", "pod": "app", "container": "main", "os": undefined()});
        assert_eq!(pod_terminal_query(exec), Ok(want));
        let attach =
            json!({"mode": ["attach"], "namespace": null, "pod": 5, "container": "", "windows": 1});
        let want = json!({"type": "pod-attach", "namespace": null, "pod": 5, "container": undefined(), "os": "windows"});
        assert_eq!(pod_terminal_query(attach), Ok(want));
        let u = undefined();
        assert_eq!(pod_terminal_query(u.clone()), Err(entity_error(&u, "mode")));
        let null = Err(entity_error(&Value::Null, "mode"));
        assert_eq!(pod_terminal_query(Value::Null), null);
    }

    #[test]
    fn validates_like_js() {
        let ok = json!({"mode": "exec", "namespace": "default", "pod": "app-7d4b9.v2", "container": "main-1"});
        assert_eq!(pod_terminal_target_error(ok), Ok(None));
        let null_container = json!({"namespace": "default", "pod": "app", "container": null});
        assert_eq!(pod_terminal_target_error(null_container), Ok(None));
        let pod = "a".repeat(64);
        assert_eq!(
            pod_terminal_target_error(json!({"namespace": "default", "pod": pod})),
            Ok(None)
        );
        let pod = "a".repeat(254);
        let want = Ok(invalid("pod", &pod));
        assert_eq!(
            pod_terminal_target_error(json!({"namespace": "default", "pod": pod})),
            want
        );
        let ns = json!({"namespace": "--kubeconfig=/tmp/x", "pod": "app"});
        let want = Ok(Some(
            "invalid namespace name \"--kubeconfig=/tmp/x\"".to_string(),
        ));
        assert_eq!(pod_terminal_target_error(ns), want);
        let pod = json!({"namespace": "default", "pod": "-it"});
        let want = Ok(Some("invalid pod name \"-it\"".to_string()));
        assert_eq!(pod_terminal_target_error(pod), want);
        let container = json!({"namespace": "default", "pod": "app", "container": "main.v1"});
        let want = Ok(Some("invalid container name \"main.v1\"".to_string()));
        assert_eq!(pod_terminal_target_error(container), want);
        let obj = json!({"namespace": {}, "pod": "app"});
        assert_eq!(
            pod_terminal_target_error(obj),
            Ok(invalid("namespace", "[object Object]"))
        );
        let u = undefined();
        let want = Err(entity_error(&Value::Null, "namespace"));
        assert_eq!(pod_terminal_target_error(Value::Null), want);
        let want = Err(entity_error(&u, "namespace"));
        assert_eq!(pod_terminal_target_error(u.clone()), want);
        let want = Err(entity_error(&Value::Null, "length"));
        assert_eq!(
            pod_terminal_target_error(json!({"namespace": "default", "pod": null})),
            want
        );
        let want = Err(entity_error(&u, "length"));
        assert_eq!(
            pod_terminal_target_error(json!({"namespace": "default"})),
            want
        );
    }
}
