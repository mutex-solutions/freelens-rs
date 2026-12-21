//! Core Rust implementation.

#![forbid(unsafe_code)]

use crate::js::{number_to_string, utf16_string};
use serde_json::{Map, Value};
use url::form_urlencoded;

const OBJECT_METHODS: &str = "toString toLocaleString valueOf hasOwnProperty isPrototypeOf propertyIsEnumerable __defineGetter__ __defineSetter__ __lookupGetter__ __lookupSetter__";
const ARRAY_METHODS: &str = "at concat copyWithin entries every fill filter find findIndex findLast findLastIndex flat flatMap forEach includes indexOf join keys lastIndexOf map pop push reduce reduceRight reverse shift slice some sort splice toLocaleString toReversed toSorted toSpliced toString unshift values with";
const STRING_METHODS: &str = "anchor at big blink bold charAt charCodeAt codePointAt concat endsWith fixed fontcolor fontsize includes indexOf isWellFormed italics lastIndexOf link localeCompare match matchAll normalize padEnd padStart repeat replace replaceAll search slice small split startsWith strike sub substr substring sup toLocaleLowerCase toLocaleUpperCase toLowerCase toString toUpperCase toWellFormed trim trimEnd trimLeft trimRight trimStart valueOf";
const NUMBER_METHODS: &str = "toExponential toFixed toLocaleString toPrecision toString valueOf";
const BOOLEAN_METHODS: &str = "toString valueOf";

/// A JS value as it crosses the bridge, keeping `undefined` and plain objects shaped like a marker
/// apart.
#[derive(Clone, Debug)]
enum Js {
    Undefined,
    Null,
    Bool(bool),
    Num(f64),
    Str(Vec<u16>),
    Arr(Vec<Js>),
    Obj(Vec<(String, Js)>),
}

fn from_raw(value: &Value) -> Js {
    match value {
        Value::Null => Js::Null,
        Value::Bool(b) => Js::Bool(*b),
        Value::Number(n) => Js::Num(n.as_f64().unwrap_or(f64::NAN)),
        Value::String(s) => Js::Str(s.encode_utf16().collect()),
        Value::Array(items) => Js::Arr(items.iter().map(from_raw).collect()),
        Value::Object(map) => from_raw_object(map),
    }
}

fn from_raw_object(map: &Map<String, Value>) -> Js {
    if map.len() == 1 {
        if let Some(Value::Object(inner)) = map.get("$object") {
            return object_entries(inner);
        }
        if map.get("$undefined").and_then(Value::as_bool) == Some(true) {
            return Js::Undefined;
        }
        if let Some(Value::String(text)) = map.get("$num") {
            let n = match text.as_str() {
                "NaN" => f64::NAN,
                "Infinity" => f64::INFINITY,
                "-Infinity" => f64::NEG_INFINITY,
                "-0" => -0.0,
                _ => return object_entries(map),
            };
            return Js::Num(n);
        }
        if let Some(Value::Array(units)) = map.get("$utf16") {
            let units: Option<Vec<u16>> = units
                .iter()
                .map(|u| u.as_u64().and_then(|n| u16::try_from(n).ok()))
                .collect();
            if let Some(units) = units {
                return Js::Str(units);
            }
        }
    }
    object_entries(map)
}

fn object_entries(map: &Map<String, Value>) -> Js {
    Js::Obj(map.iter().map(|(k, v)| (k.clone(), from_raw(v))).collect())
}

fn canonical_index(key: &str) -> Option<usize> {
    if key == "0" {
        return Some(0);
    }
    let bytes = key.as_bytes();
    if bytes.is_empty() || bytes[0] == b'0' || !bytes.iter().all(|b| b.is_ascii_digit()) {
        return None;
    }
    key.parse::<u32>()
        .ok()
        .filter(|&n| n < u32::MAX)
        .map(|n| n as usize)
}

fn function_text(name: &str) -> Js {
    Js::Str(
        format!("function {name}() {{ [native code] }}")
            .encode_utf16()
            .collect(),
    )
}

fn proto_method(names: &str, key: &str) -> Option<Js> {
    names
        .split(' ')
        .any(|name| name == key)
        .then(|| function_text(key))
}

fn proto_of(target: &Js) -> Js {
    match target {
        Js::Arr(_) => Js::Arr(Vec::new()),
        Js::Str(_) => Js::Str(Vec::new()),
        Js::Num(_) => Js::Num(0.0),
        Js::Bool(_) => Js::Bool(false),
        _ => Js::Obj(Vec::new()),
    }
}

fn object_proto(target: &Js, key: &str) -> Option<Js> {
    match key {
        "__proto__" => Some(proto_of(target)),
        "constructor" => {
            let name = match target {
                Js::Arr(_) => "Array",
                Js::Str(_) => "String",
                Js::Num(_) => "Number",
                Js::Bool(_) => "Boolean",
                _ => "Object",
            };
            Some(function_text(name))
        }
        _ => proto_method(OBJECT_METHODS, key),
    }
}

fn get_prop(target: &Js, key: &str) -> Js {
    match target {
        Js::Obj(entries) => entries
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.clone())
            .or_else(|| object_proto(target, key))
            .unwrap_or(Js::Undefined),
        Js::Arr(items) => {
            if key == "length" {
                return Js::Num(items.len() as f64);
            }
            if let Some(index) = canonical_index(key) {
                return items.get(index).cloned().unwrap_or(Js::Undefined);
            }
            proto_method(ARRAY_METHODS, key)
                .or_else(|| object_proto(target, key))
                .unwrap_or(Js::Undefined)
        }
        Js::Str(units) => {
            if key == "length" {
                return Js::Num(units.len() as f64);
            }
            if let Some(index) = canonical_index(key) {
                return units
                    .get(index)
                    .map(|&unit| Js::Str(vec![unit]))
                    .unwrap_or(Js::Undefined);
            }
            proto_method(STRING_METHODS, key)
                .or_else(|| object_proto(target, key))
                .unwrap_or(Js::Undefined)
        }
        Js::Num(_) => proto_method(NUMBER_METHODS, key)
            .or_else(|| object_proto(target, key))
            .unwrap_or(Js::Undefined),
        Js::Bool(_) => proto_method(BOOLEAN_METHODS, key)
            .or_else(|| object_proto(target, key))
            .unwrap_or(Js::Undefined),
        Js::Undefined | Js::Null => Js::Undefined,
    }
}

/// JS `String(value)` / ToString for the values the bridge passes.
fn to_js_string(value: &Js) -> Result<Vec<u16>, String> {
    match value {
        Js::Undefined => Ok("undefined".encode_utf16().collect()),
        Js::Null => Ok("null".encode_utf16().collect()),
        Js::Bool(true) => Ok("true".encode_utf16().collect()),
        Js::Bool(false) => Ok("false".encode_utf16().collect()),
        Js::Num(n) => Ok(number_to_string(*n).encode_utf16().collect()),
        Js::Str(units) => Ok(units.clone()),
        Js::Arr(items) => {
            let mut out = Vec::new();
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(u16::from(b','));
                }
                if !matches!(item, Js::Undefined | Js::Null) {
                    out.extend(to_js_string(item)?);
                }
            }
            Ok(out)
        }
        Js::Obj(entries) => {
            // A plain object inherits Object.prototype.toString(); an own `toString` shadows it
            // and no value of a JSON object is callable, so ToPrimitive runs out of alternatives.
            if entries.iter().any(|(key, _)| key == "toString") {
                Err("TypeError: Cannot convert object to primitive value".to_string())
            } else {
                Ok("[object Object]".encode_utf16().collect())
            }
        }
    }
}

fn truthy(value: &Js) -> bool {
    match value {
        Js::Undefined | Js::Null => false,
        Js::Bool(b) => *b,
        Js::Num(n) => *n != 0.0 && !n.is_nan(),
        Js::Str(units) => !units.is_empty(),
        Js::Arr(_) | Js::Obj(_) => true,
    }
}

/// JS `Object.entries(value)`: integer-index keys first in numeric order, then string keys in
/// insertion order.
fn query_entries(query: &Js) -> Vec<(Vec<u16>, Js)> {
    match query {
        Js::Obj(entries) => {
            let mut indexes: Vec<(u32, &str, &Js)> = entries
                .iter()
                .filter_map(|(k, v)| {
                    canonical_index(k)
                        .and_then(|n| u32::try_from(n).ok().map(|n| (n, k.as_str(), v)))
                })
                .collect();
            indexes.sort_by_key(|(n, _, _)| *n);
            let mut out: Vec<(Vec<u16>, Js)> = indexes
                .into_iter()
                .map(|(_, k, v)| (k.encode_utf16().collect(), v.clone()))
                .collect();
            out.extend(
                entries
                    .iter()
                    .filter(|(k, _)| canonical_index(k).is_none())
                    .map(|(k, v)| (k.encode_utf16().collect(), v.clone())),
            );
            out
        }
        Js::Arr(items) => items
            .iter()
            .enumerate()
            .map(|(i, v)| (i.to_string().encode_utf16().collect(), v.clone()))
            .collect(),
        Js::Str(units) => units
            .iter()
            .enumerate()
            .map(|(i, &unit)| (i.to_string().encode_utf16().collect(), Js::Str(vec![unit])))
            .collect(),
        _ => Vec::new(),
    }
}

fn encode_query(query: &Js) -> Result<String, String> {
    let mut out = String::new();
    for (i, (key, value)) in query_entries(query).into_iter().enumerate() {
        let key = String::from_utf16_lossy(&key);
        let value = String::from_utf16_lossy(&to_js_string(&value)?);
        if i > 0 {
            out.push('&');
        }
        push_form(&mut out, &key);
        out.push('=');
        push_form(&mut out, &value);
    }
    Ok(out)
}

/// One name or value of `application/x-www-form-urlencoded`, as `URLSearchParams` writes it.
fn push_form(out: &mut String, text: &str) {
    for piece in form_urlencoded::byte_serialize(text.as_bytes()) {
        out.push_str(piece);
    }
}

/// `fillPath`: substitutes `/:name` and `/:name?` segments verbatim.
fn fill_path(path: &str, params: &Js) -> Result<Vec<u16>, String> {
    let chars: Vec<char> = path.chars().collect();
    let mut out = Vec::with_capacity(path.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '/' && chars.get(i + 1) == Some(&':') {
            let start = i + 2;
            let mut end = start;
            while chars
                .get(end)
                .is_some_and(|c| c.is_ascii_alphanumeric() || *c == '_')
            {
                end += 1;
            }
            if end > start {
                let name: String = chars[start..end].iter().collect();
                let optional = chars.get(end) == Some(&'?');
                let next = end + usize::from(optional);
                let value = get_prop(params, &name);
                if matches!(value, Js::Undefined | Js::Null) {
                    if !optional {
                        return Err(format!("TypeError: Expected \"{name}\" to be defined"));
                    }
                } else {
                    out.push(u16::from(b'/'));
                    out.extend(to_js_string(&value)?);
                }
                i = next;
                continue;
            }
        }
        let mut units = [0u16; 2];
        out.extend_from_slice(chars[i].encode_utf16(&mut units));
        i += 1;
    }
    Ok(out)
}

/// Implementation of `buildURL`.
pub fn build_url(path: String, arg1: serde_json::Value) -> Result<serde_json::Value, String> {
    let options = from_raw(&arg1);
    if matches!(options, Js::Null) {
        return Err(
            "TypeError: Cannot destructure property 'params' of '(intermediate value)(intermediate value)(intermediate value)' as it is null."
                .to_string(),
        );
    }
    let (params, query, fragment) = if matches!(options, Js::Undefined) {
        (Js::Undefined, Js::Undefined, Js::Undefined)
    } else {
        (
            get_prop(&options, "params"),
            get_prop(&options, "query"),
            get_prop(&options, "fragment"),
        )
    };
    let params = if matches!(params, Js::Null | Js::Undefined) {
        Js::Obj(Vec::new())
    } else {
        params
    };
    let pathname = fill_path(&path, &params)?;
    let query_params = if truthy(&query) {
        encode_query(&query)?
    } else {
        String::new()
    };
    let mut out = pathname;
    if !query_params.is_empty() {
        out.push(u16::from(b'?'));
        out.extend(query_params.encode_utf16());
    }
    match &fragment {
        Js::Null | Js::Undefined => {}
        _ if truthy(&fragment) => {
            out.push(u16::from(b'#'));
            out.extend(to_js_string(&fragment)?);
        }
        _ => out.extend(to_js_string(&fragment)?),
    }
    Ok(utf16_string(&out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn no_options() -> Value {
        json!({ "$undefined": true })
    }

    #[test]
    fn builds_static_and_parameterized_paths() {
        assert_eq!(build_url("/pods".into(), no_options()), Ok(json!("/pods")));
        assert_eq!(build_url("/pods".into(), json!({})), Ok(json!("/pods")));
        assert_eq!(
            build_url(
                "/crd/:group/:name".into(),
                json!({"params": {"group": "g", "name": "n"}})
            ),
            Ok(json!("/crd/g/n"))
        );
        assert_eq!(
            build_url(
                "/crd/:group/:name".into(),
                json!({"params": {"group": "my/group", "name": "café 100%?x#y"}})
            ),
            Ok(json!("/crd/my/group/café 100%?x#y"))
        );
    }

    #[test]
    fn handles_optional_parameters_and_missing_required_ones() {
        assert_eq!(
            build_url("/helm/releases/:namespace?/:name?".into(), no_options()),
            Ok(json!("/helm/releases"))
        );
        assert_eq!(
            build_url(
                "/helm/releases/:namespace?/:name?".into(),
                json!({"params": {"namespace": "kube-system"}})
            ),
            Ok(json!("/helm/releases/kube-system"))
        );
        assert_eq!(
            build_url(
                "/helm/releases/:namespace?/:name?".into(),
                json!({"params": {"namespace": "kube-system", "name": "coredns"}})
            ),
            Ok(json!("/helm/releases/kube-system/coredns"))
        );
        assert_eq!(
            build_url(
                "/helm/releases/:namespace?/:name?".into(),
                json!({"params": {"namespace": null, "name": {"$undefined": true}}})
            ),
            Ok(json!("/helm/releases"))
        );
        assert_eq!(
            build_url(
                "/helm/releases/:namespace?/:name?".into(),
                json!({"params": {"namespace": ""}})
            ),
            Ok(json!("/helm/releases/"))
        );
        assert_eq!(
            build_url("/pods/:namespace".into(), no_options()),
            Err("TypeError: Expected \"namespace\" to be defined".into())
        );
        assert_eq!(
            build_url(
                "/pods/:namespace".into(),
                json!({"params": {"namespace": null}})
            ),
            Err("TypeError: Expected \"namespace\" to be defined".into())
        );
        assert_eq!(
            build_url(
                "/preferences/extension/:extensionId/:preferenceTabId?".into(),
                json!({"params": {"extensionId": "my-ext"}})
            ),
            Ok(json!("/preferences/extension/my-ext"))
        );
    }

    #[test]
    fn rejects_null_options_and_converts_parameter_values_like_js() {
        assert!(
            build_url("/pods".into(), Value::Null)
                .is_err_and(|e| e.starts_with("TypeError: Cannot destructure property 'params'"))
        );
        assert_eq!(
            build_url("/static".into(), json!(true)),
            Ok(json!("/static"))
        );
        assert_eq!(
            build_url("/:a/:b".into(), json!({"params": {"a": 0, "b": false}})),
            Ok(json!("/0/false"))
        );
        assert_eq!(
            build_url("/:a".into(), json!({"params": {"a": [1, null, 2]}})),
            Ok(json!("/1,,2"))
        );
        assert_eq!(
            build_url("/:a".into(), json!({"params": {"a": {}}})),
            Ok(json!("/[object Object]"))
        );
        assert_eq!(
            build_url(
                "/:a".into(),
                json!({"params": {"a": {"$object": {"$undefined": true}}}})
            ),
            Ok(json!("/[object Object]"))
        );
        assert_eq!(
            build_url("/:a".into(), json!({"params": {"a": {"toString": "x"}}})),
            Err("TypeError: Cannot convert object to primitive value".into())
        );
    }

    #[test]
    fn matches_the_path_regex_subset() {
        assert_eq!(
            build_url(
                "/:café/:x".into(),
                json!({"params": {"caf": "C", "x": "X"}})
            ),
            Ok(json!("/Cé/X"))
        );
        assert_eq!(
            build_url("/:名前/:x".into(), json!({"params": {"x": "X"}})),
            Ok(json!("/:名前/X"))
        );
        assert_eq!(
            build_url(
                "/:_1/:A9/:a-b".into(),
                json!({"params": {"_1": "one", "A9": "nine", "a": "A"}})
            ),
            Ok(json!("/one/nine/A-b"))
        );
        assert_eq!(
            build_url("/:a?x".into(), json!({"params": {}})),
            Ok(json!("x"))
        );
        assert_eq!(
            build_url("/:a?x".into(), json!({"params": {"a": "A"}})),
            Ok(json!("/Ax"))
        );
        assert_eq!(
            build_url("/:a??".into(), json!({"params": {}})),
            Ok(json!("?"))
        );
        assert_eq!(
            build_url("//:a".into(), json!({"params": {"a": "v"}})),
            Ok(json!("//v"))
        );
        assert_eq!(
            build_url("/:/:a".into(), json!({"params": {"a": "v"}})),
            Ok(json!("/:/v"))
        );
        assert_eq!(
            build_url("/:a/:a".into(), json!({"params": {"a": "v"}})),
            Ok(json!("/v/v"))
        );
    }

    #[test]
    fn looks_up_own_and_prototype_properties() {
        assert_eq!(
            build_url(
                "/:constructor/:toString/:__proto__".into(),
                json!({"params": {}})
            ),
            Ok(json!(
                "/function Object() { [native code] }/function toString() { [native code] }/[object Object]"
            ))
        );
        assert_eq!(
            build_url("/:length/:0".into(), json!({"params": "abc"})),
            Ok(json!("/3/a"))
        );
        assert_eq!(
            build_url("/:length/:0/:1".into(), json!({"params": ["x", "y"]})),
            Ok(json!("/2/x/y"))
        );
        assert_eq!(
            build_url("/:length".into(), json!({"params": []})),
            Ok(json!("/0"))
        );
        assert_eq!(
            build_url("/:01".into(), json!({"params": "abc"})),
            Err("TypeError: Expected \"01\" to be defined".into())
        );
        assert_eq!(
            build_url("/:slice/:join/:at".into(), json!({"params": ["x"]})),
            Ok(json!(
                "/function slice() { [native code] }/function join() { [native code] }/function at() { [native code] }"
            ))
        );
    }

    #[test]
    fn encodes_query_parameters_and_fragments() {
        assert_eq!(
            build_url(
                "/pods".into(),
                json!({"query": {"all": "true"}, "fragment": "top"})
            ),
            Ok(json!("/pods?all=true#top"))
        );
        assert_eq!(
            build_url(
                "/pods".into(),
                json!({"query": {"a b": "c+d", "~": "*", "é": "😀", "x": "a&b=c#d%e", "": "v"}})
            ),
            Ok(json!(
                "/pods?a+b=c%2Bd&%7E=*&%C3%A9=%F0%9F%98%80&x=a%26b%3Dc%23d%25e&=v"
            ))
        );
        assert_eq!(
            build_url(
                "/pods".into(),
                json!({"query": {"b": "1", "2": "2", "a": "3", "1": "4", "10": "5", "01": "6"}})
            ),
            Ok(json!("/pods?1=4&2=2&10=5&b=1&a=3&01=6"))
        );
        assert_eq!(
            build_url(String::new(), json!({"query": {"a": "1"}})),
            Ok(json!("?a=1"))
        );
        assert_eq!(
            build_url("/pods".into(), json!({"query": {}, "fragment": "top"})),
            Ok(json!("/pods#top"))
        );
        assert_eq!(
            build_url("/pods".into(), json!({"fragment": "a#b c"})),
            Ok(json!("/pods#a#b c"))
        );
        assert_eq!(
            build_url("/pods".into(), json!({"fragment": false})),
            Ok(json!("/podsfalse"))
        );
        assert_eq!(
            build_url("/pods".into(), json!({"fragment": 0})),
            Ok(json!("/pods0"))
        );
        assert_eq!(
            build_url("/pods".into(), json!({"fragment": []})),
            Ok(json!("/pods#"))
        );
        assert_eq!(
            build_url("/pods".into(), json!({"fragment": {}})),
            Ok(json!("/pods#[object Object]"))
        );
        assert_eq!(
            build_url("/pods".into(), json!({"fragment": {"toString": "x"}})),
            Err("TypeError: Cannot convert object to primitive value".into())
        );
    }

    #[test]
    fn coerces_query_values_and_keys_like_url_search_params() {
        assert_eq!(
            build_url(
                "/pods".into(),
                json!({"query": {
                    "null": null,
                    "undef": {"$undefined": true},
                    "bool": true,
                    "num": 1.5,
                    "negzero": {"$num": "-0"},
                    "nan": {"$num": "NaN"},
                    "arr": [1, 2, null, {"$undefined": true}, "x"],
                    "nest": [1, [2, 3]],
                    "obj": {"a": 1}
                }})
            ),
            Ok(json!(
                "/pods?null=null&undef=undefined&bool=true&num=1.5&negzero=0&nan=NaN&arr=1%2C2%2C%2C%2Cx&nest=1%2C2%2C3&obj=%5Bobject+Object%5D"
            ))
        );
        assert_eq!(
            build_url("/pods".into(), json!({"query": ["a", "b", null]})),
            Ok(json!("/pods?0=a&1=b&2=null"))
        );
        assert_eq!(
            build_url("/pods".into(), json!({"query": "ab"})),
            Ok(json!("/pods?0=a&1=b"))
        );
        assert_eq!(
            build_url("/pods".into(), json!({"query": "😀"})),
            Ok(json!("/pods?0=%EF%BF%BD&1=%EF%BF%BD"))
        );
        assert_eq!(
            build_url("/pods".into(), json!({"query": {"a": {"$utf16": [55296]}}})),
            Ok(json!("/pods?a=%EF%BF%BD"))
        );
        assert_eq!(
            build_url("/pods".into(), json!({"query": {"a": {"toString": "x"}}})),
            Err("TypeError: Cannot convert object to primitive value".into())
        );
        assert_eq!(
            build_url("/pods".into(), json!({"query": {"a": {"valueOf": "x"}}})),
            Ok(json!("/pods?a=%5Bobject+Object%5D"))
        );
        assert_eq!(
            build_url(
                "/pods".into(),
                json!({"query": {"a": {"$object": {"$undefined": true}}}})
            ),
            Ok(json!("/pods?a=%5Bobject+Object%5D"))
        );
        assert_eq!(
            build_url("/pods".into(), json!({"query": 5})),
            Ok(json!("/pods"))
        );
        assert_eq!(
            build_url("/pods".into(), json!({"query": true})),
            Ok(json!("/pods"))
        );
    }

    #[test]
    fn keeps_lone_surrogates_from_parameter_values() {
        assert_eq!(
            build_url("/:a".into(), json!({"params": {"a": {"$utf16": [55296]}}})),
            Ok(json!({"$utf16": [47, 55296]}))
        );
    }
}
