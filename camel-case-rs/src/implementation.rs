//! Core Rust implementation.

#![forbid(unsafe_code)]

use icu_properties::props::{EmojiPresentation, ExtendedPictographic, GeneralCategory};
use icu_properties::{
    CodePointMapData, CodePointMapDataBorrowed, CodePointSetData, CodePointSetDataBorrowed,
};
use serde_json::{Map, Value};

const LU: u8 = 1;
const LL: u8 = 2;
const LETTER: u8 = 4;
const DIGIT: u8 = 8;
const EMOJI: u8 = 16;
const EXTPICT: u8 = 32;

type Gc = CodePointMapDataBorrowed<'static, GeneralCategory>;
type Cps = CodePointSetDataBorrowed<'static>;

fn classify(c: char, gc: Gc, ep: Cps, ext: Cps) -> u8 {
    let mut f = 0;
    match gc.get(c) {
        GeneralCategory::UppercaseLetter => f |= LU | LETTER,
        GeneralCategory::LowercaseLetter => f |= LL | LETTER,
        GeneralCategory::TitlecaseLetter
        | GeneralCategory::ModifierLetter
        | GeneralCategory::OtherLetter => f |= LETTER,
        _ => {}
    }
    if c.is_ascii_digit() {
        f |= DIGIT;
    }
    if ep.contains(c) {
        f |= EMOJI;
    }
    if ext.contains(c) {
        f |= EXTPICT;
    }
    f
}

/// es-toolkit `words`: `/\p{Lu}?\p{Ll}+|[0-9]+|\p{Lu}+(?!\p{Ll})|\p{Emoji_Presentation}|\p{Extended_Pictographic}|\p{L}+/gu`.
fn words(s: &str, gc: Gc, ep: Cps, ext: Cps) -> Vec<&str> {
    let chars: Vec<(usize, u8)> = s
        .char_indices()
        .map(|(i, c)| (i, classify(c, gc, ep, ext)))
        .collect();
    let mut out = Vec::new();
    let n = chars.len();
    let mut i = 0;
    while i < n {
        let start = i;
        let f = chars[i].1;
        if f & LL != 0 || (f & LU != 0 && i + 1 < n && chars[i + 1].1 & LL != 0) {
            i += 1;
            while i < n && chars[i].1 & LL != 0 {
                i += 1;
            }
        } else if f & DIGIT != 0 {
            i += 1;
            while i < n && chars[i].1 & DIGIT != 0 {
                i += 1;
            }
        } else if f & LU != 0 {
            let run = i;
            while i < n && chars[i].1 & LU != 0 {
                i += 1;
            }
            if i < n && chars[i].1 & LL != 0 && i - run >= 2 {
                i -= 1;
            }
        } else if f & (EMOJI | EXTPICT) != 0 {
            i += 1;
        } else if f & LETTER != 0 {
            i += 1;
            while i < n && chars[i].1 & LETTER != 0 {
                i += 1;
            }
        } else {
            i += 1;
            continue;
        }
        let end = if i < n { chars[i].0 } else { s.len() };
        out.push(&s[chars[start].0..end]);
    }
    out
}

fn capitalize_into(w: &str, out: &mut String) {
    if let Some(first) = w.chars().next() {
        if first.len_utf16() == 1 {
            out.extend(first.to_uppercase());
        } else {
            out.push(first);
        }
        out.push_str(&w[first.len_utf8()..].to_lowercase());
    }
}

fn camel_case(s: &str) -> String {
    let gc = CodePointMapData::<GeneralCategory>::new();
    let ep = CodePointSetData::new::<EmojiPresentation>();
    let ext = CodePointSetData::new::<ExtendedPictographic>();
    let words = words(s, gc, ep, ext);
    let Some((first, rest)) = words.split_first() else {
        return String::new();
    };
    let mut out = first.to_lowercase();
    for w in rest {
        capitalize_into(w, &mut out);
    }
    out
}

fn convert(value: Value) -> Value {
    match value {
        Value::Array(items) => Value::Array(items.into_iter().map(convert).collect()),
        Value::Object(obj) => {
            let mut out = Map::new();
            for (key, value) in obj {
                let value = match value {
                    Value::Array(_) | Value::Object(_) => convert(value),
                    other => other,
                };
                out.insert(camel_case(&key), value);
            }
            Value::Object(out)
        }
        other => other,
    }
}

/// Implementation of `toCamelCase`.
pub fn to_camel_case(obj: serde_json::Value) -> Result<serde_json::Value, String> {
    Ok(convert(obj))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn splits_and_joins_words_like_es_toolkit() {
        for (input, expected) in [
            ("", ""),
            ("foo_bar", "fooBar"),
            ("FOO_BAR", "fooBar"),
            ("XMLHttpRequest", "xmlHttpRequest"),
            ("ABCd", "abCd"),
            ("ABc", "aBc"),
            ("foo2bar", "foo2Bar"),
            ("v1beta1", "v1Beta1"),
            ("Keep unicode 😅", "keepUnicode😅"),
            ("👨‍👩‍👧‍👦test", "👨👩👧👦Test"),
            ("☀️", "☀"),
            ("a\u{301}b", "aB"),
            ("ΣΣ", "σς"),
            ("İstanbul", "i\u{307}stanbul"),
            ("foo \u{10428}", "foo\u{10428}"),
            ("\u{10400}\u{10428}", "\u{10428}\u{10428}"),
        ] {
            assert_eq!(camel_case(input), expected, "input: {input:?}");
        }
    }

    fn camel(value: Value) -> Value {
        match to_camel_case(value) {
            Ok(out) => out,
            Err(err) => {
                assert!(err.is_empty());
                Value::Null
            }
        }
    }

    #[test]
    fn converts_nested_objects_and_arrays() {
        let input = json!({
            "foo_bar": [{"baz_qux": 1}, null, "x_y"],
            "a_b": null,
            "n": 3,
            "http_response": {"inner_key": {"deep-key": true}},
        });
        let expected = json!({
            "fooBar": [{"bazQux": 1}, null, "x_y"],
            "aB": null,
            "n": 3,
            "httpResponse": {"innerKey": {"deepKey": true}},
        });
        assert_eq!(camel(input), expected);
    }

    #[test]
    fn collisions_overwrite_value_and_keep_first_key_position() {
        let out = camel(json!({"foo_bar": {"x": 1}, "z_z": 0, "fooBar": {"y": 2}}));
        let key_order: Vec<&str> = match out.as_object() {
            Some(map) => map.keys().map(String::as_str).collect(),
            None => Vec::new(),
        };
        assert_eq!(key_order, vec!["fooBar", "zZ"]);
        assert_eq!(out["fooBar"], json!({"y": 2}));
    }

    #[test]
    fn leaves_non_objects_unchanged() {
        for value in [json!(null), json!(true), json!(7), json!("snake_case")] {
            assert_eq!(camel(value.clone()), value);
        }
    }
}
