//! Core Rust implementation.

#![forbid(unsafe_code)]

use crate::js::{as_number, is_undefined, number_to_string, string_units, undefined, utf16_string};
use serde_json::{Map, Value};

const TOOL_NAMES: [&str; 3] = ["freelens-k8s-proxy", "kubectl", "helm"];
const PLATFORMS: [&str; 3] = ["darwin", "linux", "windows"];
const ARCHES: [&str; 2] = ["x64", "arm64"];
const CHECKSUM_SUFFIX: &str = ".sha256";

fn marker<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    v.as_object()
        .filter(|o| o.len() == 1)
        .and_then(|o| o.get(key))
}

fn is_marker_object(o: &Map<String, Value>) -> bool {
    o.len() == 1 && o.keys().next().is_some_and(|k| k.starts_with('$'))
}

fn prop(arg: &Value, key: &str) -> Value {
    if let Some(o) = arg.as_object() {
        if o.len() == 1
            && let Some(inner) = o.get("$object").and_then(Value::as_object)
        {
            return inner.get(key).cloned().unwrap_or_else(undefined);
        }
        if is_marker_object(o) {
            return undefined();
        }
        if let Some(v) = o.get(key) {
            return v.clone();
        }
    }
    undefined()
}

fn destructure(arg: &Value, name: &str) -> Result<(), String> {
    if arg.is_null() {
        return Err(format!(
            "TypeError: Cannot destructure property '{name}' of 'object null' as it is null."
        ));
    }
    if is_undefined(arg) {
        return Err(format!(
            "TypeError: Cannot destructure property '{name}' of 'undefined' as it is undefined."
        ));
    }
    Ok(())
}

fn js_equals(v: &Value, expected: &str) -> bool {
    string_units(v).is_some_and(|u| u.iter().copied().eq(expected.encode_utf16()))
}

fn push_units(out: &mut Vec<u16>, s: &str) {
    out.extend(s.encode_utf16());
}

/// JS template-literal ToString of a value that crossed the bridge.
fn push_value(out: &mut Vec<u16>, v: &Value, depth: u8) {
    if depth > 64 {
        push_units(out, "[object Object]");
    } else if is_undefined(v) {
        push_units(out, "undefined");
    } else if let Some(units) = string_units(v) {
        out.extend(units);
    } else if let Some(n) = as_number(v) {
        push_units(out, &number_to_string(n));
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
        push_units(out, s);
    } else {
        let text = match v {
            Value::Null => "null",
            Value::Bool(false) => "false",
            Value::Bool(true) => "true",
            _ => "[object Object]",
        };
        push_units(out, text);
    }
}

fn value_units(v: &Value) -> Vec<u16> {
    let mut out = Vec::new();
    push_value(&mut out, v, 0);
    out
}

fn object(fields: Vec<(&str, Value)>) -> Value {
    let mut map = Map::new();
    for (key, value) in fields {
        map.insert(key.to_string(), value);
    }
    Value::Object(map)
}

/// Implementation of `artifactKey`.
pub fn artifact_key(arg0: Value) -> Result<String, String> {
    destructure(&arg0, "platform")?;
    let platform = prop(&arg0, "platform");
    let arch = prop(&arg0, "arch");
    let mut out = Vec::new();
    push_value(&mut out, &platform, 0);
    out.push(u16::from(b'/'));
    push_value(&mut out, &arch, 0);
    String::from_utf16(&out)
        .map_err(|_| "TypeError: artifact key contains a lone surrogate".to_string())
}

/// Implementation of `isArchived`.
pub fn is_archived(arg0: Value) -> Result<bool, String> {
    destructure(&arg0, "tool")?;
    Ok(js_equals(&prop(&arg0, "tool"), "helm"))
}

fn describe_fields(tool: Value, version: Value, platform: Value, arch: Value) -> Value {
    let extension = if js_equals(&platform, "windows") {
        ".exe"
    } else {
        ""
    };
    let download_arch = if js_equals(&arch, "x64") {
        "amd64".encode_utf16().collect::<Vec<u16>>()
    } else {
        value_units(&arch)
    };
    let version_units = value_units(&version);
    let platform_units = value_units(&platform);

    let (binary, url, checksum) = if js_equals(&tool, "freelens-k8s-proxy") {
        let mut url = Vec::new();
        push_units(
            &mut url,
            "https://github.com/freelensapp/freelens-k8s-proxy/releases/download/v",
        );
        url.extend_from_slice(&version_units);
        push_units(&mut url, "/freelens-k8s-proxy-");
        url.extend_from_slice(&platform_units);
        url.push(u16::from(b'-'));
        url.extend_from_slice(&download_arch);
        push_units(&mut url, extension);

        let mut binary = Vec::new();
        push_units(&mut binary, "freelens-k8s-proxy");
        push_units(&mut binary, extension);

        let mut checksum = url.clone();
        let exe: Vec<u16> = ".exe".encode_utf16().collect();
        if checksum.ends_with(&exe) {
            checksum.truncate(checksum.len() - exe.len());
        }
        push_units(&mut checksum, CHECKSUM_SUFFIX);
        (binary, url, checksum)
    } else if js_equals(&tool, "kubectl") {
        let mut binary = Vec::new();
        push_units(&mut binary, "kubectl");
        push_units(&mut binary, extension);

        let mut url = Vec::new();
        push_units(&mut url, "https://dl.k8s.io/release/v");
        url.extend_from_slice(&version_units);
        push_units(&mut url, "/bin/");
        url.extend_from_slice(&platform_units);
        url.push(u16::from(b'/'));
        url.extend_from_slice(&download_arch);
        url.push(u16::from(b'/'));
        url.extend_from_slice(&binary);

        let mut checksum = url.clone();
        push_units(&mut checksum, CHECKSUM_SUFFIX);
        (binary, url, checksum)
    } else if js_equals(&tool, "helm") {
        let mut url = Vec::new();
        push_units(&mut url, "https://get.helm.sh/helm-v");
        url.extend_from_slice(&version_units);
        url.push(u16::from(b'-'));
        url.extend_from_slice(&platform_units);
        url.push(u16::from(b'-'));
        url.extend_from_slice(&download_arch);
        push_units(&mut url, ".tar.gz");

        let mut binary = Vec::new();
        push_units(&mut binary, "helm");
        push_units(&mut binary, extension);

        let mut checksum = url.clone();
        push_units(&mut checksum, CHECKSUM_SUFFIX);
        (binary, url, checksum)
    } else {
        return undefined();
    };

    object(vec![
        ("tool", tool),
        ("version", version),
        ("platform", platform),
        ("arch", arch),
        ("binaryName", utf16_string(&binary)),
        ("url", utf16_string(&url)),
        ("checksumUrl", utf16_string(&checksum)),
    ])
}

/// Implementation of `describeArtifact`.
pub fn describe_artifact(arg0: Value) -> Result<Value, String> {
    destructure(&arg0, "tool")?;
    let tool = prop(&arg0, "tool");
    let version = prop(&arg0, "version");
    let platform = prop(&arg0, "platform");
    let arch = prop(&arg0, "arch");
    Ok(describe_fields(tool, version, platform, arch))
}

/// Implementation of `describeAllArtifacts`.
pub fn describe_all_artifacts(versions: Value) -> Result<Vec<Value>, String> {
    if versions.is_null() {
        return Err(
            "TypeError: Cannot read properties of null (reading 'freelens-k8s-proxy')".into(),
        );
    }
    if is_undefined(&versions) {
        return Err(
            "TypeError: Cannot read properties of undefined (reading 'freelens-k8s-proxy')".into(),
        );
    }
    let mut out = Vec::with_capacity(18);
    for tool in TOOL_NAMES {
        let version = prop(&versions, tool);
        for platform in PLATFORMS {
            for arch in ARCHES {
                out.push(describe_fields(
                    Value::String(tool.to_string()),
                    version.clone(),
                    Value::String(platform.to_string()),
                    Value::String(arch.to_string()),
                ));
            }
        }
    }
    Ok(out)
}

fn non_empty_string(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        _ => None,
    }
}

fn parse_tool_versions(text: &str) -> Result<Value, String> {
    let parsed: Value = serde_json::from_str(text).map_err(|e| format!("SyntaxError: {e}"))?;
    let Some(package) = parsed.as_object() else {
        return Err("Error: ZodError: expected object, received non-object".into());
    };
    let Some(config) = package.get("config").and_then(Value::as_object) else {
        return Err("Error: ZodError: expected object at config".into());
    };
    let Some(proxy) = non_empty_string(config.get("k8sProxyVersion")) else {
        return Err("Error: ZodError: expected non-empty string at config.k8sProxyVersion".into());
    };
    let Some(kubectl) = non_empty_string(config.get("bundledKubectlVersion")) else {
        return Err(
            "Error: ZodError: expected non-empty string at config.bundledKubectlVersion".into(),
        );
    };
    let Some(helm) = non_empty_string(config.get("bundledHelmVersion")) else {
        return Err(
            "Error: ZodError: expected non-empty string at config.bundledHelmVersion".into(),
        );
    };
    Ok(object(vec![
        ("freelens-k8s-proxy", Value::String(proxy)),
        ("kubectl", Value::String(kubectl)),
        ("helm", Value::String(helm)),
    ]))
}

/// Implementation of `readToolVersions`.
pub async fn read_tool_versions(path_to_package: String) -> Result<Value, String> {
    if path_to_package.contains('\0') {
        return Err(
            "TypeError: The argument 'path' must be a string, Uint8Array, or URL without null bytes"
                .into(),
        );
    }
    let bytes = std::fs::read(&path_to_package).map_err(|e| {
        format!(
            "Error: {}",
            match e.kind() {
                std::io::ErrorKind::NotFound =>
                    format!("ENOENT: no such file or directory, open '{path_to_package}'"),
                std::io::ErrorKind::PermissionDenied => {
                    format!("EACCES: permission denied, open '{path_to_package}'")
                }
                std::io::ErrorKind::IsADirectory => {
                    "EISDIR: illegal operation on a directory, read".to_string()
                }
                _ => e.to_string(),
            }
        )
    })?;
    let text = String::from_utf8_lossy(&bytes);
    parse_tool_versions(&text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn artifact_key_and_is_archived() {
        let key = |v: Value| artifact_key(v).unwrap_or_default();
        assert_eq!(
            key(json!({"platform": "linux", "arch": "arm64"})),
            "linux/arm64"
        );
        assert_eq!(key(json!({"platform": ["x", "y"], "arch": 1})), "x,y/1");
        assert_eq!(key(json!({"platform": "linux"})), "linux/undefined");
        assert!(artifact_key(Value::Null).is_err());
        assert_eq!(is_archived(json!({"tool": "helm"})), Ok(true));
        assert_eq!(is_archived(json!({"tool": "kubectl"})), Ok(false));
        assert!(is_archived(Value::Null).is_err());
    }

    #[test]
    fn describe_artifact_urls_and_undefined() {
        let d = |t: &str, v: &str, p: &str, a: &str| {
            describe_artifact(json!({"tool": t, "version": v, "platform": p, "arch": a}))
                .unwrap_or_default()
        };
        let u = |v: &Value, k: &str| v[k].as_str().unwrap_or_default().to_string();
        let p = d("freelens-k8s-proxy", "0.4.2", "windows", "arm64");
        assert_eq!(u(&p, "binaryName"), "freelens-k8s-proxy.exe");
        assert!(u(&p, "url").ends_with("v0.4.2/freelens-k8s-proxy-windows-arm64.exe"));
        assert!(u(&p, "checksumUrl").ends_with("windows-arm64.sha256"));
        let k = d("kubectl", "1.32.3", "linux", "x64");
        assert_eq!(u(&k, "binaryName"), "kubectl");
        assert!(u(&k, "url").ends_with("/release/v1.32.3/bin/linux/amd64/kubectl"));
        assert!(u(&k, "checksumUrl").ends_with("/amd64/kubectl.sha256"));
        let h = d("helm", "3.17.3", "darwin", "arm64");
        assert_eq!(u(&h, "binaryName"), "helm");
        assert!(u(&h, "url").ends_with("helm-v3.17.3-darwin-arm64.tar.gz"));
        assert!(u(&h, "checksumUrl").ends_with("-darwin-arm64.tar.gz.sha256"));
        assert_eq!(
            describe_artifact(json!({"tool": "nope"})),
            Ok(json!({"$undefined": true}))
        );
        assert!(describe_artifact(Value::Null).is_err());
    }

    #[test]
    fn describe_all_artifacts_order_and_errors() {
        let all = describe_all_artifacts(json!({"kubectl": "1.32.3", "helm": "3.17.3"}))
            .unwrap_or_default();
        assert_eq!(all.len(), 18);
        assert_eq!(all[0]["tool"], "freelens-k8s-proxy");
        assert_eq!(all[17]["tool"], "helm");
        assert_eq!(all[17]["arch"], "arm64");
        assert!(describe_all_artifacts(Value::Null).is_err());
    }

    #[test]
    fn read_tool_versions_reads_and_validates() {
        let base = concat!(env!("CARGO_MANIFEST_DIR"), "/fixtures");
        let read = |f: &str| futures::executor::block_on(read_tool_versions(format!("{base}/{f}")));
        let ok = read("valid-minimal.json").unwrap_or_default();
        assert_eq!(ok["kubectl"], "1.32.1");
        assert_eq!(ok["helm"], "3.17.1");
        let lossy = read("valid-invalid-utf8-in-string.json").unwrap_or_default();
        assert_eq!(lossy["freelens-k8s-proxy"], "1\u{FFFD}");
        let err = |f: &str| read(f).err().unwrap_or_default();
        assert!(err("invalid-empty.json").starts_with("SyntaxError: "));
        assert!(err("invalid-syntax.json").starts_with("SyntaxError: "));
        assert!(err("invalid-no-config.json").starts_with("Error: "));
        assert!(err("does-not-exist.json").starts_with("Error: ENOENT"));
        assert!(err("subdir").starts_with("Error: EISDIR"));
    }
}
