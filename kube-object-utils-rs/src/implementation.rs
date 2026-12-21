//! Core Rust implementation.

#![forbid(unsafe_code)]

use crate::js::{as_number, is_undefined, number_to_string, string_units, utf16_string};
use serde_json::{Map, Value};

const RESOURCE_APPLIER_ANNOTATION_PREFIX: &str = "kubectl.kubernetes.io/last-applied-configuration";

/// Implementation of `filterOutResourceApplierAnnotations`.
pub fn filter_out_resource_applier_annotations(label: String) -> Result<Value, String> {
    Ok(Value::Bool(
        !label.starts_with(RESOURCE_APPLIER_ANNOTATION_PREFIX),
    ))
}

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

fn has_optional_string_property(map: &Map<String, Value>, key: &str) -> bool {
    match map.get(key) {
        None => true,
        Some(value) => is_undefined(value) || string_units(value).is_some(),
    }
}

/// Implementation of `isKubeJsonApiListMetadata`.
pub fn is_kube_json_api_list_metadata(object: Value) -> Result<bool, String> {
    let is_object = match &object {
        Value::Array(_) => true,
        Value::Object(_) => !matches!(
            marker_key(&object),
            Some("$undefined" | "$utf16" | "$num" | "$bigint")
        ),
        _ => false,
    };
    if !is_object {
        return Ok(false);
    }
    let Value::Object(map) = &object else {
        return Ok(true);
    };
    Ok(has_optional_string_property(map, "resourceVersion")
        && has_optional_string_property(map, "selfLink"))
}

/// JS truthiness for the values the bridge passes.
fn js_truthy(value: &Value) -> bool {
    if is_undefined(value) {
        return false;
    }
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::String(text) => !text.is_empty(),
        Value::Number(number) => number
            .as_f64()
            .is_some_and(|value| value != 0.0 && !value.is_nan()),
        Value::Array(_) => true,
        Value::Object(map) => {
            if map.len() == 1 {
                if let Some(units) = string_units(value) {
                    return !units.is_empty();
                }
                if let Some(number) = as_number(value) {
                    return number != 0.0 && !number.is_nan();
                }
                if let Some(bigint) = map.get("$bigint").and_then(Value::as_str) {
                    return bigint != "0";
                }
            }
            true
        }
    }
}

fn index_key(index: usize) -> Vec<u16> {
    index.to_string().encode_utf16().collect()
}

/// JS `Array.prototype.toString`: comma-joined elements, with null/undefined empty.
fn array_units(items: &[Value]) -> Vec<u16> {
    let mut out = Vec::new();
    for (index, item) in items.iter().enumerate() {
        if index > 0 {
            out.push(u16::from(b','));
        }
        if !item.is_null() && !is_undefined(item) {
            out.extend(js_units(item));
        }
    }
    out
}

/// `String(value)`, keeping UTF-16 code units so lone surrogates survive.
fn js_units(value: &Value) -> Vec<u16> {
    if is_undefined(value) {
        return "undefined".encode_utf16().collect();
    }
    if let Some(units) = string_units(value) {
        return units;
    }
    if let Some(number) = as_number(value) {
        return number_to_string(number).encode_utf16().collect();
    }
    match value {
        Value::Null => "null".encode_utf16().collect(),
        Value::Bool(flag) => flag.to_string().encode_utf16().collect(),
        Value::Number(number) => number
            .as_f64()
            .map_or_else(|| "NaN".to_string(), number_to_string)
            .encode_utf16()
            .collect(),
        Value::String(text) => text.encode_utf16().collect(),
        Value::Array(items) => array_units(items),
        Value::Object(map) => match marker_key(value) {
            Some("$bigint") => map
                .get("$bigint")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .encode_utf16()
                .collect(),
            Some("$regexp") => {
                let source = map
                    .get("$regexp")
                    .and_then(|regexp| regexp.get("source"))
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let flags = map
                    .get("$regexp")
                    .and_then(|regexp| regexp.get("flags"))
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                format!("/{source}/{flags}").encode_utf16().collect()
            }
            Some("$bytes" | "$buffer") => {
                let bytes = map
                    .get("$bytes")
                    .or_else(|| map.get("$buffer"))
                    .and_then(Value::as_array)
                    .map_or(&[][..], Vec::as_slice);
                array_units(bytes)
            }
            Some("$map") => "[object Map]".encode_utf16().collect(),
            Some("$set") => "[object Set]".encode_utf16().collect(),
            _ => "[object Object]".encode_utf16().collect(),
        },
    }
}

/// JS array-index property names sort first, in numeric order; others keep insertion order.
fn array_index(key: &str) -> Option<u64> {
    if key.is_empty() || key.len() > 10 || !key.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    if key.len() > 1 && key.starts_with('0') {
        return None;
    }
    let number = key.parse::<u64>().ok()?;
    (number <= 4_294_967_294).then_some(number)
}

fn ordered_keys(map: &Map<String, Value>) -> Vec<&String> {
    let mut indexed = Vec::new();
    let mut other = Vec::new();
    for key in map.keys() {
        match array_index(key) {
            Some(number) => indexed.push((number, key)),
            None => other.push(key),
        }
    }
    indexed.sort_by_key(|(number, _)| *number);
    indexed
        .into_iter()
        .map(|(_, key)| key)
        .chain(other)
        .collect()
}

fn keys_are_ordered(map: &Map<String, Value>) -> bool {
    let mut seen_other = false;
    let mut previous = None;
    for key in map.keys() {
        match array_index(key) {
            Some(number) => {
                if seen_other || previous.is_some_and(|value| number <= value) {
                    return false;
                }
                previous = Some(number);
            }
            None => seen_other = true,
        }
    }
    true
}

fn make_entry(key: &str, value: &Value) -> Value {
    if let Value::String(text) = value {
        let mut out = String::with_capacity(key.len() + 1 + text.len());
        out.push_str(key);
        out.push('=');
        out.push_str(text);
        return Value::String(out);
    }
    let mut units: Vec<u16> = key.encode_utf16().collect();
    units.push(u16::from(b'='));
    units.extend(js_units(value));
    utf16_string(&units)
}

fn indexed_entry(index: usize, value: &Value) -> Value {
    make_entry(&index.to_string(), value)
}

fn object_entries(map: &Map<String, Value>) -> Vec<Value> {
    if keys_are_ordered(map) {
        return map
            .iter()
            .map(|(key, value)| make_entry(key, value))
            .collect();
    }
    ordered_keys(map)
        .into_iter()
        .filter_map(|key| map.get(key).map(|value| make_entry(key, value)))
        .collect()
}

/// JS `Object.entries(value)` mapped to `` `${name}=${value}` `` strings.
fn entries(value: &Value) -> Vec<Value> {
    if let Some(units) = string_units(value) {
        return units
            .into_iter()
            .enumerate()
            .map(|(index, unit)| {
                let mut all = index_key(index);
                all.push(u16::from(b'='));
                all.push(unit);
                utf16_string(&all)
            })
            .collect();
    }
    match value {
        Value::Array(items) => items
            .iter()
            .enumerate()
            .map(|(index, item)| indexed_entry(index, item))
            .collect(),
        Value::Object(map) => {
            if let Some(inner) = map.get("$object").and_then(Value::as_object) {
                return object_entries(inner);
            }
            if let Some(bytes) = map
                .get("$bytes")
                .or_else(|| map.get("$buffer"))
                .and_then(Value::as_array)
            {
                return bytes
                    .iter()
                    .enumerate()
                    .map(|(index, byte)| indexed_entry(index, byte))
                    .collect();
            }
            match marker_key(value) {
                Some(
                    "$undefined" | "$utf16" | "$num" | "$bigint" | "$date" | "$regexp" | "$map"
                    | "$set",
                ) => Vec::new(),
                _ => object_entries(map),
            }
        }
        _ => Vec::new(),
    }
}

/// Implementation of `stringifyLabels`.
pub fn stringify_labels(labels: Option<Value>) -> Result<Vec<Value>, String> {
    let Some(labels) = labels else {
        return Ok(Vec::new());
    };
    if !js_truthy(&labels) {
        return Ok(Vec::new());
    }
    Ok(entries(&labels))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn is_metadata(value: Value) -> bool {
        is_kube_json_api_list_metadata(value).unwrap_or(false)
    }

    fn labels(value: Option<Value>) -> Vec<String> {
        stringify_labels(value)
            .map(|items| {
                items
                    .into_iter()
                    .map(|item| match item {
                        Value::String(text) => text,
                        other => format!("unexpected: {other}"),
                    })
                    .collect()
            })
            .unwrap_or_else(|error| vec![format!("error: {error}")])
    }

    #[test]
    fn filters_only_the_resource_applier_annotation_prefix() {
        let keep = |text: &str| {
            filter_out_resource_applier_annotations(text.to_string())
                .map(|value| value == Value::Bool(true))
                .unwrap_or(false)
        };
        assert!(!keep("kubectl.kubernetes.io/last-applied-configuration"));
        assert!(!keep(
            "kubectl.kubernetes.io/last-applied-configuration={\"a\":1}"
        ));
        assert!(!keep(
            "kubectl.kubernetes.io/last-applied-configuration-extra"
        ));
        assert!(keep("kubectl.kubernetes.io/last-applied"));
        assert!(keep(""));
        assert!(keep("KUBECTL.kubernetes.io/last-applied-configuration"));
        assert!(keep("example.com/label=value"));
    }

    #[test]
    fn checks_list_metadata_shape() {
        assert!(!is_metadata(Value::Null));
        assert!(!is_metadata(json!(false)));
        assert!(!is_metadata(json!(0)));
        assert!(!is_metadata(json!("metadata")));
        assert!(!is_metadata(json!({"$undefined": true})));
        assert!(!is_metadata(json!({"$utf16": [65]})));
        assert!(!is_metadata(json!({"$num": "NaN"})));
        assert!(is_metadata(json!([])));
        assert!(is_metadata(json!([1, "x"])));
        assert!(is_metadata(json!({})));
        assert!(is_metadata(json!({"resourceVersion": ""})));
        assert!(is_metadata(json!({"selfLink": "/api"})));
        assert!(is_metadata(
            json!({"resourceVersion": "1", "selfLink": "/api"})
        ));
        assert!(is_metadata(
            json!({"resourceVersion": {"$undefined": true}})
        ));
        assert!(is_metadata(json!({"resourceVersion": {"$utf16": [55296]}})));
        assert!(!is_metadata(json!({"resourceVersion": 1})));
        assert!(!is_metadata(json!({"selfLink": 1})));
        assert!(!is_metadata(json!({"resourceVersion": null})));
        assert!(!is_metadata(
            json!({"resourceVersion": "1", "selfLink": false})
        ));
        assert!(!is_metadata(json!({"resourceVersion": {}})));
        assert!(is_metadata(
            json!({"resourceVersion": "1", "selfLink": "/api", "x": {}})
        ));
    }

    #[test]
    fn stringifies_labels_with_js_object_order_and_values() {
        assert!(labels(None).is_empty());
        assert!(labels(Some(Value::Null)).is_empty());
        assert!(labels(Some(json!(false))).is_empty());
        assert!(labels(Some(json!(0))).is_empty());
        assert!(labels(Some(json!(""))).is_empty());
        assert!(labels(Some(json!({"$undefined": true}))).is_empty());
        assert_eq!(labels(Some(json!({}))), Vec::<String>::new());
        assert_eq!(
            labels(Some(json!({"app": "nginx", "env": "prod"}))),
            vec!["app=nginx", "env=prod"]
        );
        assert_eq!(
            labels(Some(
                json!({"b": "2", "a": "1", "10": "ten", "2": "two", "0": "zero"})
            )),
            vec!["0=zero", "2=two", "10=ten", "b=2", "a=1"]
        );
        assert_eq!(
            labels(Some(
                json!({"empty": "", "eq": "a=b", "unicode": "café ☃ 😀"})
            )),
            vec!["empty=", "eq=a=b", "unicode=café ☃ 😀"]
        );
    }

    #[test]
    fn stringifies_non_string_values_like_js() {
        assert_eq!(
            labels(Some(json!({"num": 1, "bool": true, "nul": null}))),
            vec!["num=1", "bool=true", "nul=null"]
        );
        assert_eq!(
            labels(Some(json!({"arr": [1, null, 2], "nested": [[1, 2], [3]]}))),
            vec!["arr=1,,2", "nested=1,2,3"]
        );
        assert_eq!(
            labels(Some(json!({"obj": {"a": 1}}))),
            vec!["obj=[object Object]"]
        );
        assert_eq!(labels(Some(json!(["a", "b"]))), vec!["0=a", "1=b"]);
        assert_eq!(labels(Some(json!("abc"))), vec!["0=a", "1=b", "2=c"]);
        assert_eq!(
            labels(Some(
                json!({"a": {"$undefined": true}, "b": {"$num": "NaN"}, "c": {"$num": "-0"}, "d": {"$num": "Infinity"}})
            )),
            vec!["a=undefined", "b=NaN", "c=0", "d=Infinity"]
        );
        assert_eq!(
            labels(Some(
                json!({"big": {"$bigint": "123456789012345678901234567890"}})
            )),
            vec!["big=123456789012345678901234567890"]
        );
    }

    #[test]
    fn escaped_objects_and_lone_surrogates_keep_js_meaning() {
        assert_eq!(
            labels(Some(json!({"$object": {"$undefined": true}}))),
            vec!["$undefined=true"]
        );
        assert_eq!(
            labels(Some(json!({"a": {"$object": {"$undefined": true}}}))),
            vec!["a=[object Object]"]
        );
        let split = match stringify_labels(Some(json!({"k": {"$utf16": [55296]}}))) {
            Ok(items) => items,
            Err(error) => vec![Value::String(error)],
        };
        assert_eq!(split, vec![json!({"$utf16": [107, 61, 55296]})]);
    }
}
