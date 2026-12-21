//! Core Rust implementation.

#![forbid(unsafe_code)]

use crate::js::{as_number, is_undefined, number_to_string, string_units, utf16_string};
use serde_json::{Map, Value};

const BIGINT: &str = "TypeError: Do not know how to serialize a BigInt";
const EOLS: [char; 4] = ['\n', '\r', '\u{2028}', '\u{2029}'];

fn line_end(s: &str) -> usize {
    s.find(|c| EOLS.contains(&c)).unwrap_or(s.len())
}

fn bad(s: &str) -> bool {
    s.bytes().any(|b| matches!(b, b'/' | b'\\' | b'-'))
}

/// `kubectlOptionPrefix` (`/^\$?\.?(?<pathExpression>.*)/`): JS `.` stops at line terminators.
fn path_expression(json_path: &str) -> &str {
    let rest = json_path.strip_prefix('$').unwrap_or(json_path);
    let rest = rest.strip_prefix('.').unwrap_or(rest);
    &rest[..line_end(rest)]
}

/// `String.prototype.split(/(?<=\w)\./)`: `\w` is ASCII in JS and a match consumes the dot.
fn split_bare_dots(s: &str) -> Vec<&str> {
    let bytes = s.as_bytes();
    let (mut parts, mut start) = (Vec::new(), 0);
    for i in 1..bytes.len() {
        if bytes[i] == b'.' && (bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_') {
            parts.push(&s[start..i]);
            start = i + 1;
        }
    }
    parts.push(&s[start..]);
    parts
}

/// JS `String.prototype.replace` substitution patterns for a string search with no captures.
fn expand(template: &str, matched: &str, after: &str) -> String {
    let (mut out, mut chars) = (String::new(), template.chars().peekable());
    while let Some(c) = chars.next() {
        let next = if c == '$' { chars.next() } else { None };
        match (c, next) {
            ('$', Some('$')) => out.push('$'),
            ('$', Some('&')) => out.push_str(matched),
            ('$', Some('\'')) => out.push_str(after),
            ('$', Some('`')) => {}
            ('$', Some(other)) => out.extend(['$', other]),
            _ => out.push(c),
        }
    }
    out
}

fn to_index_notation(key: &str, first_item: bool) -> String {
    if !bad(key) {
        return format!("{}{key}", if first_item { "" } else { "." });
    }
    if !key.contains('[') {
        return format!("['{key}']");
    }
    let at = key[..line_end(key)].rfind('[');
    let prefix = at.map(|at| &key[..at]).filter(|p| bad(p));
    match prefix {
        Some(prefix) => {
            let template = format!("['{prefix}']");
            let head = if prefix.contains('$') {
                expand(&template, prefix, &key[prefix.len()..])
            } else {
                template
            };
            format!("{head}{}", &key[prefix.len()..])
        }
        None => format!(".{key}"),
    }
}

/// `tripleDotName` (`/\.\.\.(?<trailing>.)/g`) replaced with `..$<trailing>`.
fn triple_dot(s: &str) -> String {
    let (mut out, mut rest) = (String::new(), s);
    while let Some(c) = rest.chars().next() {
        let trailing = rest.strip_prefix("...").and_then(|a| a.chars().next());
        if let Some(t) = trailing.filter(|t| !EOLS.contains(t)) {
            out.push_str("..");
            out.push(t);
            rest = &rest[3 + t.len_utf8()..];
            continue;
        }
        out.push(c);
        rest = &rest[c.len_utf8()..];
    }
    out
}

/// Implementation of `convertKubectlJsonPathToNodeJsonPath`.
pub fn convert_kubectl_json_path_to_node_json_path(json_path: String) -> Result<String, String> {
    let mut path = path_expression(&json_path).to_string();
    if bad(&path) {
        path = split_bare_dots(&path)
            .into_iter()
            .enumerate()
            .map(|(i, part)| to_index_notation(part, i == 0))
            .collect();
    }
    if let Some(rest) = path.strip_suffix("..") {
        path = rest.to_string();
    }
    let path = triple_dot(&path);
    let start = if path.starts_with('[') { "$" } else { "$." };
    Ok(format!(
        "{start}{}",
        path.replace('\\', "").replace("[]", "[0]")
    ))
}

fn marker<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value.as_object().filter(|o| o.len() == 1)?.get(key)
}

fn units(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

fn format_array(items: &[Value]) -> Result<Vec<u16>, String> {
    let parts = items
        .iter()
        .map(format_value)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(parts.join(units(", ").as_slice()))
}

fn bigint_str(value: &Value) -> Option<&str> {
    marker(value, "$bigint").and_then(Value::as_str)
}

fn format_value(value: &Value) -> Result<Vec<u16>, String> {
    match value {
        Value::Null => Ok(Vec::new()),
        Value::Array(items) => format_array(items),
        _ if is_undefined(value) => Ok(Vec::new()),
        _ if string_units(value).is_some() => Ok(string_units(value).unwrap_or_default()),
        Value::Bool(b) => Ok(units(if *b { "true" } else { "false" })),
        _ if as_number(value).is_some() => Ok(units(&number_to_string(
            as_number(value).unwrap_or(f64::NAN),
        ))),
        _ if bigint_str(value).is_some() => Ok(units(bigint_str(value).unwrap_or(""))),
        _ => Ok(units(&to_json(value)?)),
    }
}

/// Implementation of `formatJSONValue`.
/// `$utf16` marker, which `index.cjs` turns into the exact JS string.
pub fn format_json_value(value: Value) -> Result<Value, String> {
    Ok(utf16_string(&format_value(&value)?))
}

fn number_text(n: f64) -> String {
    match n.is_finite() {
        true => number_to_string(n),
        false => "null".into(),
    }
}

fn json_string(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_default()
}

fn array_at<'a>(object: &'a Map<String, Value>, key: &str) -> &'a [Value] {
    let value = object.get(key).and_then(Value::as_array);
    value.map(Vec::as_slice).unwrap_or(&[])
}

fn array_json(items: &[Value]) -> Result<String, String> {
    let parts = items.iter().map(to_json).collect::<Result<Vec<_>, _>>()?;
    Ok(format!("[{}]", parts.join(",")))
}

fn to_json(value: &Value) -> Result<String, String> {
    match value {
        Value::Null => Ok("null".into()),
        Value::Bool(b) => Ok(if *b { "true" } else { "false" }.into()),
        Value::String(s) => Ok(json_string(s)),
        Value::Number(_) => Ok(number_text(as_number(value).unwrap_or(f64::NAN))),
        Value::Array(items) => array_json(items),
        Value::Object(o) => to_json_object(value, o),
    }
}

fn to_json_object(value: &Value, object: &Map<String, Value>) -> Result<String, String> {
    let Some((key, inner)) = (object.len() == 1).then(|| object.iter().next()).flatten() else {
        return plain_json(object);
    };
    match key.as_str() {
        "$object" => plain_json(inner.as_object().unwrap_or(object)),
        "$undefined" => Ok("null".into()),
        "$num" => Ok(number_text(as_number(value).unwrap_or(f64::NAN))),
        "$utf16" => Ok(utf16_json(&string_units(value).unwrap_or_default())),
        "$bigint" => Err(BIGINT.into()),
        "$date" => Ok(date_json(inner)),
        "$regexp" | "$map" | "$set" => Ok("{}".into()),
        "$bytes" => indexed_json(array_at(object, "$bytes")),
        "$buffer" => buffer_json(object),
        "$typed" => typed_json(inner),
        _ => plain_json(object),
    }
}

fn date_json(inner: &Value) -> String {
    match inner.as_str() {
        Some(text) if text != "Invalid" => json_string(text),
        _ => "null".into(),
    }
}

fn utf16_json(units: &[u16]) -> String {
    let mut out = String::from("\"");
    for item in char::decode_utf16(units.iter().copied()) {
        match item {
            Ok(c) => {
                let mut buf = [0u8; 4];
                let quoted = json_string(c.encode_utf8(&mut buf));
                if let Some(s) = quoted.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
                    out.push_str(s);
                }
            }
            Err(error) => out.push_str(&format!("\\u{:04x}", error.unpaired_surrogate())),
        }
    }
    out.push('"');
    out
}

fn number_item(item: &Value) -> Result<String, String> {
    match (as_number(item), bigint_str(item)) {
        (Some(n), _) => Ok(number_text(n)),
        (None, Some(_)) => Err(BIGINT.into()),
        (None, None) => Ok("null".into()),
    }
}

fn indexed_json(values: &[Value]) -> Result<String, String> {
    let mut parts = Vec::new();
    for (i, item) in values.iter().enumerate() {
        let key = i.to_string();
        parts.push(format!("{}:{}", json_string(&key), number_item(item)?));
    }
    Ok(format!("{{{}}}", parts.join(",")))
}

fn buffer_json(object: &Map<String, Value>) -> Result<String, String> {
    let values = array_at(object, "$buffer");
    let data = values
        .iter()
        .map(number_item)
        .collect::<Result<Vec<_>, _>>()?;
    let data = data.join(",");
    Ok(format!("{{\"type\":\"Buffer\",\"data\":[{data}]}}"))
}

fn typed_json(inner: &Value) -> Result<String, String> {
    let empty = Map::new();
    let typed = inner.as_object().unwrap_or(&empty);
    let kind = typed.get("kind").and_then(Value::as_str).unwrap_or("");
    if kind.contains("BigInt") {
        return Err(BIGINT.into());
    }
    indexed_json(array_at(typed, "values"))
}

fn plain_json(object: &Map<String, Value>) -> Result<String, String> {
    let mut parts = Vec::new();
    for (key, value) in object {
        if !is_undefined(value) {
            parts.push(format!("{}:{}", json_string(key), to_json(value)?));
        }
    }
    Ok(format!("{{{}}}", parts.join(",")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn c(s: &str) -> String {
        convert_kubectl_json_path_to_node_json_path(s.to_string()).unwrap_or_default()
    }

    fn f(v: Value) -> Value {
        format_json_value(v).unwrap_or(Value::Null)
    }

    #[test]
    fn converts_shorthands() {
        assert_eq!(c(".metadata.labels[].foo[]"), "$.metadata.labels[0].foo[0]");
        assert_eq!(c(".metadata.labels[].."), "$.metadata.labels[0]");
        assert_eq!(c("a-b[c.d-e]"), "$['a-b'][c['d-e]']");
        assert_eq!(c("a$&b-[c"), "$['aa$&b-b-'][c");
        assert_eq!(c("é.a-b"), "$['é.a-b']");
        assert_eq!(c("a😀-b.c"), "$['a😀-b'].c");
        assert_eq!(c("...."), "$..");
        assert_eq!(c(".a-x"), "$['a-x']");
    }

    #[test]
    fn formats_like_js() {
        assert_eq!(f(json!({"$undefined": true})), json!(""));
        assert_eq!(f(json!([{"$undefined": true}, 1])), json!(", 1"));
        assert_eq!(f(json!({"b": 2, "a": 1})), json!("{\"b\":2,\"a\":1}"));
        assert_eq!(f(json!({"a": {"$num": "NaN"}})), json!("{\"a\":null}"));
        assert_eq!(f(json!({"$object": {"a": 1}})), json!("{\"a\":1}"));
        assert_eq!(f(json!({"$date": "Invalid"})), json!("null"));
        assert_eq!(f(json!({"$bytes": [1, 2]})), json!("{\"0\":1,\"1\":2}"));
        assert_eq!(f(json!({"$bigint": "123"})), json!("123"));
        assert_eq!(f(json!(1e21)), json!("1e+21"));
        let split = json!({"a": {"$utf16": [0xD800]}});
        assert_eq!(f(split), json!("{\"a\":\"\\ud800\"}"));
        let buf = json!({"$buffer": [1, 2]});
        assert_eq!(f(buf), json!("{\"type\":\"Buffer\",\"data\":[1,2]}"));
        let err = format_json_value(json!({"a": {"$bigint": "1"}})).err();
        assert_eq!(err.as_deref(), Some(BIGINT));
    }
}
