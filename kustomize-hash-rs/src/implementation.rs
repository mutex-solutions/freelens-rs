//! Core Rust implementation.

#![forbid(unsafe_code)]

use crate::js;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::fmt::Write as _;

#[rustfmt::skip] const MARKERS: [&str; 11] = ["$undefined", "$utf16", "$num", "$bigint", "$date", "$regexp", "$bytes", "$buffer", "$map", "$set", "$object"];
#[rustfmt::skip] const HIGH_MIN: u16 = u16::from_be_bytes([0xd8, 0x00]);

#[rustfmt::skip] fn marker(value: &Value) -> Option<(&str, &Value)> {
    let map = value.as_object()?;
    if map.len() != 1 { return None; }
    let (key, inner) = map.iter().next()?;
    MARKERS.contains(&key.as_str()).then_some((key.as_str(), inner))
}
#[rustfmt::skip] fn is_undefined(value: &Value) -> bool { matches!(marker(value), Some(("$undefined", _))) }
#[rustfmt::skip] fn is_nullish(value: &Value) -> bool { value.is_null() || is_undefined(value) }
#[rustfmt::skip] fn plain_map(value: &Value) -> Option<&Map<String, Value>> {
    let map = value.as_object()?;
    match marker(value) { Some(("$object", inner)) => inner.as_object(), Some(_) => None, None => Some(map) }
}
#[rustfmt::skip] fn get_prop<'a>(value: &'a Value, key: &str) -> Option<&'a Value> { plain_map(value)?.get(key) }
#[rustfmt::skip] fn is_js_object(value: &Value) -> bool {
    match value {
        Value::Object(_) => !matches!(marker(value), Some(("$undefined" | "$num" | "$utf16" | "$bigint", _))),
        _ => false,
    }
}
#[rustfmt::skip] fn num_from_marker(inner: &Value) -> f64 {
    match inner.as_str() {
        Some("NaN") => f64::NAN, Some("Infinity") => f64::INFINITY, Some("-Infinity") => f64::NEG_INFINITY,
        Some("-0") => -0.0, Some(other) => other.parse::<f64>().unwrap_or(f64::NAN), None => f64::NAN,
    }
}
#[rustfmt::skip] fn hex_char(n: u8) -> char {
    let ch = if n < 10 { (b'0' + n) as char } else { (b'a' + n - 10) as char };
    match ch { '0' => 'g', '1' => 'h', '3' => 'k', 'a' => 'm', 'e' => 't', other => other }
}

/// Implementation of `kustomizeHash`.
#[rustfmt::skip] pub fn kustomize_hash(resource: Value) -> Result<String, String> {
    if resource.is_null() { return Err("TypeError: Cannot read properties of null (reading 'data')".into()); }
    if is_undefined(&resource) { return Err("TypeError: Cannot read properties of undefined (reading 'data')".into()); }
    let data = match get_prop(&resource, "data") { Some(value) if !is_nullish(value) => value.clone(), _ => Value::String(String::new()) };
    let encoded = match get_prop(&resource, "kind") {
        Some(Value::String(kind)) if kind == "ConfigMap" => {
            let mut map = Map::new();
            map.insert("kind".into(), Value::String("ConfigMap".into()));
            map.insert("name".into(), Value::String(String::new()));
            map.insert("data".into(), data);
            if let Some(binary_data) = get_prop(&resource, "binaryData") && is_js_object(binary_data) { map.insert("binaryData".into(), binary_data.clone()); }
            Value::Object(map)
        }
        Some(Value::String(kind)) if kind == "Secret" => {
            let secret_type = match get_prop(&resource, "type") { Some(value) if !is_nullish(value) => value.clone(), _ => Value::String(String::new()) };
            let mut map = Map::new();
            map.insert("kind".into(), Value::String("Secret".into()));
            map.insert("type".into(), secret_type);
            map.insert("name".into(), Value::String(String::new()));
            map.insert("data".into(), data);
            if let Some(string_data) = get_prop(&resource, "stringData") && is_js_object(string_data) { map.insert("stringData".into(), string_data.clone()); }
            Value::Object(map)
        }
        Some(kind) => return Err(format!("TypeError: kustomizeHash supports only ConfigMap and Secret, not {}", js_to_string(kind))),
        None => return Err("TypeError: kustomizeHash supports only ConfigMap and Secret, not undefined".into()),
    };
    let mut json = String::new();
    go_json_marshal(&encoded, &mut json)?;
    let mut out = String::with_capacity(10);
    for &byte in Sha256::digest(json.as_bytes()).iter().take(5) { out.push(hex_char(byte >> 4)); out.push(hex_char(byte & 0xf)); }
    Ok(out)
}

#[rustfmt::skip] fn go_json_marshal(value: &Value, out: &mut String) -> Result<(), String> {
    match value {
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() { if index > 0 { out.push(','); } go_json_marshal(item, out)?; }
            out.push(']');
            Ok(())
        }
        Value::Object(map) => match marker(value) {
            Some(("$object", inner)) => marshal_object(inner.as_object().ok_or_else(|| "TypeError: invalid $object marker".to_string())?, out),
            Some(("$undefined", _)) => { out.push_str("null"); Ok(()) }
            Some(("$num", inner)) => {
                let number = num_from_marker(inner);
                if number.is_finite() { out.push_str(&js::number_to_string(number)); } else { out.push_str("null"); }
                Ok(())
            }
            Some(("$utf16", inner)) => marshal_utf16(inner, out),
            Some(("$bigint", _)) => Err("TypeError: Do not know how to serialize a BigInt".into()),
            Some(("$date" | "$regexp" | "$map" | "$set", _)) => { out.push_str("{}"); Ok(()) }
            Some(("$bytes" | "$buffer", inner)) => marshal_indexed(inner, out),
            _ => marshal_object(map, out),
        },
        Value::Null => { out.push_str("null"); Ok(()) }
        Value::Bool(flag) => { out.push_str(if *flag { "true" } else { "false" }); Ok(()) }
        Value::Number(number) => {
            match number.as_f64() { Some(value) if value.is_finite() => out.push_str(&js::number_to_string(value)), _ => out.push_str("null") }
            Ok(())
        }
        Value::String(text) => { write_json_string(text, out); Ok(()) }
    }
}

#[rustfmt::skip] fn marshal_object(map: &Map<String, Value>, out: &mut String) -> Result<(), String> {
    let mut entries: Vec<(&String, &Value)> = map.iter().filter(|(_, value)| !is_undefined(value)).collect();
    entries.sort_by(|left, right| left.0.cmp(right.0));
    out.push('{');
    for (index, (key, value)) in entries.iter().enumerate() {
        if index > 0 { out.push(','); }
        write_json_string(key, out);
        out.push(':');
        go_json_marshal(value, out)?;
    }
    out.push('}');
    Ok(())
}

#[rustfmt::skip] fn utf16_units(inner: &Value) -> Option<Vec<u16>> {
    inner.as_array()?.iter().map(|item| item.as_u64().and_then(|n| u16::try_from(n).ok())).collect()
}

#[rustfmt::skip] fn marshal_utf16(inner: &Value, out: &mut String) -> Result<(), String> {
    let units = utf16_units(inner).ok_or_else(|| "TypeError: invalid $utf16 marker".to_string())?;
    out.push('"');
    let mut index = 0;
    while index < units.len() {
        let unit = units[index];
        if let Some(low) = units.get(index + 1).copied() && (HIGH_MIN..=0xDBFF).contains(&unit) && (0xDC00..=0xDFFF).contains(&low) {
            if let Some(ch) = char::from_u32(0x10000 + ((u32::from(unit) - u32::from(HIGH_MIN)) << 10) + (u32::from(low) - 0xDC00)) { write_json_char(ch, out); }
            index += 2;
        } else if (HIGH_MIN..=0xDFFF).contains(&unit) {
            let _ = write!(out, "\\u{unit:04x}");
            index += 1;
        } else {
            if let Some(ch) = char::from_u32(u32::from(unit)) { write_json_char(ch, out); }
            index += 1;
        }
    }
    out.push('"');
    Ok(())
}

#[rustfmt::skip] fn marshal_indexed(inner: &Value, out: &mut String) -> Result<(), String> {
    let items = inner.as_array().ok_or_else(|| "TypeError: invalid byte marker".to_string())?;
    let mut entries: Vec<(String, String)> = items.iter().enumerate()
        .map(|(index, item)| (index.to_string(), match item.as_u64() { Some(number) => number.to_string(), None => "null".into() }))
        .collect();
    entries.sort_by(|left, right| left.0.cmp(&right.0));
    out.push('{');
    for (position, (key, value)) in entries.iter().enumerate() {
        if position > 0 { out.push(','); }
        write_json_string(key, out);
        out.push(':');
        out.push_str(value);
    }
    out.push('}');
    Ok(())
}

#[rustfmt::skip] fn write_json_string(text: &str, out: &mut String) {
    out.push('"');
    for ch in text.chars() { write_json_char(ch, out); }
    out.push('"');
}

#[rustfmt::skip] fn write_json_char(ch: char, out: &mut String) {
    match ch {
        '"' => out.push_str("\\\""), '\\' => out.push_str("\\\\"), '\u{08}' => out.push_str("\\b"), '\u{0c}' => out.push_str("\\f"),
        '\n' => out.push_str("\\n"), '\r' => out.push_str("\\r"), '\t' => out.push_str("\\t"), '<' => out.push_str("\\u003c"),
        '>' => out.push_str("\\u003e"), '&' => out.push_str("\\u0026"), '\u{2028}' => out.push_str("\\u2028"), '\u{2029}' => out.push_str("\\u2029"),
        c if (c as u32) < 0x20 => { let _ = write!(out, "\\u{:04x}", c as u32); }
        c => out.push(c),
    }
}

#[rustfmt::skip] fn js_to_string(value: &Value) -> String {
    match value {
        Value::Null => "null".into(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => number.as_f64().map_or_else(|| number.to_string(), js::number_to_string),
        Value::String(text) => text.clone(),
        Value::Array(items) => items.iter().map(|item| if is_nullish(item) { String::new() } else { js_to_string(item) }).collect::<Vec<_>>().join(","),
        Value::Object(_) => match marker(value) {
            Some(("$undefined", _)) => "undefined".into(),
            Some(("$num", inner)) => js::number_to_string(num_from_marker(inner)),
            Some(("$utf16", inner)) => utf16_units(inner).map(|units| String::from_utf16_lossy(&units)).unwrap_or_default(),
            Some(("$bigint", inner)) => inner.as_str().unwrap_or("0").into(),
            Some(("$map", _)) => "[object Map]".into(),
            Some(("$set", _)) => "[object Set]".into(),
            _ => "[object Object]".into(),
        },
    }
}

#[cfg(test)] #[rustfmt::skip] mod tests {
    use super::*;
    use serde_json::json;

    fn hash(resource: Value) -> Option<String> { kustomize_hash(resource).ok() }

    #[test] fn matches_kustomize_vectors() {
        let cases = [
            (json!({"kind": "ConfigMap"}), "6ct58987ht"),
            (json!({"kind": "ConfigMap", "data": {"one": ""}}), "9g67k2htb6"),
            (json!({"kind": "ConfigMap", "data": {"two": 2, "one": "", "three": 3}}), "7757f9kkct"),
            (json!({"kind": "ConfigMap", "binaryData": {"one": ""}}), "6mtk2m274t"),
            (json!({"kind": "ConfigMap", "data": {"one": ""}, "binaryData": {"two": ""}}), "698h7c7t9m"),
            (json!({"kind": "Secret", "type": "my-type"}), "5gmgkf8578"),
            (json!({"kind": "Secret", "type": "my-type", "data": {"two": 2, "one": "", "three": 3}}), "4gf75c7476"),
            (json!({"kind": "Secret", "type": "my-type", "data": {"one": ""}, "stringData": {"two": 2}}), "c4h4264gdb"),
            (json!({"kind": "ConfigMap", "data": {"query": "a < b && c > d"}}), "5d5fgfc647"),
            (json!({"kind": "Secret", "type": "Opaque", "data": {"z": "\u{2028}\u{2029}", "a": "<&>"}, "stringData": {"é": "x", "😀": "y", "～": "z"}}), "669462h8kc"),
            (json!({"kind": "ConfigMap", "data": {"b": "Grüße \"quoted\" \\ \t\n", "a": "x"}}), "4kb799b6d2"),
            (json!({"kind": "ConfigMap", "data": {"big": 1e21, "small": 0.0000001, "frac": 1.5, "t": true}}), "76k6bhg66g"),
        ];
        for (resource, expected) in cases { assert_eq!(hash(resource).as_deref(), Some(expected)); }
    }

    #[test] fn marshals_edge_values_like_go_json() {
        let emoji: Vec<u16> = "😀".encode_utf16().collect();
        let high = HIGH_MIN;
        let low = u16::from_be_bytes([0xdc, 0x00]);
        let mixed = [u16::from(b'a'), low, u16::from(b'b')];
        assert_eq!(hash(json!({"kind": "ConfigMap", "data": {"2": "two", "10": "ten", "é": "x", "～": "z", "😀": "y", "": "empty"}})).as_deref(), Some("4528fk7k9d"));
        assert_eq!(hash(json!({"kind": "ConfigMap", "data": {"n": {"$num": "NaN"}, "i": {"$num": "Infinity"}, "ni": {"$num": "-Infinity"}, "z": {"$num": "-0"}}})).as_deref(), Some("h7m89gb8t7"));
        assert_eq!(hash(json!({"kind": "ConfigMap", "data": {"lone": {"$utf16": [high]}, "pair": {"$utf16": emoji}, "mixed": {"$utf16": mixed}}})).as_deref(), Some("7d85h8gdkc"));
        assert_eq!(hash(json!({"kind": "ConfigMap", "data": {"a": {"$object": {"$undefined": true}}}})).as_deref(), Some("hgt568dmt7"));
        assert_eq!(hash(json!({"kind": "ConfigMap", "data": {"d": {"$date": "2020-01-02T03:04:05.000Z"}, "r": {"$regexp": {"source": "a+", "flags": "g"}}, "m": {"$map": [["a", 1]]}, "s": {"$set": [1]}}})).as_deref(), Some("995ft267b5"));
        assert_eq!(hash(json!({"kind": "ConfigMap", "data": {"u": {"$bytes": [1, 2, 255]}, "b": {"$buffer": [104, 105]}}})).as_deref(), Some("7kc5fk2hdh"));
        assert!(matches!(kustomize_hash(json!({"kind": "ConfigMap", "data": {"big": {"$bigint": "1"}}})), Err(ref e) if e == "TypeError: Do not know how to serialize a BigInt"));
    }

    #[test] fn ignores_name_and_non_object_fields() {
        assert_eq!(hash(json!({"kind": "ConfigMap", "metadata": {"name": "a"}})), hash(json!({"kind": "ConfigMap", "metadata": {"name": "b"}})));
        assert_eq!(hash(json!({"kind": "ConfigMap", "data": {"a": "1", "b": "2"}})), hash(json!({"kind": "ConfigMap", "data": {"b": "2", "a": "1"}})));
        assert_eq!(hash(json!({"kind": "ConfigMap", "binaryData": []})), hash(json!({"kind": "ConfigMap"})));
        assert_eq!(hash(json!({"kind": "ConfigMap", "binaryData": null})), hash(json!({"kind": "ConfigMap"})));
        assert_eq!(hash(json!({"kind": "Secret", "stringData": "x"})), hash(json!({"kind": "Secret"})));
        assert_eq!(hash(json!({"kind": "Secret", "type": null})), hash(json!({"kind": "Secret"})));
        assert_eq!(hash(json!({"kind": "ConfigMap", "data": {"a": {"$undefined": true}, "b": 1}})), hash(json!({"kind": "ConfigMap", "data": {"b": 1}})));
    }

    #[test] fn rejects_unsupported_kinds_and_nullish_resources() {
        assert_eq!(kustomize_hash(json!({"kind": "Deployment"})), Err("TypeError: kustomizeHash supports only ConfigMap and Secret, not Deployment".into()));
        assert_eq!(kustomize_hash(json!({"kind": null})), Err("TypeError: kustomizeHash supports only ConfigMap and Secret, not null".into()));
        assert_eq!(kustomize_hash(json!({"kind": ["ConfigMap", "Secret"]})), Err("TypeError: kustomizeHash supports only ConfigMap and Secret, not ConfigMap,Secret".into()));
        assert_eq!(kustomize_hash(json!({"kind": 5})), Err("TypeError: kustomizeHash supports only ConfigMap and Secret, not 5".into()));
        assert_eq!(kustomize_hash(Value::Null), Err("TypeError: Cannot read properties of null (reading 'data')".into()));
        assert_eq!(kustomize_hash(json!({"$undefined": true})), Err("TypeError: Cannot read properties of undefined (reading 'data')".into()));
    }
}
