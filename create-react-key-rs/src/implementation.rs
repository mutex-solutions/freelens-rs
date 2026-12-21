//! Core Rust implementation.

#![forbid(unsafe_code)]

use crate::js;
use serde_json::{Map, Value};
use std::fmt::Write as _;

#[rustfmt::skip] const MARKERS: [&str; 11] = ["$undefined", "$utf16", "$num", "$bigint", "$date", "$regexp", "$bytes", "$buffer", "$map", "$set", "$object"];
#[rustfmt::skip] fn marker(value: &Value) -> Option<(&str, &Value)> { let map = value.as_object()?; if map.len() != 1 { return None; } let (key, inner) = map.iter().next()?; MARKERS.contains(&key.as_str()).then_some((key.as_str(), inner)) }
#[rustfmt::skip] fn is_undefined(value: &Value) -> bool { matches!(marker(value), Some(("$undefined", _))) }

// JSON.stringify escapes double quotes, backslashes, control characters and unpaired surrogates;
// every other character (including U+2028, U+2029 and non-ASCII text) is written as UTF-8.
#[rustfmt::skip] fn write_json_char(ch: char, out: &mut String) { match ch { '"' => out.push_str("\\\""), '\\' => out.push_str("\\\\"), '\u{08}' => out.push_str("\\b"), '\u{0c}' => out.push_str("\\f"), '\n' => out.push_str("\\n"), '\r' => out.push_str("\\r"), '\t' => out.push_str("\\t"), c if (c as u32) < 0x20 => { let _ = write!(out, "\\u{:04x}", c as u32); } c => out.push(c) } }
#[rustfmt::skip] fn write_json_string(text: &str, out: &mut String) { out.push('"'); for ch in text.chars() { write_json_char(ch, out); } out.push('"'); }

#[rustfmt::skip] fn marshal_utf16(inner: &Value, out: &mut String) -> Result<(), String> {
    let err = || "TypeError: invalid $utf16 marker".to_string();
    let units: Vec<u16> = inner.as_array().ok_or_else(err)?.iter().map(|item| item.as_u64().and_then(|n| u16::try_from(n).ok()).ok_or_else(err)).collect::<Result<_, _>>()?;
    out.push('"'); let mut index = 0;
    while index < units.len() {
        let unit = units[index];
        if let Some(low) = units.get(index + 1).copied() && (0xD800..=0xDBFF).contains(&unit) && (0xDC00..=0xDFFF).contains(&low) { if let Some(ch) = char::from_u32(0x10000 + ((u32::from(unit) - 0xD800) << 10) + (u32::from(low) - 0xDC00)) { write_json_char(ch, out); } index += 2; }
        else { if (0xD800..=0xDFFF).contains(&unit) { let _ = write!(out, "\\u{unit:04x}"); } else if let Some(ch) = char::from_u32(u32::from(unit)) { write_json_char(ch, out); } index += 1; }
    }
    out.push('"'); Ok(())
}

#[rustfmt::skip] fn write_numbers(items: &[Value], out: &mut String) { out.push('['); for (index, item) in items.iter().enumerate() { if index > 0 { out.push(','); } match item.as_u64() { Some(number) => { let _ = write!(out, "{number}"); } None => out.push_str("null") } } out.push(']'); }

// Object properties whose value is `undefined` are omitted; map order is JS property order.
#[rustfmt::skip] fn marshal_object(map: &Map<String, Value>, out: &mut String) -> Result<(), String> { out.push('{'); let mut first = true; for (key, value) in map { if !is_undefined(value) { if !first { out.push(','); } first = false; write_json_string(key, out); out.push(':'); marshal(value, out)?; } } out.push('}'); Ok(()) }

// JS `JSON.stringify` over the bridge's value markers (the algorithm hashes the JSON text, so
// every byte of it must match the expected behavior).
#[rustfmt::skip] fn marshal(value: &Value, out: &mut String) -> Result<(), String> {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(flag) => out.push_str(if *flag { "true" } else { "false" }),
        Value::Number(number) => match number.as_f64() { Some(x) if x.is_finite() => out.push_str(&js::number_to_string(x)), _ => out.push_str("null") },
        Value::String(text) => write_json_string(text, out),
        Value::Array(items) => { out.push('['); for (index, item) in items.iter().enumerate() { out.push_str(if index == 0 { "" } else { "," }); if is_undefined(item) { out.push_str("null"); } else { marshal(item, out)?; } } out.push(']'); }
        Value::Object(map) => match marker(value) {
            Some(("$undefined", _)) => out.push_str("null"),
            Some(("$num", inner)) => match inner.as_str() { Some("-0") => out.push('0'), Some(other) => match other.parse::<f64>() { Ok(x) if x.is_finite() => out.push_str(&js::number_to_string(x)), _ => out.push_str("null") }, None => out.push_str("null") },
            Some(("$utf16", inner)) => marshal_utf16(inner, out)?,
            Some(("$bigint", _)) => return Err("TypeError: Do not know how to serialize a BigInt".to_string()),
            Some(("$date", inner)) => match inner.as_str() { Some("Invalid") | None => out.push_str("null"), Some(text) => write_json_string(text, out) },
            Some(("$regexp" | "$map" | "$set", _)) => out.push_str("{}"),
            Some(("$bytes", inner)) => match inner.as_array() { Some(items) => { out.push('{'); for (index, item) in items.iter().enumerate() { if index > 0 { out.push(','); } let _ = write!(out, "\"{index}\":"); match item.as_u64() { Some(number) => { let _ = write!(out, "{number}"); } None => out.push_str("null") } } out.push('}'); } None => out.push_str("{}") },
            Some(("$buffer", inner)) => { out.push_str("{\"type\":\"Buffer\",\"data\":"); match inner.as_array() { Some(items) => write_numbers(items, out), None => out.push_str("[]") } out.push('}'); }
            Some(("$object", inner)) => match inner.as_object() { Some(inner_map) => marshal_object(inner_map, out)?, None => marshal_object(map, out)? },
            _ => marshal_object(map, out)?,
        },
    }
    Ok(())
}

// cyrb64 over the UTF-16 code units of the JSON text.
#[rustfmt::skip] fn cyrb64(json: &str) -> String {
    let (mut h1, mut h2): (u32, u32) = (0xdead_beef, 0x41c6_ce57);
    for ch in json.encode_utf16() {
        let ch = u32::from(ch);
        h1 = (h1 ^ ch).wrapping_mul(0x9e37_79b1);
        h2 = (h2 ^ ch).wrapping_mul(0x5f35_6495);
    }
    h1 = (h1 ^ (h1 >> 16)).wrapping_mul(0x85eb_ca6b);
    h1 ^= (h2 ^ (h2 >> 13)).wrapping_mul(0xc2b2_ae35);
    h2 = (h2 ^ (h2 >> 16)).wrapping_mul(0x85eb_ca6b);
    h2 ^= (h1 ^ (h1 >> 13)).wrapping_mul(0xc2b2_ae35);
    format!("{h2:08x}{h1:08x}")
}

/// Implementation of `createReactKey`.
#[rustfmt::skip] pub fn create_react_key(data: Value) -> Result<String, String> { if is_undefined(&data) { return Err("TypeError: Cannot create a key for a value that JSON.stringify does not serialize: undefined".to_string()); } let mut json = String::new(); marshal(&data, &mut json)?; Ok(cyrb64(&json)) }

#[cfg(test)] #[rustfmt::skip] mod tests {
    use super::*;
    use serde_json::json;

    fn hash(value: Value) -> Option<String> { create_react_key(value).ok() }

    #[test] fn hashes_json_stringify_output() {
        assert_eq!(hash(json!(null)).as_deref(), Some("9b55e0da69fcb93a")); assert_eq!(hash(json!(true)).as_deref(), Some("08956a4c870bf5f4"));
        assert_eq!(hash(json!(0)).as_deref(), Some("eb2b2475ab050fb7")); assert_eq!(hash(json!(-0.0)).as_deref(), Some("eb2b2475ab050fb7"));
        assert_eq!(hash(json!({})).as_deref(), Some("f6bbc27f5a56d1e7")); assert_eq!(hash(json!([])).as_deref(), Some("d095202279b28c9e"));
        assert_eq!(hash(json!({"a": 1, "b": 2})).as_deref(), Some("1cda603954381c33")); assert_eq!(hash(json!({"a": 1, "b": [2, 3]})).as_deref(), Some("63f423c6339a58f7"));
    }

    #[test] fn handles_non_finite_and_special_numbers() {
        for marker in ["NaN", "Infinity", "-Infinity"] { assert_eq!(hash(json!({"$num": marker})), hash(json!(null))); }
        assert_eq!(hash(json!({"$num": "-0"})), hash(json!(0))); assert_eq!(hash(json!({"$num": "1.5"})), hash(json!(1.5)));
        assert_eq!(hash(json!([1e21, 1e-7, 0.1])).as_deref(), Some("d3b4600a35dbcb3a"));
    }

    #[test] fn escapes_strings_and_lone_surrogates() {
        assert_eq!(hash(json!("a\u{0000}b\u{0001}c\n\t\r\u{0008}\u{000c}")).as_deref(), Some("042a0fc7d40f2843"));
        assert_eq!(hash(json!({"$utf16": [0xD800]})).as_deref(), Some("3a36c913509f22d0")); assert_eq!(hash(json!({"$utf16": [97, 0xD800, 98]})).as_deref(), Some("7483d3f707ac34a3"));
        assert_eq!(hash(json!({"$utf16": [55357, 56832]})), hash(json!("😀"))); assert_eq!(hash(json!({"$utf16": [0xDC00]})).as_deref(), Some("6084c5162b38ce9c"));
    }

    #[test] fn omits_undefined_and_throws_for_top_level_and_bigint() {
        assert_eq!(create_react_key(json!({"$undefined": true})), Err("TypeError: Cannot create a key for a value that JSON.stringify does not serialize: undefined".into()));
        assert_eq!(hash(json!({"a": {"$undefined": true}, "b": 1})), hash(json!({"b": 1}))); assert_eq!(hash(json!([1, {"$undefined": true}, 3])), hash(json!([1, null, 3])));
        assert_eq!(create_react_key(json!({"$bigint": "1"})), Err("TypeError: Do not know how to serialize a BigInt".into()));
        assert_eq!(create_react_key(json!({"a": {"$bigint": "1"}})), Err("TypeError: Do not know how to serialize a BigInt".into()));
    }

    #[test] fn handles_object_dates_and_typed_values() {
        assert_eq!(hash(json!({"$object": {"$undefined": true}})).as_deref(), Some("8f994ab29087bbe2")); assert_eq!(hash(json!({"$date": "2020-01-02T03:04:05.000Z"})).as_deref(), Some("2cd19e89f25c7b54"));
        assert_eq!(hash(json!({"$date": "Invalid"})), hash(json!(null))); assert_eq!(hash(json!({"$date": "Invalid"})).as_deref(), Some("9b55e0da69fcb93a"));
        for value in [json!({"$regexp": {"source": "a+", "flags": "g"}}), json!({"$map": [["a", 1]]}), json!({"$set": [1, 2]})] { assert_eq!(hash(value), hash(json!({}))); }
        assert_eq!(hash(json!({"$bytes": [1, 2, 255]})).as_deref(), Some("357e57b3631ddbd8")); assert_eq!(hash(json!({"$buffer": [104, 105]})).as_deref(), Some("9468d37d2715ddd6"));
        assert_eq!(hash(json!({"a": {"$object": {"$undefined": true}}})).as_deref(), Some("894abf55abb08c1b")); assert_eq!(hash(json!({"$bytes": []})), hash(json!({})));
    }
}
