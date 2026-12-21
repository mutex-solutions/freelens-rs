//! Core Rust implementation.

#![forbid(unsafe_code)]

use serde_json::Value;

/// Implementation of `isString`.
///
/// A JS string crosses the bridge as a JSON string, or as a `{"$utf16": [...]}` marker when it
/// holds a lone surrogate. `string_units` recognizes both and nothing else.
pub fn is_string(val: Value) -> Result<bool, String> {
    Ok(val.is_string() || crate::js::string_units(&val).is_some())
}

/// Implementation of `isNumber`.
///
/// A JS number crosses the bridge as a JSON number, or as a `{"$num": ...}` marker for `NaN`,
/// the infinities and `-0`. `as_number` recognizes both and nothing else.
pub fn is_number(val: Value) -> Result<bool, String> {
    Ok(crate::js::as_number(&val).is_some())
}

/// Implementation of `isBoolean`.
///
/// JS booleans cross the bridge as JSON booleans; every other JS value crosses as something else.
pub fn is_boolean(val: Value) -> Result<bool, String> {
    Ok(val.is_boolean())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn is_string_accepts_strings_and_utf16_markers_only() {
        for value in [
            json!(""),
            json!("abc"),
            json!("0"),
            json!("true"),
            json!("null"),
            json!("🚀"),
            json!("a\u{0}b"),
            json!({"$utf16": [55296]}),
            json!({"$utf16": [56320]}),
            json!({"$utf16": [65, 55357]}),
        ] {
            assert_eq!(is_string(value.clone()), Ok(true), "value: {value}");
        }

        for value in [
            Value::Null,
            json!(true),
            json!(false),
            json!(0),
            json!(1.5),
            json!({"$num": "NaN"}),
            json!({"$num": "Infinity"}),
            json!({"$num": "-Infinity"}),
            json!({"$num": "-0"}),
            json!({"$undefined": true}),
            json!({"$bigint": "123"}),
            json!([]),
            json!([1]),
            json!({}),
            json!({"a": 1}),
            json!({"$object": {"$utf16": [65]}}),
            json!({"$object": {"$num": "NaN"}}),
            json!({"$date": "2020-01-01T00:00:00.000Z"}),
            json!({"$regexp": {"source": "a", "flags": "g"}}),
            json!({"$buffer": [65, 66]}),
            json!({"$bytes": [1, 2]}),
            json!({"$map": [["a", 1]]}),
            json!({"$set": [1, 2]}),
            json!({"$utf16": "not-an-array"}),
            json!({"$utf16": [65], "other": 1}),
            json!({"$utf16": [70000]}),
        ] {
            assert_eq!(is_string(value.clone()), Ok(false), "value: {value}");
        }
    }

    #[test]
    fn is_number_accepts_numbers_and_number_markers_only() {
        for value in [
            json!(0),
            json!(1),
            json!(-1),
            json!(3.25),
            json!(9007199254740991_i64),
            json!(1e21),
            json!(1e-7),
            json!({"$num": "-0"}),
            json!({"$num": "NaN"}),
            json!({"$num": "Infinity"}),
            json!({"$num": "-Infinity"}),
        ] {
            assert_eq!(is_number(value.clone()), Ok(true), "value: {value}");
        }

        for value in [
            Value::Null,
            json!(true),
            json!(false),
            json!(""),
            json!("0"),
            json!("NaN"),
            json!("Infinity"),
            json!({"$undefined": true}),
            json!({"$bigint": "123"}),
            json!({"$utf16": [55296]}),
            json!([]),
            json!({}),
            json!({"a": 1}),
            json!({"$object": {"$num": "NaN"}}),
            json!({"$date": "2020-01-01T00:00:00.000Z"}),
            json!({"$buffer": [65, 66]}),
            json!({"$bytes": [1, 2]}),
            json!({"$map": [["a", 1]]}),
            json!({"$set": [1, 2]}),
            json!({"$num": "not-a-number"}),
            json!({"$num": "NaN", "other": 1}),
        ] {
            assert_eq!(is_number(value.clone()), Ok(false), "value: {value}");
        }
    }

    #[test]
    fn is_boolean_accepts_booleans_only() {
        for value in [json!(true), json!(false)] {
            assert_eq!(is_boolean(value.clone()), Ok(true), "value: {value}");
        }

        for value in [
            Value::Null,
            json!(0),
            json!(1),
            json!(-1),
            json!({"$num": "NaN"}),
            json!({"$num": "-0"}),
            json!(""),
            json!("true"),
            json!("false"),
            json!("0"),
            json!({"$undefined": true}),
            json!({"$bigint": "1"}),
            json!({"$utf16": [55296]}),
            json!([]),
            json!([true]),
            json!({}),
            json!({"a": true}),
            json!({"$object": {"$undefined": true}}),
            json!({"$date": "2020-01-01T00:00:00.000Z"}),
            json!({"$buffer": [65, 66]}),
            json!({"$bytes": [1, 2]}),
            json!({"$map": [["a", 1]]}),
            json!({"$set": [1, 2]}),
        ] {
            assert_eq!(is_boolean(value.clone()), Ok(false), "value: {value}");
        }
    }
}
