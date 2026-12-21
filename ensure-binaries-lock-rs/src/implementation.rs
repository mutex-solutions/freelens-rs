//! Core Rust implementation.

#![forbid(unsafe_code)]

use crate::js::{as_number, is_undefined, number_to_string, string_units, undefined, utf16_string};
use serde_json::{Map, Value};
use url::Url;

const TOOL_NAMES: [&str; 3] = ["freelens-k8s-proxy", "kubectl", "helm"];
const REGENERATE: &str = "Run `pnpm update-binaries-lock` to regenerate it.";
const DIGEST_ERR: &str = "must be a lowercase hex SHA-256 digest";

fn plain_error(msg: impl AsRef<str>) -> String {
    format!("Error: {}", msg.as_ref())
}

fn type_error(msg: impl AsRef<str>) -> String {
    format!("TypeError: {}", msg.as_ref())
}

fn marker<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    v.as_object()
        .filter(|o| o.len() == 1)
        .and_then(|o| o.get(key))
}

fn is_marker_key(k: &str) -> bool {
    matches!(
        k,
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
            | "$typed"
            | "$object"
    )
}

fn is_marker_object(o: &Map<String, Value>) -> bool {
    o.len() == 1 && o.keys().next().is_some_and(|k| is_marker_key(k))
}

/// JS template-literal ToString of a value that crossed the bridge.
fn push_value(out: &mut Vec<u16>, v: &Value, depth: u8) {
    if depth > 64 {
        out.extend("[object Object]".encode_utf16());
    } else if is_undefined(v) {
        out.extend("undefined".encode_utf16());
    } else if let Some(units) = string_units(v) {
        out.extend(units);
    } else if let Some(n) = as_number(v) {
        out.extend(number_to_string(n).encode_utf16());
    } else if let Value::Bool(b) = v {
        out.extend((if *b { "true" } else { "false" }).encode_utf16());
    } else if v.is_null() {
        out.extend("null".encode_utf16());
    } else if let Value::Array(items) = v {
        for (i, item) in items.iter().enumerate() {
            if i > 0 {
                out.push(u16::from(b','));
            }
            if !item.is_null() && !is_undefined(item) {
                push_value(out, item, depth + 1);
            }
        }
    } else if let Some(s) = marker(v, "$bigint").and_then(Value::as_str) {
        out.extend(s.encode_utf16());
    } else {
        out.extend("[object Object]".encode_utf16());
    }
}

fn value_units(v: &Value) -> Vec<u16> {
    let mut out = Vec::new();
    push_value(&mut out, v, 0);
    out
}

fn text_of(v: &Value) -> String {
    String::from_utf16_lossy(&value_units(v))
}

fn array_index(key: &str, len: usize) -> Option<usize> {
    if key.is_empty()
        || !key.bytes().all(|b| b.is_ascii_digit())
        || (key.len() > 1 && key.starts_with('0'))
    {
        return None;
    }
    let idx: usize = key.parse().ok()?;
    (idx < len).then_some(idx)
}

fn prop_or(o: &Map<String, Value>, key: &str) -> Value {
    o.get(key).cloned().unwrap_or_else(undefined)
}

/// JS property read of `v[key]`, with primitives, arrays and `$object` markers.
fn js_get(v: &Value, key: &str) -> Result<Value, String> {
    if v.is_null() || is_undefined(v) {
        let kind = if v.is_null() { "null" } else { "undefined" };
        return Err(type_error(format!(
            "Cannot read properties of {kind} (reading '{key}')"
        )));
    }
    if let Some(o) = marker(v, "$object").and_then(Value::as_object) {
        return Ok(prop_or(o, key));
    }
    if let Some(items) = v.as_array() {
        return Ok(match (key, array_index(key, items.len())) {
            ("length", _) => Value::from(items.len()),
            (_, Some(i)) => items.get(i).cloned().unwrap_or_else(undefined),
            _ => undefined(),
        });
    }
    if let Some(units) = string_units(v) {
        return Ok(match (key, array_index(key, units.len())) {
            ("length", _) => Value::from(units.len()),
            (_, Some(i)) => units.get(i).map_or_else(undefined, |u| utf16_string(&[*u])),
            _ => undefined(),
        });
    }
    Ok(match v.as_object() {
        Some(o) if !is_marker_object(o) => prop_or(o, key),
        _ => undefined(),
    })
}

fn js_truthy(v: &Value) -> bool {
    if is_undefined(v) {
        return false;
    }
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|x| x != 0.0 && !x.is_nan()),
        Value::String(s) => !s.is_empty(),
        Value::Array(_) => true,
        Value::Object(_) => {
            if let Some(units) = string_units(v) {
                return !units.is_empty();
            }
            if let Some(n) = as_number(v) {
                return n != 0.0 && !n.is_nan();
            }
            marker(v, "$bigint")
                .and_then(Value::as_str)
                .is_none_or(|s| s.bytes().any(|b| b != b'0'))
        }
    }
}

fn js_equals(v: &Value, expected: &str) -> bool {
    string_units(v).is_some_and(|u| u.iter().copied().eq(expected.encode_utf16()))
}

/// JS `===` for values that crossed as JSON/markers.
fn js_strict_eq(a: &Value, b: &Value) -> bool {
    if is_undefined(a) || is_undefined(b) {
        return is_undefined(a) && is_undefined(b);
    }
    if a.is_null() || b.is_null() {
        return a.is_null() && b.is_null();
    }
    if let (Some(x), Some(y)) = (string_units(a), string_units(b)) {
        return x == y;
    }
    if let (Some(x), Some(y)) = (as_number(a), as_number(b)) {
        return x == y;
    }
    if let (Value::Bool(x), Value::Bool(y)) = (a, b) {
        return x == y;
    }
    matches!(
        (marker(a, "$bigint").and_then(Value::as_str), marker(b, "$bigint").and_then(Value::as_str)),
        (Some(x), Some(y)) if x == y
    )
}

fn unwrap_object(v: &Value) -> Value {
    match v {
        Value::Object(o) => Value::Object(
            o.iter()
                .map(|(k, x)| (k.clone(), unwrap_plain(x)))
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(unwrap_plain).collect()),
        _ => v.clone(),
    }
}

/// Undo `$object` wrappers on values returned from arguments.
fn unwrap_plain(v: &Value) -> Value {
    if let Some(inner) = marker(v, "$object") {
        return unwrap_object(inner);
    }
    match v {
        Value::Object(o) if !is_marker_object(o) => unwrap_object(v),
        Value::Array(_) => unwrap_object(v),
        _ => v.clone(),
    }
}

fn destructure(name: &str, v: &Value) -> Result<(), String> {
    if v.is_null() {
        Err(type_error(format!(
            "Cannot destructure property '{name}' of 'object null' as it is null."
        )))
    } else if is_undefined(v) {
        Err(type_error(format!(
            "Cannot destructure property '{name}' of 'undefined' as it is undefined."
        )))
    } else {
        Ok(())
    }
}

fn artifact_key(artifact: &Value) -> Result<Vec<u16>, String> {
    destructure("platform", artifact)?;
    let mut out = value_units(&js_get(artifact, "platform")?);
    out.push(u16::from(b'/'));
    out.extend(value_units(&js_get(artifact, "arch")?));
    Ok(out)
}

fn is_archived(artifact: &Value) -> Result<bool, String> {
    destructure("tool", artifact)?;
    Ok(js_equals(&js_get(artifact, "tool")?, "helm"))
}

/// ECMAScript `String.prototype.trim` whitespace (WhiteSpace + LineTerminator).
fn is_js_whitespace(c: char) -> bool {
    matches!(
        c,
        '\u{0009}'..='\u{000D}' | ' ' | '\u{00A0}' | '\u{1680}' | '\u{2000}'..='\u{200A}'
            | '\u{2028}' | '\u{2029}' | '\u{202F}' | '\u{205F}' | '\u{3000}' | '\u{FEFF}'
    )
}

fn js_trim(s: &str) -> &str {
    s.trim_matches(is_js_whitespace)
}

fn is_sha256(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// `z.url()` (Zod 4 without normalize): trim, WHATWG `URL.canParse`, store stripped value.
fn validate_url(input: &str) -> Result<String, String> {
    let trimmed = js_trim(input);
    let stored: String = trimmed
        .chars()
        .filter(|c| !matches!(c, '\t' | '\n' | '\r'))
        .collect();
    if Url::parse(&stored).is_err() {
        return Err("Invalid URL".to_string());
    }
    Ok(stored)
}

fn validate_artifact(v: &Value) -> Result<Value, String> {
    let Some(o) = v.as_object() else {
        return Err("Invalid input: expected object".into());
    };
    let Some(Value::String(url)) = o.get("url") else {
        return Err("Invalid URL".into());
    };
    let mut out = Map::new();
    out.insert("url".into(), Value::String(validate_url(url)?));
    for (key, optional) in [("sha256", false), ("binarySha256", true)] {
        match o.get(key) {
            Some(Value::String(s)) if is_sha256(s) => {
                out.insert(key.to_string(), Value::String(s.clone()));
            }
            None if optional => {}
            _ => return Err(DIGEST_ERR.into()),
        }
    }
    Ok(Value::Object(out))
}

fn validate_tool(v: &Value) -> Result<Value, String> {
    let Some(o) = v.as_object() else {
        return Err("Invalid input: expected object".into());
    };
    let Some(Value::String(version)) = o.get("version") else {
        return Err("Invalid version".into());
    };
    if version.is_empty() {
        return Err("Invalid version".into());
    }
    let Some(artifacts) = o.get("artifacts").and_then(Value::as_object) else {
        return Err("Invalid input: expected record".into());
    };
    let mut out_artifacts = Map::new();
    for (key, val) in artifacts {
        if key != "__proto__" {
            out_artifacts.insert(key.clone(), validate_artifact(val)?);
        }
    }
    let mut out = Map::new();
    out.insert("version".into(), Value::String(version.clone()));
    out.insert("artifacts".into(), Value::Object(out_artifacts));
    Ok(Value::Object(out))
}

fn validate_lock(v: &Value) -> Result<Value, String> {
    let Some(o) = v.as_object() else {
        return Err("Invalid input: expected record".into());
    };
    if let Some(key) = o.keys().find(|k| !TOOL_NAMES.contains(&k.as_str())) {
        return Err(format!("Unrecognized key: \"{key}\""));
    }
    let mut out = Map::new();
    for tool in TOOL_NAMES {
        let Some(entry) = o.get(tool) else {
            return Err("Invalid input: expected object".into());
        };
        out.insert(tool.to_string(), validate_tool(entry)?);
    }
    Ok(Value::Object(out))
}

fn parse_json(text: &str) -> Result<Value, String> {
    let mut de = serde_json::Deserializer::from_str(text);
    de.disable_recursion_limit();
    let value = <Value as serde::Deserialize>::deserialize(&mut de).map_err(|e| e.to_string())?;
    de.end().map_err(|e| e.to_string())?;
    Ok(value)
}

fn io_error(e: &std::io::Error, path: &str) -> String {
    match e.kind() {
        std::io::ErrorKind::NotFound => format!("ENOENT: no such file or directory, open '{path}'"),
        std::io::ErrorKind::PermissionDenied => format!("EACCES: permission denied, open '{path}'"),
        std::io::ErrorKind::IsADirectory => {
            "EISDIR: illegal operation on a directory, read".to_string()
        }
        _ => e.to_string(),
    }
}

/// Implementation of `readLock`.
pub async fn read_lock(path_to_lock: String) -> Result<Value, String> {
    let fail = |detail: String| {
        format!(
            "Error: unable to read the binaries lock file at {path_to_lock}: {detail}. Run `pnpm update-binaries-lock` to create it."
        )
    };
    if path_to_lock.contains('\0') {
        return Err(fail(format!(
            "TypeError [ERR_INVALID_ARG_VALUE]: The argument 'path' must be a string, Uint8Array, or URL without null bytes. Received '{path_to_lock}'"
        )));
    }
    let bytes = match std::fs::read(&path_to_lock) {
        Ok(bytes) => bytes,
        Err(e) => return Err(fail(format!("Error: {}", io_error(&e, &path_to_lock)))),
    };
    let raw = String::from_utf8_lossy(&bytes);
    let parsed = parse_json(&raw).map_err(|m| format!("SyntaxError: {m}"))?;
    validate_lock(&parsed).map_err(|m| format!("Error: ZodError: {m}"))
}

fn pinned_digests(artifact: &Value, binary: &Value) -> Value {
    let mut out = Map::new();
    out.insert("artifact".to_string(), unwrap_plain(artifact));
    out.insert("binary".to_string(), unwrap_plain(binary));
    Value::Object(out)
}

/// Implementation of `resolvePinnedDigests`.
pub fn resolve_pinned_digests(lock: Value, artifact: Value) -> Result<Value, String> {
    let tool = js_get(&artifact, "tool")?;
    let tool_text = text_of(&tool);
    let entry = js_get(&lock, &tool_text)?;
    if !js_truthy(&entry) {
        return Err(plain_error(format!(
            "the binaries lock file has no entry for {tool_text}. {REGENERATE}"
        )));
    }
    let entry_version = js_get(&entry, "version")?;
    let artifact_version = js_get(&artifact, "version")?;
    if !js_strict_eq(&entry_version, &artifact_version) {
        return Err(plain_error(format!(
            "the binaries lock file pins {tool_text} {} but the build wants {}. {REGENERATE}",
            text_of(&entry_version),
            text_of(&artifact_version)
        )));
    }
    let key = String::from_utf16_lossy(&artifact_key(&artifact)?);
    let locked = js_get(&js_get(&entry, "artifacts")?, &key)?;
    if !js_truthy(&locked) {
        return Err(plain_error(format!(
            "the binaries lock file has no {tool_text} entry for {key}. {REGENERATE}"
        )));
    }
    let locked_url = js_get(&locked, "url")?;
    let artifact_url = js_get(&artifact, "url")?;
    if !js_strict_eq(&locked_url, &artifact_url) {
        return Err(plain_error(format!(
            "the binaries lock file pins a different URL for {tool_text} {key}: {} instead of {}. {REGENERATE}",
            text_of(&locked_url),
            text_of(&artifact_url)
        )));
    }
    let sha = js_get(&locked, "sha256")?;
    if !is_archived(&artifact)? {
        return Ok(pinned_digests(&sha, &sha));
    }
    let bin = js_get(&locked, "binarySha256")?;
    if !js_truthy(&bin) {
        return Err(plain_error(format!(
            "the binaries lock file pins no digest of the {tool_text} binary for {key}. {REGENERATE}"
        )));
    }
    Ok(pinned_digests(&sha, &bin))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn read(name: &str) -> Result<Value, String> {
        futures::executor::block_on(read_lock(format!(
            "{}/fixtures/{name}",
            env!("CARGO_MANIFEST_DIR")
        )))
    }

    fn err(v: Result<Value, String>, what: &str) -> Result<String, String> {
        match v {
            Err(e) => Ok(e),
            Ok(value) => Err(format!("{what}: expected error, got {value}")),
        }
    }

    fn keys(v: &Value) -> Vec<String> {
        v.as_object()
            .map(|o| o.keys().cloned().collect())
            .unwrap_or_default()
    }

    #[test]
    fn read_lock_validates_and_normalizes() -> Result<(), String> {
        let minimal = read("valid-minimal.json")?;
        assert_eq!(keys(&minimal), ["freelens-k8s-proxy", "kubectl", "helm"]);
        assert_eq!(minimal["kubectl"], json!({"version": "1", "artifacts": {}}));
        let ordered = read("valid-order.json")?;
        assert_eq!(keys(&ordered["kubectl"]), ["version", "artifacts"]);
        assert_eq!(
            keys(&ordered["kubectl"]["artifacts"]["a"]),
            ["url", "sha256"]
        );
        assert_eq!(
            keys(&ordered["helm"]["artifacts"]["linux/arm64"]),
            ["url", "sha256", "binarySha256"]
        );
        let arts = &read("valid-urls.json")?["kubectl"]["artifacts"];
        for (k, u) in [
            ("padded", "https://x/y"),
            ("tabs", "https://x/y"),
            ("unicode-ws", "https://x/y"),
            ("mailto", "mailto:a@b.com"),
            ("unicode-host", "https://bücher.example/ü"),
            ("nul", "https://x/\u{0}y"),
        ] {
            assert_eq!(arts[k]["url"], u, "{k}");
        }
        let special = keys(&read("valid-special-keys.json")?["kubectl"]["artifacts"]);
        assert!(
            special.contains(&"constructor".to_string())
                && !special.contains(&"__proto__".to_string())
        );
        assert_eq!(
            read("valid-invalid-utf8-in-version.json")?["kubectl"]["version"],
            "v\u{FFFD}"
        );
        Ok(())
    }

    #[test]
    fn read_lock_errors() -> Result<(), String> {
        let syntax = [
            "invalid-syntax.json",
            "invalid-empty.json",
            "invalid-trailing.json",
            "invalid-bom.json",
            "invalid-utf8.json",
        ];
        for entry in std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/fixtures"))
            .map_err(|e| e.to_string())?
        {
            let name = entry
                .map_err(|e| e.to_string())?
                .file_name()
                .to_string_lossy()
                .into_owned();
            if name.starts_with("invalid-") {
                let e = err(read(&name), &name)?;
                let want = if syntax.contains(&name.as_str()) {
                    "SyntaxError: "
                } else {
                    "Error: ZodError: "
                };
                assert!(e.starts_with(want), "{name}: {e}");
            }
        }
        assert!(err(read("does-not-exist.json"), "missing")?.contains("ENOENT"));
        assert!(err(read("subdir"), "dir")?.contains("EISDIR"));
        assert!(
            err(
                futures::executor::block_on(read_lock("a\0b".to_string())),
                "nul"
            )?
            .contains("ERR_INVALID_ARG_VALUE")
        );
        Ok(())
    }

    #[test]
    fn resolve_ok_and_archived() -> Result<(), String> {
        let a = "a".repeat(64);
        let b = "b".repeat(64);
        let lock = json!({
            "kubectl": {"version": "1.32.3", "artifacts": {"linux/x64": {"url": "https://k", "sha256": a, "binarySha256": b}}},
            "helm": {"version": "3.17.3", "artifacts": {"linux/x64": {"url": "https://h", "sha256": a, "binarySha256": b}}},
        });
        let art = |tool: &str, ver: &str, url: &str| json!({"tool": tool, "version": ver, "platform": "linux", "arch": "x64", "url": url});
        let k = resolve_pinned_digests(lock.clone(), art("kubectl", "1.32.3", "https://k"))?;
        assert_eq!(k["artifact"], a);
        assert_eq!(k["binary"], a);
        assert_eq!(keys(&k), ["artifact", "binary"]);
        let h = resolve_pinned_digests(lock, art("helm", "3.17.3", "https://h"))?;
        assert_eq!(h["artifact"], a);
        assert_eq!(h["binary"], b);
        Ok(())
    }

    #[test]
    fn resolve_errors_and_js_coercions() -> Result<(), String> {
        let a = "a".repeat(64);
        let art = json!({"tool": "kubectl", "version": "1", "platform": "linux", "arch": "x64", "url": "https://k"});
        for (lock, what) in [
            (json!({}), "no entry"),
            (json!({"kubectl": null}), "null entry"),
        ] {
            let e = err(resolve_pinned_digests(lock, art.clone()), what)?;
            assert!(
                e.starts_with("Error: the binaries lock file has no entry for kubectl."),
                "{e}"
            );
        }
        for (lock, artifact, what) in [
            (Value::Null, art.clone(), "null lock"),
            (json!({}), Value::Null, "null artifact"),
            (
                json!({"kubectl": {"version": "1", "artifacts": null}}),
                art.clone(),
                "null artifacts",
            ),
        ] {
            let e = err(resolve_pinned_digests(lock, artifact), what)?;
            assert!(
                e.starts_with("TypeError: Cannot read properties of "),
                "{what}: {e}"
            );
        }
        let e = err(
            resolve_pinned_digests(
                json!("x"),
                json!({"tool": 0, "version": "1", "platform": "linux", "arch": "x64"}),
            ),
            "string lock",
        )?;
        assert!(e.contains("pins 0 undefined but the build wants 1"), "{e}");
        let ok = resolve_pinned_digests(
            json!({"0": {"version": 3, "artifacts": {"linux/x64": {"url": "https://k", "sha256": a}}}}),
            json!({"tool": 0, "version": 3, "platform": "linux", "arch": "x64", "url": "https://k"}),
        )?;
        assert_eq!(ok["artifact"], a);
        let e = err(
            resolve_pinned_digests(
                json!({"kubectl": {"version": {"a": 1}, "artifacts": {}}}),
                json!({"tool": "kubectl", "version": {"a": 1}, "platform": "linux", "arch": "x64"}),
            ),
            "object version",
        )?;
        assert!(
            e.contains("pins kubectl [object Object] but the build wants [object Object]"),
            "{e}"
        );
        let ok = resolve_pinned_digests(
            json!({"[object Object]": {"version": "1", "artifacts": {"linux/x64": {"url": "https://k", "sha256": a}}}}),
            json!({"tool": {"a": 1}, "version": "1", "platform": ["linux"], "arch": "x64", "url": "https://k"}),
        )?;
        assert_eq!(ok["binary"], a);
        let e = err(
            resolve_pinned_digests(
                json!({"kubectl": {"version": "1", "artifacts": {"linux/x64": {"url": {"a": 1}, "sha256": a}}}}),
                json!({"tool": "kubectl", "version": "1", "platform": "linux", "arch": "x64", "url": [1, 2]}),
            ),
            "url mismatch",
        )?;
        assert!(
            e.contains("linux/x64: [object Object] instead of 1,2."),
            "{e}"
        );
        let r = resolve_pinned_digests(
            json!({"kubectl": {"version": "1", "artifacts": {"linux/x64": {"url": undefined()}}}}),
            json!({"tool": "kubectl", "version": "1", "platform": "linux", "arch": "x64", "url": undefined()}),
        )?;
        assert!(is_undefined(&r["artifact"]) && is_undefined(&r["binary"]));
        for falsy in [json!(null), json!(false), json!(""), json!(0)] {
            let helm = resolve_pinned_digests(
                json!({"helm": {"version": "1", "artifacts": {"linux/x64": {"url": "https://h", "sha256": a, "binarySha256": falsy}}}}),
                json!({"tool": "helm", "version": "1", "platform": "linux", "arch": "x64", "url": "https://h"}),
            );
            assert!(err(helm, "helm digest")?.contains("pins no digest of the helm binary"));
        }
        let r = resolve_pinned_digests(
            json!({"kubectl": {"version": "1", "artifacts": {"linux/x64": {"url": "https://k", "sha256": {"$object": {"$undefined": true}}}}}}),
            json!({"tool": "kubectl", "version": "1", "platform": "linux", "arch": "x64", "url": "https://k"}),
        )?;
        assert_eq!(r["artifact"], json!({"$undefined": true}));
        Ok(())
    }

    #[test]
    fn helpers_cover_edge_semantics() -> Result<(), String> {
        assert_eq!(
            (js_trim("\u{FEFF} x \u{3000}"), js_trim("\u{85}x\u{85}")),
            ("x", "\u{85}x\u{85}")
        );
        assert!(is_sha256(&"a".repeat(64)) && !is_sha256(&"A".repeat(64)));
        assert!(!is_sha256(&format!("{}\n", "a".repeat(64))));
        assert!(
            js_truthy(&json!([]))
                && js_truthy(&json!({}))
                && !js_truthy(&json!(0))
                && !js_truthy(&undefined())
        );
        assert!(js_strict_eq(&json!(0), &json!(-0.0)) && js_strict_eq(&undefined(), &undefined()));
        assert!(!js_strict_eq(
            &json!({"$num": "NaN"}),
            &json!({"$num": "NaN"})
        ));
        assert_eq!(js_get(&json!(["a"]), "0")?, json!("a"));
        assert_eq!(
            (
                js_get(&json!("xy"), "length")?,
                js_get(&json!({"$object": {"x": 1}}), "x")?
            ),
            (json!(2), json!(1))
        );
        assert!(js_get(&Value::Null, "x").is_err());
        assert_eq!(
            (
                is_archived(&json!({"tool": "kubectl"})),
                is_archived(&json!({"tool": "helm"}))
            ),
            (Ok(false), Ok(true))
        );
        assert_eq!(
            text_of(&json!([1, null, "a", [2, 3], {"b": 1}])),
            "1,,a,2,3,[object Object]"
        );
        Ok(())
    }
}
