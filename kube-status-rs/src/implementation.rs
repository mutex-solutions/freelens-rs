//! Core Rust implementation.

#![forbid(unsafe_code)]

use crate::js::{as_number, is_undefined, string_units};
use serde_json::Value;

/// The marker key of a JS value that the JSON bridge had to encode specially.
fn marker_key(value: &Value) -> Option<&str> {
    let map = value.as_object()?;
    if map.len() != 1 {
        return None;
    }
    let key = map.keys().next()?.as_str();
    matches!(
        key,
        "$undefined"
            | "$utf16"
            | "$num"
            | "$bigint"
            | "$date"
            | "$regexp"
            | "$bytes"
            | "$buffer"
            | "$map"
            | "$set"
            | "$object"
    )
    .then_some(key)
}

/// JS `typeof value === "object" && value !== null` for a bridged value.
fn is_js_object(value: &Value) -> bool {
    match value {
        Value::Array(_) => true,
        Value::Object(_) => !matches!(
            marker_key(value),
            Some("$undefined" | "$utf16" | "$num" | "$bigint")
        ),
        _ => false,
    }
}

/// JS `Object.prototype.hasOwnProperty.call(value, key)` for the fixed keys checked here.
fn has_own_property(value: &Value, key: &str) -> bool {
    match value {
        Value::Object(map) => map.contains_key(key),
        // Arrays own only numeric indices and `length`; none are checked here.
        _ => false,
    }
}

fn is_js_string(value: &Value) -> bool {
    string_units(value).is_some()
}

fn is_js_number(value: &Value) -> bool {
    as_number(value).is_some()
}

fn has_typed_property(value: &Value, key: &str, check: fn(&Value) -> bool) -> bool {
    has_own_property(value, key) && value.get(key).is_some_and(check)
}

fn has_optional_typed_property(value: &Value, key: &str, check: fn(&Value) -> bool) -> bool {
    if has_own_property(value, key) {
        return value
            .get(key)
            .is_none_or(|field| is_undefined(field) || check(field));
    }
    true
}

/// Implementation of `isKubeStatusData`.
pub fn is_kube_status_data(object: Value) -> Result<bool, String> {
    Ok(is_js_object(&object)
        && has_typed_property(&object, "kind", is_js_string)
        && has_typed_property(&object, "apiVersion", is_js_string)
        && has_typed_property(&object, "code", is_js_number)
        && (has_optional_typed_property(&object, "message", is_js_string)
            || has_optional_typed_property(&object, "reason", is_js_string)
            || has_optional_typed_property(&object, "status", is_js_string))
        && matches!(object.get("kind"), Some(Value::String(kind)) if kind == "Status"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn check(value: Value) -> bool {
        is_kube_status_data(value).unwrap_or(false)
    }

    #[test]
    fn rejects_non_objects_and_incomplete_shapes() {
        assert!(!check(Value::Null));
        assert!(!check(json!(true)));
        assert!(!check(json!(200)));
        assert!(!check(json!("Status")));
        assert!(!check(json!({"$undefined": true})));
        assert!(!check(json!({"$utf16": [83]})));
        assert!(!check(json!({"$num": "NaN"})));
        assert!(!check(json!({"$bigint": "200"})));
        assert!(!check(json!([])));
        assert!(!check(json!([1, 2])));
        assert!(!check(json!({})));
        assert!(!check(json!({"apiVersion": "v1", "code": 200})));
        assert!(!check(json!({"kind": "Status", "code": 200})));
        assert!(!check(json!({"kind": "Status", "apiVersion": "v1"})));
        assert!(!check(
            json!({"kind": "status", "apiVersion": "v1", "code": 200})
        ));
        assert!(!check(
            json!({"kind": "Status ", "apiVersion": "v1", "code": 200})
        ));
        assert!(!check(json!({"kind": 1, "apiVersion": "v1", "code": 200})));
        assert!(!check(
            json!({"kind": "Status", "apiVersion": 1, "code": 200})
        ));
        assert!(!check(
            json!({"kind": "Status", "apiVersion": "v1", "code": "200"})
        ));
        assert!(!check(
            json!({"kind": "Status", "apiVersion": "v1", "code": null})
        ));
        assert!(!check(
            json!({"kind": "Status", "apiVersion": "v1", "code": {"$undefined": true}})
        ));
    }

    #[test]
    fn accepts_status_shapes_with_optional_fields() {
        assert!(check(
            json!({"kind": "Status", "apiVersion": "v1", "code": 200})
        ));
        assert!(check(
            json!({"kind": "Status", "apiVersion": "", "code": 0})
        ));
        assert!(check(
            json!({"kind": "Status", "apiVersion": "v1", "code": -1, "status": "Failure"})
        ));
        assert!(check(
            json!({"kind": "Status", "apiVersion": "v1", "code": 1.5, "message": "ok", "reason": "x", "status": "y"})
        ));
        assert!(check(
            json!({"code": 1, "kind": "Status", "apiVersion": "v1", "extra": true})
        ));
        assert!(check(
            json!({"kind": "Status", "apiVersion": "v1", "code": {"$num": "NaN"}})
        ));
        assert!(check(
            json!({"kind": "Status", "apiVersion": "v1", "code": {"$num": "Infinity"},"status": "ok"})
        ));
        assert!(check(
            json!({"kind": "Status", "apiVersion": "v1", "code": {"$num": "-0"}})
        ));
        assert!(check(
            json!({"kind": "Status", "apiVersion": {"$utf16": [118, 1, 55296]}, "code": 1})
        ));
        assert!(check(
            json!({"kind": "Status", "apiVersion": "v1", "code": 1, "message": {"$utf16": [55296]}, "reason": 1, "status": 2})
        ));
    }

    #[test]
    fn optional_fields_apply_js_has_optional_typed_property_rules() {
        assert!(check(
            json!({"kind": "Status", "apiVersion": "v1", "code": 1, "message": 1})
        ));
        assert!(check(
            json!({"kind": "Status", "apiVersion": "v1", "code": 1, "message": 1, "reason": 2})
        ));
        assert!(check(
            json!({"kind": "Status", "apiVersion": "v1", "code": 1, "message": 1, "reason": 2, "status": "ok"})
        ));
        assert!(check(
            json!({"kind": "Status", "apiVersion": "v1", "code": 1, "message": "ok", "reason": 2, "status": 3})
        ));
        assert!(check(
            json!({"kind": "Status", "apiVersion": "v1", "code": 1, "message": {"$undefined": true}, "reason": 1, "status": 2})
        ));
        assert!(check(
            json!({"kind": "Status", "apiVersion": "v1", "code": 1, "message": 1, "reason": {"$undefined": true}, "status": 2})
        ));
        assert!(check(
            json!({"kind": "Status", "apiVersion": "v1", "code": 1, "message": 1, "reason": 2, "status": {"$undefined": true}})
        ));
        assert!(!check(
            json!({"kind": "Status", "apiVersion": "v1", "code": 1, "message": null, "reason": null, "status": null})
        ));
        assert!(!check(
            json!({"kind": "Status", "apiVersion": "v1", "code": 1, "message": 1, "reason": 2, "status": 3})
        ));
        assert!(!check(
            json!({"kind": "Status", "apiVersion": "v1", "code": 1, "message": false, "reason": 0, "status": {}})
        ));
        assert!(!check(
            json!({"kind": "Status", "apiVersion": "v1", "code": 1, "message": {"$object": {"$undefined": true}}, "reason": 1, "status": 2})
        ));
        assert!(!check(
            json!({"kind": "Status", "apiVersion": "v1", "code": 1, "message": 1, "reason": null, "status": null})
        ));
    }

    #[test]
    fn special_marker_objects_are_js_objects_without_status_keys() {
        assert!(!check(json!({"$date": "2020-01-01T00:00:00.000Z"})));
        assert!(!check(json!({"$map": [["kind", "Status"]]})));
        assert!(!check(json!({"$set": ["kind"]})));
        assert!(!check(
            json!({"$regexp": {"source": "Status", "flags": ""}})
        ));
    }
}
