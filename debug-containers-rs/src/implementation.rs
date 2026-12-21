//! Core Rust implementation.

#![forbid(unsafe_code)]

use crate::js::{as_number, is_undefined, number_to_string, string_units, undefined};
use serde_json::{Map, Value};

const PROFILES: [&str; 6] = [
    "general",
    "baseline",
    "restricted",
    "netadmin",
    "sysadmin",
    "legacy",
];
const MAX_CUSTOM: usize = 64 * 1024;
const HYPHEN: u16 = b'-' as u16;
const DOT: u16 = b'.' as u16;
const ENV_MAP_ERROR: &str =
    "TypeError: (spec.env ?? []).map is not a function or its return value is not iterable";

fn type_error(target: &Value, key: &str) -> String {
    let kind = if target.is_null() {
        "null"
    } else {
        "undefined"
    };
    format!("TypeError: Cannot read properties of {kind} (reading '{key}')")
}

fn js_get(target: &Value, key: &str) -> Result<Value, String> {
    if target.is_null() || is_undefined(target) {
        return Err(type_error(target, key));
    }
    match target {
        Value::Object(map) => Ok(map.get(key).cloned().unwrap_or_else(undefined)),
        _ => Ok(undefined()),
    }
}

fn js_to_string(value: &Value) -> String {
    if is_undefined(value) {
        return "undefined".into();
    }
    if let Some(units) = string_units(value) {
        return String::from_utf16_lossy(&units);
    }
    if let Some(n) = as_number(value) {
        return number_to_string(n);
    }
    match value {
        Value::Null => "null".into(),
        Value::Bool(b) => b.to_string(),
        Value::Array(items) => items
            .iter()
            .map(|item| {
                if item.is_null() || is_undefined(item) {
                    String::new()
                } else {
                    js_to_string(item)
                }
            })
            .collect::<Vec<_>>()
            .join(","),
        _ => "[object Object]".into(),
    }
}

fn js_truthy(value: &Value) -> bool {
    if is_undefined(value) {
        return false;
    }
    if let Some(units) = string_units(value) {
        return !units.is_empty();
    }
    if let Some(n) = as_number(value) {
        return n != 0.0 && !n.is_nan();
    }
    !matches!(value, Value::Null | Value::Bool(false))
}

fn js_units(value: &Value) -> Vec<u16> {
    string_units(value).unwrap_or_else(|| js_to_string(value).encode_utf16().collect())
}

fn is_alnum(unit: u16) -> bool {
    matches!(unit, 0x61..=0x7a | 0x30..=0x39)
}

fn name_pattern(value: &Value, allow_dot: bool, max_len: Option<usize>) -> bool {
    let units = js_units(value);
    let (Some(&first), Some(&last)) = (units.first(), units.last()) else {
        return false;
    };
    if max_len.is_some_and(|max| units.len() > max) || !is_alnum(first) || !is_alnum(last) {
        return false;
    }
    units.len() == 1
        || units[1..units.len() - 1]
            .iter()
            .all(|&u| is_alnum(u) || u == HYPHEN || (allow_dot && u == DOT))
}

fn bad_name(value: &Value, allow_dot: bool, max_len: Option<usize>) -> bool {
    !js_truthy(value) || !name_pattern(value, allow_dot, max_len)
}

/// JS `\s`: WhiteSpace + LineTerminator (not U+0085, not U+180E; includes U+FEFF).
fn js_whitespace(unit: u16) -> bool {
    matches!(
        unit,
        0x09..=0x0d | 0x20 | 0x00a0 | 0x1680 | 0x2000..=0x200a | 0x2028 | 0x2029 | 0x202f
            | 0x205f | 0x3000 | 0xfeff
    )
}

fn image_pattern(value: &Value) -> bool {
    let units = js_units(value);
    let Some(&first) = units.first() else {
        return false;
    };
    !js_whitespace(first) && first != HYPHEN && units.iter().skip(1).all(|&u| !js_whitespace(u))
}

fn env_char(unit: u16, first: bool) -> bool {
    matches!(unit, 0x41..=0x5a | 0x61..=0x7a | 0x2d | 0x2e | 0x5f)
        || (!first && matches!(unit, 0x30..=0x39))
}

fn env_pattern(value: &Value) -> bool {
    let units = js_units(value);
    let Some((&first, rest)) = units.split_first() else {
        return false;
    };
    if !env_char(first, true) {
        return false;
    }
    for &unit in rest {
        if unit == b'=' as u16 {
            return true;
        }
        if !env_char(unit, false) {
            return false;
        }
    }
    false
}

fn js_to_number(value: &Value) -> f64 {
    if is_undefined(value) {
        return f64::NAN;
    }
    if let Some(n) = as_number(value) {
        return n;
    }
    if let Some(units) = string_units(value) {
        let s = String::from_utf16_lossy(&units);
        let t = s.trim();
        let alpha = t
            .bytes()
            .any(|b| b.is_ascii_alphabetic() && !matches!(b, b'e' | b'E'));
        return match t {
            "" => 0.0,
            "Infinity" | "+Infinity" => f64::INFINITY,
            "-Infinity" => f64::NEG_INFINITY,
            _ if alpha => f64::NAN,
            _ => t.parse::<f64>().unwrap_or(f64::NAN),
        };
    }
    match value {
        Value::Null => 0.0,
        Value::Bool(b) => f64::from(u8::from(*b)),
        Value::Array(_) => js_to_number(&Value::from(js_to_string(value))),
        _ => f64::NAN,
    }
}

fn js_length(value: &Value) -> Option<Value> {
    if let Some(units) = string_units(value) {
        return Some(Value::from(units.len() as u64));
    }
    match value {
        Value::Array(items) => Some(Value::from(items.len() as u64)),
        Value::Object(map) => map.get("length").cloned(),
        _ => None,
    }
}

fn bad_image(value: &Value) -> bool {
    !js_truthy(value)
        || js_length(value).is_some_and(|len| js_to_number(&len) > 1024.0)
        || !image_pattern(value)
}

fn too_long_custom(value: &Value) -> bool {
    js_truthy(value) && js_length(value).is_some_and(|len| js_to_number(&len) > MAX_CUSTOM as f64)
}

fn length_truthy(value: &Value) -> bool {
    !value.is_null() && !is_undefined(value) && js_length(value).is_some_and(|len| js_truthy(&len))
}

fn profile_ok(value: &Value) -> bool {
    matches!(value, Value::String(s) if PROFILES.contains(&s.as_str()))
}

fn invalid(message: &str) -> Result<Option<String>, String> {
    Ok(Some(message.to_string()))
}

/// Implementation of `debugContainerSpecError`.
pub fn debug_container_spec_error(spec: Value) -> Result<Option<String>, String> {
    let namespace = js_get(&spec, "namespace")?;
    if bad_name(&namespace, true, None) {
        return invalid("Invalid namespace.");
    }
    let pod = js_get(&spec, "pod")?;
    if bad_name(&pod, true, None) {
        return invalid("Invalid pod name.");
    }
    let pod_uid = js_get(&spec, "podUid")?;
    if !js_truthy(&pod_uid) {
        return invalid("Missing pod UID.");
    }
    let container = js_get(&spec, "container")?;
    if bad_name(&container, false, Some(63)) {
        return invalid("Invalid debug container name.");
    }
    let image = js_get(&spec, "image")?;
    if bad_image(&image) {
        return invalid("Enter an image reference without spaces.");
    }
    let target = js_get(&spec, "target")?;
    if bad_name(&target, false, Some(63)) {
        return invalid("Select a target container.");
    }
    let profile = js_get(&spec, "profile")?;
    if js_truthy(&profile) && !profile_ok(&profile) {
        return invalid("Invalid profile.");
    }
    let env = js_get(&spec, "env")?;
    let invalid_env = match &env {
        Value::Null => None,
        value if is_undefined(value) => None,
        Value::Array(items) => items.iter().find(|item| !env_pattern(item)).cloned(),
        _ => return Err("TypeError: spec.env?.find is not a function".to_string()),
    };
    if let Some(value) = invalid_env.filter(|v| !is_undefined(v)) {
        let text = js_to_string(&value);
        return Ok(Some(format!("Invalid environment variable: {text}")));
    }
    let custom = js_get(&spec, "custom")?;
    if too_long_custom(&custom) {
        return invalid("The custom container spec is too long.");
    }
    Ok(None)
}

/// Implementation of `debugContainerCreateArgs`.
pub fn debug_container_create_args(
    spec: Value,
    custom_file: Option<String>,
) -> Result<Value, String> {
    let namespace = js_get(&spec, "namespace")?;
    let pod = js_get(&spec, "pod")?;
    let container = js_get(&spec, "container")?;
    let image = js_get(&spec, "image")?;
    let target = js_get(&spec, "target")?;
    let profile = js_get(&spec, "profile")?;
    let env = js_get(&spec, "env")?;
    let mut out: Vec<Value> = vec!["debug".into(), "--namespace".into(), namespace, pod];
    out.push(format!("--container={}", js_to_string(&container)).into());
    out.push(format!("--image={}", js_to_string(&image)).into());
    out.push(format!("--target={}", js_to_string(&target)).into());
    if js_truthy(&profile) {
        out.push(format!("--profile={}", js_to_string(&profile)).into());
    }
    match env {
        Value::Array(items) => out.extend(
            items
                .iter()
                .map(|item| Value::from(format!("--env={}", js_to_string(item)))),
        ),
        v if v.is_null() || is_undefined(&v) => {}
        _ => return Err(ENV_MAP_ERROR.to_string()),
    }
    if let Some(file) = custom_file.as_deref().filter(|f| !f.is_empty()) {
        out.push(format!("--custom={file}").into());
    }
    for flag in ["--stdin", "--tty", "--attach=false", "--quiet"] {
        out.push(flag.into());
    }
    Ok(Value::Array(out))
}

/// Implementation of `debugContainerAttachArgs`.
pub fn debug_container_attach_args(spec: Value) -> Result<Value, String> {
    let namespace = js_get(&spec, "namespace")?;
    let pod = js_get(&spec, "pod")?;
    let container = js_get(&spec, "container")?;
    let mut out: Vec<Value> = vec!["attach".into(), "--namespace".into(), namespace, pod];
    out.push(format!("--container={}", js_to_string(&container)).into());
    out.extend(["--stdin", "--tty"].map(Value::from));
    Ok(Value::Array(out))
}

/// Implementation of `debugContainerQuery`.
pub fn debug_container_query(spec: Value) -> Result<Value, String> {
    let mut out = Map::new();
    out.insert("type".to_string(), "debug-container".into());
    for key in ["namespace", "pod", "podUid", "container", "image", "target"] {
        out.insert(key.to_string(), js_get(&spec, key)?);
    }
    let profile = js_get(&spec, "profile")?;
    if js_truthy(&profile) {
        out.insert("profile".to_string(), profile);
    }
    let env = js_get(&spec, "env")?;
    if length_truthy(&env) {
        out.insert("env".to_string(), env);
    }
    let custom = js_get(&spec, "custom")?;
    if js_truthy(&custom) {
        out.insert("custom".to_string(), custom);
    }
    Ok(Value::Object(out))
}

/// Implementation of `debugContainerReferenceError`.
pub fn debug_container_reference_error(reference: Value) -> Result<Option<String>, String> {
    let namespace = js_get(&reference, "namespace")?;
    if bad_name(&namespace, true, None) {
        return invalid("Invalid namespace.");
    }
    let pod = js_get(&reference, "pod")?;
    if bad_name(&pod, true, None) {
        return invalid("Invalid pod name.");
    }
    let container = js_get(&reference, "container")?;
    if bad_name(&container, false, Some(63)) {
        return invalid("Invalid container name.");
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn spec() -> Value {
        json!({"namespace": "default", "pod": "app", "podUid": "uid", "container": "freelens-debug-123", "image": "alpine:latest", "target": "app"})
    }
    fn with(key: &str, value: Value) -> Value {
        let mut s = spec();
        s[key] = value;
        s
    }
    fn want(message: &str) -> Result<Option<String>, String> {
        Ok(Some(message.to_string()))
    }
    fn arr(result: Result<Value, String>) -> Vec<Value> {
        match result {
            Ok(Value::Array(items)) => items,
            _ => Vec::new(),
        }
    }
    #[test]
    fn validates_specs_and_patterns() {
        let c = debug_container_spec_error;
        assert_eq!(c(spec()), Ok(None));
        for p in PROFILES {
            assert_eq!(c(with("profile", json!(p))), Ok(None));
        }
        assert_eq!(c(with("profile", json!("root"))), want("Invalid profile."));
        let null_err =
            Err("TypeError: Cannot read properties of null (reading 'namespace')".to_string());
        assert_eq!(c(Value::Null), null_err);
        let img = want("Enter an image reference without spaces.");
        for v in ["\u{00a0}a", "a\u{feff}b", "-a"] {
            assert_eq!(c(with("image", json!(v))), img);
        }
        for v in ["a\u{0085}b", "a\u{180e}b", "a\u{200b}b", "a-b", "İ"] {
            assert_eq!(c(with("image", json!(v))), Ok(None));
        }
        assert_eq!(c(with("image", json!("😀".repeat(513)))), img);
        let bad_name = want("Invalid debug container name.");
        assert_eq!(c(with("container", json!("a".repeat(64)))), bad_name);
    }
    #[test]
    fn validates_env_and_custom() {
        let c = debug_container_spec_error;
        let bad_env = want("Invalid environment variable: bad env");
        assert_eq!(c(with("env", json!(["A=1", "bad env"]))), bad_env);
        assert_eq!(c(with("env", json!(["A=1", undefined()]))), Ok(None));
        let err = Err("TypeError: spec.env?.find is not a function".to_string());
        assert_eq!(c(with("env", json!("A=1"))), err);
        let long = want("The custom container spec is too long.");
        assert_eq!(c(with("custom", json!({"length": "65537"}))), long);
    }
    #[test]
    fn builds_args_query_and_reference() {
        let create = debug_container_create_args;
        let mut s = with("profile", json!("netadmin"));
        s["env"] = json!(["A=1", "B=x"]);
        let a = arr(create(s, Some("spec.yaml".into())));
        assert_eq!(a.len(), 15);
        assert_eq!(a[2], json!("default"));
        assert_eq!(a[7], json!("--profile=netadmin"));
        assert_eq!(a[8], json!("--env=A=1"));
        assert_eq!(a[10], json!("--custom=spec.yaml"));
        assert_eq!(a[14], json!("--quiet"));
        let mut s = with("namespace", json!(123));
        s["container"] = json!(["c", 1]);
        let a = arr(create(s.clone(), None));
        assert_eq!(a[2], json!(123));
        assert_eq!(a[4], json!("--container=c,1"));
        let a = arr(debug_container_attach_args(s.clone()));
        assert_eq!(a.len(), 7);
        assert_eq!(a[0], json!("attach"));
        assert_eq!(a[2], json!(123));
        assert_eq!(a[4], json!("--container=c,1"));
        let null_err =
            Err("TypeError: Cannot read properties of null (reading 'namespace')".to_string());
        assert_eq!(debug_container_attach_args(Value::Null), null_err);
        s["profile"] = json!("general");
        s["env"] = json!(["A=1"]);
        s["custom"] = json!("x");
        let q = json!({"namespace": 123, "pod": "app", "podUid": "uid", "container": ["c", 1], "image": "alpine:latest", "target": "app", "profile": "general", "env": ["A=1"], "custom": "x"});
        let wq = json!({"type": "debug-container", "namespace": 123, "pod": "app", "podUid": "uid", "container": ["c", 1], "image": "alpine:latest", "target": "app", "profile": "general", "env": ["A=1"], "custom": "x"});
        assert_eq!(debug_container_query(q), Ok(wq));
        let r = debug_container_reference_error;
        let bad = json!({"namespace": true, "pod": "app", "container": "a.b"});
        assert_eq!(r(bad), want("Invalid container name."));
        let ok = json!({"namespace": "default", "pod": "app", "container": "c"});
        assert_eq!(r(ok), Ok(None));
    }
}
