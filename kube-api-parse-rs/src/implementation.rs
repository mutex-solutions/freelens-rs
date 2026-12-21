//! Core Rust implementation.

#![forbid(unsafe_code)]

use crate::js::{as_number, is_undefined, number_to_string, string_units, undefined};
use serde_json::{Map, Value};
use url::Url;

const BASE_URL: &str = "http://irrelevant";
const INVALID_URL: &str = "TypeError: Invalid URL";

struct ParsedPath {
    prefix: &'static str,
    group: Option<String>,
    version: String,
    namespace: Option<String>,
    resource: String,
    name: Option<String>,
}

/// `new URL(path, "http://irrelevant").pathname`.
fn pathname(path: &str) -> Result<String, String> {
    let trimmed = path.trim_matches(|c: char| c <= ' ');
    let slashes = trimmed
        .bytes()
        .take_while(|b| matches!(b, b'/' | b'\\'))
        .count();
    // Node skips the whole leading run of slashes/backslashes for `//...` inputs.
    let input = if slashes > 2 {
        format!("//{}", &trimmed[slashes..])
    } else {
        trimmed.to_string()
    };
    let base = Url::parse(BASE_URL).map_err(|_| INVALID_URL.to_string())?;
    Url::options()
        .base_url(Some(&base))
        .parse(&input)
        .map(|url| url.path().to_string())
        .map_err(|_| INVALID_URL.to_string())
}

fn parse_path(pathname: &str) -> Option<ParsedPath> {
    let segments: Vec<&str> = pathname.strip_prefix('/')?.split('/').collect();
    let (prefix, group, version, namespace, resource, name) = match segments.as_slice() {
        ["apis", g, v, "namespaces", n, r, x] => ("apis", Some(*g), *v, Some(*n), *r, Some(*x)),
        ["apis", g, v, "namespaces", n, r] => ("apis", Some(*g), *v, Some(*n), *r, None),
        ["api", v, "namespaces", n, r, x] => ("api", None, *v, Some(*n), *r, Some(*x)),
        ["apis", g, v, r, x] => ("apis", Some(*g), *v, None, *r, Some(*x)),
        ["api", v, "namespaces", n, r] => ("api", None, *v, Some(*n), *r, None),
        ["apis", g, v, r] => ("apis", Some(*g), *v, None, *r, None),
        ["api", v, r, x] => ("api", None, *v, None, *r, Some(*x)),
        ["api", v, r] => ("api", None, *v, None, *r, None),
        _ => return None,
    };
    let e = |value: Option<&str>| value.is_some_and(str::is_empty);
    if version.is_empty() || resource.is_empty() || e(group) || e(namespace) || e(name) {
        return None;
    }
    Some(ParsedPath {
        prefix,
        group: group.map(str::to_string),
        version: version.to_string(),
        namespace: namespace.map(str::to_string),
        resource: resource.to_string(),
        name: name.map(str::to_string),
    })
}

/// Implementation of `parseKubeApi`.
pub fn parse_kube_api(path: Option<String>) -> Result<Value, String> {
    let Some(path) = path.filter(|value| !value.is_empty()) else {
        return Ok(undefined());
    };
    let Some(parsed) = parse_path(&pathname(&path)?) else {
        return Ok(undefined());
    };

    let api_base = match &parsed.group {
        Some(group) => format!(
            "/{}/{}/{}/{}",
            parsed.prefix, group, parsed.version, parsed.resource
        ),
        None => format!("/{}/{}/{}", parsed.prefix, parsed.version, parsed.resource),
    };
    let api_group = parsed.group.unwrap_or_default();
    let with_group = if api_group.is_empty() {
        parsed.version.clone()
    } else {
        format!("{api_group}/{}", parsed.version)
    };
    let mut out = Map::new();
    for (key, value) in [
        ("apiBase", Value::String(api_base)),
        ("apiPrefix", Value::String(format!("/{}", parsed.prefix))),
        ("apiGroup", Value::String(api_group)),
        ("apiVersion", Value::String(parsed.version)),
        ("apiVersionWithGroup", Value::String(with_group)),
        (
            "namespace",
            parsed.namespace.map_or_else(undefined, Value::String),
        ),
        ("resource", Value::String(parsed.resource)),
        ("name", parsed.name.map_or_else(undefined, Value::String)),
    ] {
        out.insert(key.to_string(), value);
    }
    Ok(Value::Object(out))
}

fn is_primitive_marker(value: &Value) -> bool {
    is_undefined(value)
        || string_units(value).is_some()
        || as_number(value).is_some()
        || value
            .as_object()
            .is_some_and(|m| m.len() == 1 && m.contains_key("$bigint"))
}

/// JS truthiness for the values that cross the bridge.
fn is_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::String(text) => !text.is_empty(),
        Value::Number(number) => number
            .as_f64()
            .is_some_and(|value| value != 0.0 && !value.is_nan()),
        Value::Array(_) => true,
        Value::Object(map) => {
            !is_undefined(value)
                && string_units(value).is_none_or(|units| !units.is_empty())
                && as_number(value).is_none_or(|number| number != 0.0 && !number.is_nan())
                && map
                    .get("$bigint")
                    .and_then(Value::as_str)
                    .is_none_or(|text| text.bytes().any(|b| b != b'0' && b != b'-'))
        }
    }
}

fn join_element(value: &Value) -> String {
    if value.is_null() || is_undefined(value) {
        String::new()
    } else {
        js_to_string(value)
    }
}

/// JS `String(value)` for JSON values.
fn js_to_string(value: &Value) -> String {
    if is_undefined(value) {
        return "undefined".to_string();
    }
    if let Some(units) = string_units(value) {
        return String::from_utf16_lossy(&units);
    }
    if let Some(number) = as_number(value) {
        return number_to_string(number);
    }
    match value {
        Value::Null => "null".to_string(),
        Value::Bool(value) => value.to_string(),
        Value::String(text) => text.clone(),
        Value::Array(items) => items.iter().map(join_element).collect::<Vec<_>>().join(","),
        Value::Object(map) => match map.get("$bigint").and_then(Value::as_str) {
            Some(text) => text.to_string(),
            None => match map.get("$date") {
                Some(Value::String(text)) => text.clone(),
                _ => "[object Object]".to_string(),
            },
        },
        _ => "[object Object]".to_string(),
    }
}

fn in_operator_error(value: &Value) -> String {
    format!(
        "TypeError: Cannot use 'in' operator to search for 'apiGroup' in {}",
        js_to_string(value)
    )
}

fn is_kube_api_parsed(value: &Value) -> Result<bool, String> {
    match value {
        Value::Array(_) => Ok(false),
        Value::Object(_) if !is_primitive_marker(value) => Ok(value
            .as_object()
            .and_then(|map| map.get("apiGroup"))
            .is_some_and(is_truthy)),
        _ => Err(in_operator_error(value)),
    }
}

fn property(value: &Value, key: &str) -> Value {
    match value {
        Value::Object(map) => map.get(key).cloned().unwrap_or_else(undefined),
        _ => undefined(),
    }
}

/// Implementation of `createKubeApiURL`.
pub fn create_kube_api_url(r#ref: Value) -> Result<String, String> {
    if is_kube_api_parsed(&r#ref)? {
        let version = format!(
            "{}/{}",
            js_to_string(&property(&r#ref, "apiGroup")),
            js_to_string(&property(&r#ref, "apiVersion"))
        );
        let mut parsed = Map::new();
        for key in ["apiPrefix", "resource", "name", "namespace"] {
            parsed.insert(key.to_string(), property(&r#ref, key));
        }
        parsed.insert("apiVersion".to_string(), Value::String(version));
        return create_kube_api_url(Value::Object(parsed));
    }

    let api_prefix = match property(&r#ref, "apiPrefix") {
        value if is_undefined(&value) => Value::String("/apis".to_string()),
        value => value,
    };
    let resource = property(&r#ref, "resource");
    let api_version = property(&r#ref, "apiVersion");
    let name = property(&r#ref, "name");
    let namespace = property(&r#ref, "namespace");

    let mut parts = vec![api_prefix, api_version];
    if is_truthy(&namespace) {
        parts.push(Value::String("namespaces".to_string()));
        parts.push(namespace);
    }
    parts.push(resource);
    if is_truthy(&name) {
        parts.push(name);
    }
    Ok(parts.iter().map(join_element).collect::<Vec<_>>().join("/"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn parse(path: &str) -> Result<Value, String> {
        parse_kube_api(Some(path.to_string()))
    }

    #[test]
    fn parses_core_and_grouped_paths() {
        let core = json!({"apiBase": "/api/v1/secrets", "apiPrefix": "/api", "apiGroup": "", "apiVersion": "v1", "apiVersionWithGroup": "v1", "namespace": undefined(), "resource": "secrets", "name": undefined()});
        assert_eq!(parse("/api/v1/secrets"), Ok(core));
        assert_eq!(
            parse("/apis/apps/v1/namespaces/default/deployments/app?watch=true#tail"),
            Ok(json!({
                "apiBase": "/apis/apps/v1/deployments", "apiPrefix": "/apis",
                "apiGroup": "apps", "apiVersion": "v1", "apiVersionWithGroup": "apps/v1",
                "namespace": "default", "resource": "deployments", "name": "app",
            }))
        );
        assert_eq!(
            parse("https://cluster.example.com/api/v1/namespaces/kube-system/pods"),
            Ok(json!({
                "apiBase": "/api/v1/pods", "apiPrefix": "/api", "apiGroup": "",
                "apiVersion": "v1", "apiVersionWithGroup": "v1",
                "namespace": "kube-system", "resource": "pods", "name": undefined(),
            }))
        );
    }

    #[test]
    fn rejects_missing_empty_and_invalid_paths() {
        assert_eq!(parse_kube_api(None), Ok(undefined()));
        assert_eq!(parse_kube_api(Some(String::new())), Ok(undefined()));
        assert_eq!(parse("some-invalid-path"), Ok(undefined()));
        assert_eq!(parse("/api//v1/secrets"), Ok(undefined()));
        assert_eq!(parse("/api/v1/secrets/"), Ok(undefined()));
        assert_eq!(parse("//apiextensions.k8s.io/v1beta1/x/y"), Ok(undefined()));
        assert_eq!(parse("http://["), Err("TypeError: Invalid URL".to_string()));
    }

    #[test]
    fn normalizes_paths_like_url() {
        let expected = parse("/api/v1/secrets");
        assert_eq!(parse("api/v1/./secrets"), expected);
        assert_eq!(parse("http://host\\api\\v1\\secrets"), expected);
        assert_eq!(parse("///api/v1/pods"), Ok(undefined()));
        assert_eq!(parse("///api/v1/namespaces/default/pods"), Ok(undefined()));
        assert_eq!(parse("///"), Err("TypeError: Invalid URL".to_string()));
    }

    #[test]
    fn creates_urls_from_link_refs() {
        assert_eq!(
            create_kube_api_url(json!({"apiVersion": "v1", "resource": "secrets"})),
            Ok("/apis/v1/secrets".to_string())
        );
        assert_eq!(
            create_kube_api_url(
                json!({"apiPrefix": "/api", "apiVersion": "v1", "resource": "secrets"})
            ),
            Ok("/api/v1/secrets".to_string())
        );
        assert_eq!(
            create_kube_api_url(json!({
                "apiPrefix": "/apis", "apiVersion": "apps/v1", "resource": "deployments",
                "namespace": "default", "name": "some-deployment",
            })),
            Ok("/apis/apps/v1/namespaces/default/deployments/some-deployment".to_string())
        );
        assert_eq!(
            create_kube_api_url(json!({
                "apiPrefix": "/api", "apiVersion": "v1", "resource": "secrets",
                "namespace": "", "name": "",
            })),
            Ok("/api/v1/secrets".to_string())
        );
    }

    #[test]
    fn creates_urls_from_parsed_paths() {
        assert_eq!(
            create_kube_api_url(json!({
                "apiPrefix": "/apis", "apiGroup": "apps", "apiVersion": "v1",
                "resource": "deployments", "namespace": "default",
            })),
            Ok("/apis/apps/v1/namespaces/default/deployments".to_string())
        );
        // An empty apiGroup is falsy, so the link-ref branch applies.
        assert_eq!(
            create_kube_api_url(json!({
                "apiPrefix": "/api", "apiGroup": "", "apiVersion": "v1", "resource": "secrets",
            })),
            Ok("/api/v1/secrets".to_string())
        );
    }

    #[test]
    fn matches_js_join_and_error_behavior() {
        assert_eq!(create_kube_api_url(json!([])), Ok("/apis//".to_string()));
        assert_eq!(
            create_kube_api_url(
                json!({"apiPrefix": null, "apiVersion": "v1", "resource": "secrets"})
            ),
            Ok("/v1/secrets".to_string())
        );
        assert_eq!(
            create_kube_api_url(json!(null)),
            Err("TypeError: Cannot use 'in' operator to search for 'apiGroup' in null".to_string())
        );
        assert_eq!(
            create_kube_api_url(undefined()),
            Err(
                "TypeError: Cannot use 'in' operator to search for 'apiGroup' in undefined"
                    .to_string()
            )
        );
        assert_eq!(
            create_kube_api_url(json!(5)),
            Err("TypeError: Cannot use 'in' operator to search for 'apiGroup' in 5".to_string())
        );
    }
}
