//! Core Rust implementation.

#![forbid(unsafe_code)]

use crate::js::{as_number, is_undefined, number_to_string, string_units, undefined, utf16_string};
use serde_json::{Value, json};

const PLAIN_OBJECT: &str = "[object Object]";
const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

fn entity_error(target: &Value, key: &str) -> String {
    let kind = ["undefined", "null"][usize::from(target.is_null())];
    format!("TypeError: Cannot read properties of {kind} (reading '{key}')")
}

/// Reads a property of a JS value, throwing on `null` and `undefined` as JS does.
fn js_get(target: &Value, key: &str) -> Result<Value, String> {
    if target.is_null() || is_undefined(target) {
        return Err(entity_error(target, key));
    }
    Ok(match target {
        Value::Object(map) => map.get(key).cloned().unwrap_or_else(undefined),
        _ => undefined(),
    })
}

/// JS truthiness of a JSON/bridge value.
fn is_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::String(s) => !s.is_empty(),
        Value::Number(_) => as_number(value).is_some_and(|n| n != 0.0 && !n.is_nan()),
        Value::Array(_) => true,
        Value::Object(_) if is_undefined(value) => false,
        Value::Object(_) => {
            !string_units(value).is_some_and(|u| u.is_empty())
                && !as_number(value).is_some_and(|n| n == 0.0 || n.is_nan())
        }
    }
}

/// JS `String(value)` as UTF-16 code units, including `Array.prototype.toString`'s join.
fn js_string(value: &Value) -> Vec<u16> {
    match value {
        _ if is_undefined(value) => "undefined".encode_utf16().collect(),
        _ if string_units(value).is_some() => string_units(value).unwrap_or_default(),
        _ if as_number(value).is_some() => number_to_string(as_number(value).unwrap_or(f64::NAN))
            .encode_utf16()
            .collect(),
        Value::Null => "null".encode_utf16().collect(),
        Value::Bool(b) => b.to_string().encode_utf16().collect(),
        Value::Array(items) => items
            .iter()
            .enumerate()
            .flat_map(|(i, x)| {
                let sep = (i > 0).then(|| [u16::from(b',')]);
                let x = if x.is_null() || is_undefined(x) {
                    Vec::new()
                } else {
                    js_string(x)
                };
                sep.into_iter().flatten().chain(x)
            })
            .collect(),
        _ => PLAIN_OBJECT.encode_utf16().collect(),
    }
}

/// The `/^[a-z0-9]([-a-z0-9.]*[a-z0-9])?$/` pattern over JS UTF-16 units.
fn matches_node_name(units: &[u16]) -> bool {
    let edge = |u: u16| matches!(u, 0x61..=0x7a | 0x30..=0x39);
    let middle = |u: u16| edge(u) || matches!(u, 0x2d | 0x2e);
    match (units.first(), units.last()) {
        (Some(&first), Some(&last)) => {
            let skip = units.len().saturating_sub(2);
            edge(first) && edge(last) && units.iter().skip(1).take(skip).all(|u| middle(*u))
        }
        _ => false,
    }
}

/// Implementation of `nodeDrainTargetError`.
pub fn node_drain_target_error(target: Value) -> Result<Option<String>, String> {
    let node = js_get(&target, "node")?;
    let over = match &node {
        Value::Array(items) => items.len() > 253,
        _ => string_units(&node).is_some_and(|u| u.len() > 253),
    };
    if !is_truthy(&node) || over || !matches_node_name(&js_string(&node)) {
        return Ok(Some("Invalid node name.".to_string()));
    }
    let requested_at = js_get(&target, "requestedAt")?;
    let safe = as_number(&requested_at)
        .is_some_and(|n| n.is_finite() && n.fract() == 0.0 && n.abs() <= MAX_SAFE_INTEGER);
    if !safe {
        return Ok(Some("Invalid time of the request.".to_string()));
    }
    Ok(None)
}

/// Implementation of `nodeDrainQuery`.
pub fn node_drain_query(target: Value) -> Result<Value, String> {
    let node = js_get(&target, "node")?;
    let requested_at = js_get(&target, "requestedAt")?;
    let requested_at = utf16_string(&js_string(&requested_at));
    Ok(json!({"type": "node-drain", "drainNode": node, "requestedAt": requested_at}))
}

/// Implementation of `nodeDrainArgs`.
pub fn node_drain_args(node: String) -> Result<Vec<String>, String> {
    let mut args = vec!["drain".to_string(), node];
    args.extend(["--delete-emptydir-data", "--ignore-daemonsets", "--force"].map(str::to_string));
    Ok(args)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(node: Value, at: Value) -> Result<Option<String>, String> {
        node_drain_target_error(json!({"node": node, "requestedAt": at}))
    }

    fn some(text: &str) -> Result<Option<String>, String> {
        Ok(Some(text.to_string()))
    }

    #[test]
    fn queries_like_js() {
        let want = json!({"type": "node-drain", "drainNode": "n-1", "requestedAt": "12"});
        let got = node_drain_query(json!({"node": "n-1", "requestedAt": 12}));
        assert_eq!(got, Ok(want));
        let lone = json!({"$utf16": [55296]});
        let want = json!({"type": "node-drain", "drainNode": lone, "requestedAt": lone});
        let got = node_drain_query(json!({"node": lone, "requestedAt": lone}));
        assert_eq!(got, Ok(want));
        let want = json!({"type": "node-drain", "drainNode": undefined(), "requestedAt": "1,2,"});
        let got = node_drain_query(json!({"requestedAt": [1, 2, null]}));
        assert_eq!(got, Ok(want));
        let err = "TypeError: Cannot read properties of null (reading 'node')";
        assert_eq!(node_drain_query(Value::Null), Err(err.to_string()));
        assert!(node_drain_query(undefined()).is_err());
    }

    #[test]
    fn validates_like_js() {
        let bad_name = some("Invalid node name.");
        let bad_time = some("Invalid time of the request.");
        for (node, at) in [(json!("a.b-c9"), json!(0)), (json!(true), json!(1))] {
            assert_eq!(target(node, at), Ok(None));
        }
        for node in [json!(""), json!("A"), json!("a".repeat(254)), json!(null)] {
            assert_eq!(target(node, json!(1)), bad_name);
        }
        for at in [
            json!(1.5),
            json!(9007199254740992_u64),
            json!("1"),
            json!(null),
        ] {
            assert_eq!(target(json!("a"), at), bad_time);
        }
    }

    #[test]
    fn args_like_source() {
        let want = "drain|n-1|--delete-emptydir-data|--ignore-daemonsets|--force";
        let got = node_drain_args("n-1".into()).map(|v| v.join("|"));
        assert_eq!(got, Ok(want.into()));
    }
}
