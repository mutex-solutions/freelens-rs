//! Core Rust implementation.

#![forbid(unsafe_code)]

use crate::js::{self, RegExp};
use regress::{Flags, Regex};
use serde_json::{Map, Value};

/// Implementation of `namedCaptures`.
///
/// Implementation detail.
pub fn named_captures(regex: &mut RegExp, value: String) -> Result<Value, String> {
    let mut flags = Flags::from(regex.flags.as_str());
    flags.unicode = flags.unicode || flags.unicode_sets;
    let pattern = Regex::with_flags(&regex.source, flags).map_err(|e| e.to_string())?;
    let units: Vec<u16> = value.encode_utf16().collect();
    let found = if flags.unicode {
        pattern.find_from_utf16(&units, 0).next()
    } else {
        pattern.find_from_ucs2(&units, 0).next()
    };
    let Some(found) = found else {
        return Ok(js::undefined());
    };
    if regex.flags.contains('y') && found.range.start != 0 {
        return Ok(js::undefined());
    }
    let mut groups = Map::new();
    for (name, range) in found.named_groups() {
        let captured = range
            .and_then(|range| units.get(range))
            .map_or_else(js::undefined, js::utf16_string);
        groups.insert(name.to_owned(), captured);
    }
    if groups.is_empty() {
        return Ok(js::undefined());
    }
    let single = groups.len() == 1 && groups.keys().next().is_some_and(|k| k.starts_with('$'));
    let groups = Value::Object(groups);
    Ok(if single {
        serde_json::json!({ "$object": groups })
    } else {
        groups
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(source: &str, flags: &str, value: &str) -> Value {
        let mut regex = RegExp {
            source: source.into(),
            flags: flags.into(),
        };
        named_captures(&mut regex, value.into()).unwrap_or_else(Value::String)
    }

    #[test]
    fn named_groups() {
        assert_eq!(
            run(r"(?<k>\w+):(?<v>\w+)", "", "a:1"),
            serde_json::json!({ "k": "a", "v": "1" })
        );
        assert_eq!(
            run(r"(?<a>x)?(?<b>y)", "", "y"),
            serde_json::json!({ "a": js::undefined(), "b": "y" })
        );
        assert_eq!(run(r"(?<a>x)", "", "z"), js::undefined());
        assert_eq!(run(r"x", "", "x"), js::undefined());
    }

    #[test]
    fn sticky_and_utf16_offsets() {
        assert_eq!(run(r"(?<a>x)", "y", "ax"), js::undefined());
        assert_eq!(
            run(r"(?<a>.)", "", "😀"),
            serde_json::json!({ "a": { "$utf16": [55357] } })
        );
        assert_eq!(run(r"(?<a>.)", "u", "😀"), serde_json::json!({ "a": "😀" }));
    }
}
