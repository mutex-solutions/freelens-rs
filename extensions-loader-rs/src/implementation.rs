//! Core Rust implementation.

#![forbid(unsafe_code)]

use crate::js::{as_number, is_undefined, number_to_string, string_units, undefined};
use serde_json::{Value, json};
use url::Url;

const DEVELOPMENT_PREFIX: &str = "dev-";
const SCHEME: &str = "freelens-extension";
const HOST: &str = "extensions";
const ORIGIN: &str = "freelens-extension://extensions";
const PROBE_PARAMETER: &str = "probe";
const FALLBACK_CONTENT_TYPE: &str = "application/octet-stream";
const CONTENT_TYPES: &[(&str, &str)] = &[
    (".avif", "image/avif"),
    (".cjs", "text/javascript; charset=utf-8"),
    (".css", "text/css; charset=utf-8"),
    (".eot", "application/vnd.ms-fontobject"),
    (".gif", "image/gif"),
    (".htm", "text/html; charset=utf-8"),
    (".html", "text/html; charset=utf-8"),
    (".ico", "image/vnd.microsoft.icon"),
    (".jpeg", "image/jpeg"),
    (".jpg", "image/jpeg"),
    (".js", "text/javascript; charset=utf-8"),
    (".json", "application/json; charset=utf-8"),
    (".map", "application/json; charset=utf-8"),
    (".md", "text/markdown; charset=utf-8"),
    (".mjs", "text/javascript; charset=utf-8"),
    (".otf", "font/otf"),
    (".png", "image/png"),
    (".svg", "image/svg+xml"),
    (".ttf", "font/ttf"),
    (".txt", "text/plain; charset=utf-8"),
    (".wasm", "application/wasm"),
    (".webp", "image/webp"),
    (".woff", "font/woff"),
    (".woff2", "font/woff2"),
];

/// Implementation of `developmentBuildSegment`.
pub fn development_build_segment(token: String) -> Result<String, String> {
    Ok(format!("{DEVELOPMENT_PREFIX}{token}"))
}

/// Implementation of `isDevelopmentBuildSegment`.
pub fn is_development_build_segment(segment: String) -> Result<bool, String> {
    let prefix_units = DEVELOPMENT_PREFIX.encode_utf16().count();
    let units = segment.encode_utf16().count();
    Ok(segment.starts_with(DEVELOPMENT_PREFIX) && units > prefix_units)
}

/// Implementation of `toFileSegments`.
pub fn to_file_segments(file_path: String) -> Result<Vec<String>, String> {
    Ok(file_path
        .split(['\\', '/'])
        .filter(|segment| !segment.is_empty() && *segment != ".")
        .map(str::to_string)
        .collect())
}

/// JS `String(value)` for a bridged value, as UTF-16 code units.
fn js_to_units(value: &Value) -> Vec<u16> {
    if is_undefined(value) {
        return "undefined".encode_utf16().collect();
    }
    if let Some(units) = string_units(value) {
        return units;
    }
    if let Some(n) = as_number(value) {
        return number_to_string(n).encode_utf16().collect();
    }
    match value {
        Value::Null => "null".encode_utf16().collect(),
        Value::Bool(b) => b.to_string().encode_utf16().collect(),
        Value::Array(items) => {
            let mut out = Vec::new();
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(u16::from(b','));
                }
                if !item.is_null() && !is_undefined(item) {
                    out.extend(js_to_units(item));
                }
            }
            out
        }
        Value::Object(_) => "[object Object]".encode_utf16().collect(),
        Value::String(_) | Value::Number(_) => Vec::new(),
    }
}

/// Iterating `fileSegments` with `...fileSegments`: arrays yield their elements,
/// strings yield their Unicode code points, and anything else is not iterable.
fn iterable_units(value: &Value) -> Result<Vec<Vec<u16>>, String> {
    if let Some(units) = string_units(value) {
        let mut out = Vec::new();
        let mut i = 0;
        while i < units.len() {
            let first = units[i];
            let pair = (0xD800..=0xDBFF).contains(&first)
                && units
                    .get(i + 1)
                    .is_some_and(|u| (0xDC00..=0xDFFF).contains(u));
            let width = if pair { 2 } else { 1 };
            out.push(units[i..(i + width).min(units.len())].to_vec());
            i += width;
        }
        return Ok(out);
    }
    if let Value::Array(items) = value {
        return Ok(items.iter().map(js_to_units).collect());
    }
    Err("TypeError: fileSegments is not iterable".to_string())
}

/// JS `encodeURIComponent` over UTF-16 code units; a lone surrogate throws URIError.
fn encode_uri_component(units: &[u16]) -> Result<String, String> {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let malformed = || "URIError: URI malformed".to_string();
    let mut out = String::with_capacity(units.len());
    let mut i = 0;
    while i < units.len() {
        let unit = units[i];
        let (c, width) = if (0xD800..=0xDBFF).contains(&unit) {
            let low = *units.get(i + 1).ok_or_else(malformed)?;
            if !(0xDC00..=0xDFFF).contains(&low) {
                return Err(malformed());
            }
            let code = 0x10000 + ((u32::from(unit) - 0xD800) << 10) + (u32::from(low) - 0xDC00);
            (char::from_u32(code).ok_or_else(malformed)?, 2)
        } else if (0xDC00..=0xDFFF).contains(&unit) {
            return Err(malformed());
        } else {
            (char::from_u32(u32::from(unit)).ok_or_else(malformed)?, 1)
        };
        i += width;
        if c.is_ascii_alphanumeric()
            || matches!(c, '-' | '_' | '.' | '!' | '~' | '*' | '\'' | '(' | ')')
        {
            out.push(c);
        } else {
            let mut buf = [0u8; 4];
            for byte in c.encode_utf8(&mut buf).as_bytes() {
                out.push('%');
                out.push(char::from(HEX[usize::from(byte >> 4)]));
                out.push(char::from(HEX[usize::from(byte & 0x0F)]));
            }
        }
    }
    Ok(out)
}

fn property(target: &Value, key: &str) -> Value {
    match target {
        Value::Object(map) => map.get(key).cloned().unwrap_or_else(undefined),
        _ => undefined(),
    }
}

/// Implementation of `extensionFileUrl`.
pub fn extension_file_url(arg0: Value) -> Result<String, String> {
    if is_undefined(&arg0) {
        return Err(
            "TypeError: Cannot destructure property 'sanitizedName' of 'undefined' as it is undefined."
                .to_string(),
        );
    }
    if arg0.is_null() {
        return Err(
            "TypeError: Cannot destructure property 'sanitizedName' of 'object null' as it is null."
                .to_string(),
        );
    }
    let sanitized_name = property(&arg0, "sanitizedName");
    let build_segment = property(&arg0, "buildSegment");
    let file_segments = property(&arg0, "fileSegments");
    let extra = iterable_units(&file_segments)?;
    let mut parts = Vec::with_capacity(2 + extra.len());
    for units in [js_to_units(&sanitized_name), js_to_units(&build_segment)]
        .into_iter()
        .chain(extra)
    {
        parts.push(encode_uri_component(&units)?);
    }
    Ok(format!("{ORIGIN}/{}", parts.join("/")))
}

/// Implementation of `extensionFileProbeUrl`.
pub fn extension_file_probe_url(file_url: String) -> Result<String, String> {
    Ok(format!("{file_url}?{PROBE_PARAMETER}"))
}

/// Implementation of `isExtensionFileProbe`.
pub fn is_extension_file_probe(url: String) -> Result<bool, String> {
    let Ok(parsed) = Url::parse(&url) else {
        return Ok(false);
    };
    Ok(parsed.query_pairs().any(|(key, _)| key == PROBE_PARAMETER))
}

/// JS `decodeURIComponent`; invalid escapes or UTF-8 make it fail as URIError.
fn decode_uri_component(raw: &str) -> Result<String, ()> {
    let bytes = raw.as_bytes();
    let mut out = String::with_capacity(raw.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'%' {
            let ch = raw[i..].chars().next().ok_or(())?;
            out.push(ch);
            i += ch.len_utf8();
            continue;
        }
        let mut escaped = Vec::new();
        while i < bytes.len() && bytes[i] == b'%' {
            let hex = |b: u8| match b {
                b'0'..=b'9' => Some(b - b'0'),
                b'a'..=b'f' => Some(b - b'a' + 10),
                b'A'..=b'F' => Some(b - b'A' + 10),
                _ => None,
            };
            let hi = hex(*bytes.get(i + 1).ok_or(())?).ok_or(())?;
            let lo = hex(*bytes.get(i + 2).ok_or(())?).ok_or(())?;
            escaped.push((hi << 4) | lo);
            i += 3;
        }
        out.push_str(std::str::from_utf8(&escaped).map_err(|_| ())?);
    }
    Ok(out)
}

/// Implementation of `parseExtensionFileUrl`.
pub fn parse_extension_file_url(url: String) -> Result<Option<Value>, String> {
    let Ok(parsed) = Url::parse(&url) else {
        return Ok(None);
    };
    if parsed.scheme() != SCHEME || parsed.host_str() != Some(HOST) || parsed.port().is_some() {
        return Ok(None);
    }
    let mut segments = Vec::new();
    for raw in parsed.path().split('/') {
        if raw.is_empty() {
            continue;
        }
        let Ok(segment) = decode_uri_component(raw) else {
            return Ok(None);
        };
        if segment == "."
            || segment == ".."
            || segment.contains('\0')
            || segment.contains('\\')
            || segment.contains('/')
        {
            return Ok(None);
        }
        segments.push(segment);
    }
    if segments.len() < 3 || segments[0].is_empty() || segments[1].is_empty() {
        return Ok(None);
    }
    Ok(Some(json!({
        "sanitizedName": &segments[0],
        "buildSegment": &segments[1],
        "fileSegments": &segments[2..],
    })))
}

/// Implementation of `contentTypeForFile`.
pub fn content_type_for_file(file_name: String) -> Result<String, String> {
    let Some(dot) = file_name.rfind('.') else {
        return Ok(FALLBACK_CONTENT_TYPE.to_string());
    };
    let extension = file_name[dot..].to_lowercase();
    Ok(CONTENT_TYPES
        .iter()
        .find(|(suffix, _)| *suffix == extension)
        .map_or(FALLBACK_CONTENT_TYPE, |(_, content_type)| *content_type)
        .to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(text: &str) -> String {
        text.to_string()
    }

    fn segs(paths: &[&str]) -> Result<Vec<String>, String> {
        Ok(paths.iter().map(|path| path.to_string()).collect())
    }

    #[test]
    fn build_segments_and_file_segments() {
        assert_eq!(development_build_segment(s("tok")), Ok(s("dev-tok")));
        assert_eq!(is_development_build_segment(s("dev-tok")), Ok(true));
        assert_eq!(is_development_build_segment(s("dev-")), Ok(false));
        assert_eq!(is_development_build_segment(s("Dev-x")), Ok(false));
        assert_eq!(to_file_segments(s("./d/r.js")), segs(&["d", "r.js"]));
        assert_eq!(to_file_segments(s("d\\r.js")), segs(&["d", "r.js"]));
        assert_eq!(
            to_file_segments(s("a//./b/../c")),
            segs(&["a", "b", "..", "c"])
        );
    }

    #[test]
    fn extension_file_url_encodes_coerces_and_throws_like_js() {
        let arg = json!({"sanitizedName": "a b", "buildSegment": "1.0.0-0f1e2d3c", "fileSegments": ["d", "r.js"]});
        let want = format!("{ORIGIN}/a%20b/1.0.0-0f1e2d3c/d/r.js");
        assert_eq!(extension_file_url(arg), Ok(want));
        let punct = json!({"sanitizedName": "!*'()~", "buildSegment": "", "fileSegments": []});
        assert_eq!(extension_file_url(punct), Ok(format!("{ORIGIN}/!*'()~/")));
        let omitted = json!({"fileSegments": ["x"]});
        let want = Ok(format!("{ORIGIN}/undefined/undefined/x"));
        assert_eq!(extension_file_url(omitted), want);
        let segs = json!({"sanitizedName": "a", "buildSegment": "b", "fileSegments": "😀x"});
        let want = Ok(format!("{ORIGIN}/a/b/%F0%9F%98%80/x"));
        assert_eq!(extension_file_url(segs), want);
        assert!(
            extension_file_url(Value::Null)
                .is_err_and(|e| e.starts_with("TypeError: Cannot destructure"))
        );
        let bad = json!({"sanitizedName": "a", "buildSegment": "b", "fileSegments": null});
        let want = Err(s("TypeError: fileSegments is not iterable"));
        assert_eq!(extension_file_url(bad), want);
        let lone =
            json!({"sanitizedName": {"$utf16": [0xD800]}, "buildSegment": "b", "fileSegments": []});
        assert_eq!(extension_file_url(lone), Err(s("URIError: URI malformed")));
    }

    #[test]
    fn probe_urls_use_whatwg_url_parsing() {
        let file = "freelens-extension://extensions/a/1/x.css";
        assert_eq!(
            extension_file_probe_url(s(file)),
            Ok(format!("{file}?probe"))
        );
        assert_eq!(is_extension_file_probe(format!("{file}?probe")), Ok(true));
        assert_eq!(is_extension_file_probe(format!("{file}?%70robe")), Ok(true));
        assert_eq!(is_extension_file_probe(format!("{file}?PROBE")), Ok(false));
        assert_eq!(is_extension_file_probe(format!("{file}#?probe")), Ok(false));
        assert_eq!(is_extension_file_probe(s("not a url")), Ok(false));
    }

    #[test]
    fn parse_extension_file_url_checks_shape_and_decodes() {
        let url = "freelens-extension://extensions/some.ext_name/1.0.0-0f1e2d3c/%E2%98%83.js";
        let want = json!({"sanitizedName": "some.ext_name", "buildSegment": "1.0.0-0f1e2d3c", "fileSegments": ["☃.js"]});
        assert_eq!(parse_extension_file_url(s(url)), Ok(Some(want)));
        let base = "freelens-extension://extensions/a/1/";
        let none: Result<Option<Value>, String> = Ok(None);
        for suffix in ["%ZZ", "%C0", "%2F", "%5c", "%00", "%2e%2e"] {
            assert_eq!(parse_extension_file_url(format!("{base}{suffix}")), none);
        }
        assert_eq!(
            parse_extension_file_url(s("https://extensions/a/1/x")),
            none
        );
        assert_eq!(
            parse_extension_file_url(s("freelens-extension://EXTENSIONS/a/1/x")),
            none
        );
        let normalized = parse_extension_file_url(s("freelens-extension://extensions/a/x/../y/z"));
        let want = json!({"sanitizedName": "a", "buildSegment": "y", "fileSegments": ["z"]});
        assert_eq!(normalized, Ok(Some(want)));
    }

    #[test]
    fn content_types_use_last_dot_and_case_fold() {
        let ct = |name: &str| content_type_for_file(s(name));
        assert_eq!(ct("style.CSS"), Ok(s("text/css; charset=utf-8")));
        assert_eq!(ct("a..js"), Ok(s("text/javascript; charset=utf-8")));
        let fallback = Ok(s(FALLBACK_CONTENT_TYPE));
        for unknown in ["binary.node", "LICENSE", "a.js\n", "a.jſ"] {
            assert_eq!(ct(unknown), fallback, "{unknown}");
        }
    }
}
