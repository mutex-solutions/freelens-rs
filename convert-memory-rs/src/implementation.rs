//! Core Rust implementation.

#![forbid(unsafe_code)]

use crate::js::{as_number, is_undefined, number_to_string};
use serde_json::Value;

const BASE_MAGNITUDE: f64 = 1024.0;

const fn ipow(base: f64, exp: u8) -> f64 {
    let mut result = 1.0;
    let mut i = 0;
    while i < exp {
        result *= base;
        i += 1;
    }
    result
}

const EIB: f64 = ipow(BASE_MAGNITUDE, 6);
const BINARY: [(&str, f64); 7] = [
    ("B", 1.0),
    ("KiB", ipow(BASE_MAGNITUDE, 1)),
    ("MiB", ipow(BASE_MAGNITUDE, 2)),
    ("GiB", ipow(BASE_MAGNITUDE, 3)),
    ("TiB", ipow(BASE_MAGNITUDE, 4)),
    ("PiB", ipow(BASE_MAGNITUDE, 5)),
    ("EiB", EIB),
];
const DECIMAL: [(&str, f64); 7] = [
    ("m", 1.0 / ipow(1000.0, 1)),
    ("k", ipow(1000.0, 1)),
    ("M", ipow(1000.0, 2)),
    ("G", ipow(1000.0, 3)),
    ("T", ipow(1000.0, 4)),
    ("P", ipow(1000.0, 5)),
    ("E", ipow(1000.0, 6)),
];

/// Implementation of `unitsToBytes`.
pub fn units_to_bytes(value: String) -> Result<f64, String> {
    let bytes = value.as_bytes();
    let Some(start) = bytes.iter().position(u8::is_ascii_digit) else {
        return Ok(f64::NAN);
    };
    let mut end = start;
    while bytes.get(end).is_some_and(u8::is_ascii_digit) {
        end += 1;
    }
    if bytes.get(end) == Some(&b'.') {
        end += 1;
        while bytes.get(end).is_some_and(u8::is_ascii_digit) {
            end += 1;
        }
    }
    if matches!(bytes.get(end), Some(b'e' | b'E')) {
        let mut exp = end + 1;
        if matches!(bytes.get(exp), Some(b'+' | b'-')) {
            exp += 1;
        }
        let digits = exp;
        while bytes.get(exp).is_some_and(u8::is_ascii_digit) {
            exp += 1;
        }
        if exp > digits {
            end = exp;
        }
    }
    let parsed: f64 = match value[start..end].parse() {
        Ok(v) => v,
        Err(_) => parse_float_slice(&value[start..end]),
    };
    let Some(suffix) = suffix_at(bytes, end) else {
        return Ok(parsed);
    };
    let Some(magnitude) = magnitude_for(suffix) else {
        return Err("UnitRegex is wrong some how".to_string());
    };
    let fixed = js_to_fixed(parsed * magnitude, 1);
    Ok(parse_int_prefix(&fixed))
}

/// `parseFloat` of a slice the regex accepted, including `1.e3` which Rust's parser rejects.
fn parse_float_slice(s: &str) -> f64 {
    let normalized = match s.find(['e', 'E']) {
        Some(i) if s[..i].ends_with('.') => format!("{}0{}", &s[..i], &s[i..]),
        _ => s.to_string(),
    };
    normalized.parse().unwrap_or(f64::NAN)
}

fn suffix_at(bytes: &[u8], at: usize) -> Option<&'static str> {
    let binary = |c: u8, b: bool| match (c, b) {
        (b'K', false) => "Ki",
        (b'K', true) => "KiB",
        (b'M', false) => "Mi",
        (b'M', true) => "MiB",
        (b'G', false) => "Gi",
        (b'G', true) => "GiB",
        (b'T', false) => "Ti",
        (b'T', true) => "TiB",
        (b'P', false) => "Pi",
        (b'P', true) => "PiB",
        (b'E', false) => "Ei",
        _ => "EiB",
    };
    match *bytes.get(at)? {
        b'B' => Some("B"),
        c @ (b'K' | b'M' | b'G' | b'T' | b'P' | b'E') if bytes.get(at + 1) == Some(&b'i') => {
            Some(binary(c, bytes.get(at + 2) == Some(&b'B')))
        }
        b'm' => Some("m"),
        b'k' => Some("k"),
        c @ (b'M' | b'G' | b'T' | b'P' | b'E') => Some(match c {
            b'M' => "M",
            b'G' => "G",
            b'T' => "T",
            b'P' => "P",
            _ => "E",
        }),
        _ => None,
    }
}

fn magnitude_for(suffix: &str) -> Option<f64> {
    let hit = BINARY
        .iter()
        .find(|(k, _)| *k == suffix)
        .or_else(|| {
            BINARY
                .iter()
                .find(|(k, _)| k.len() == suffix.len() + 1 && k.starts_with(suffix))
        })
        .or_else(|| DECIMAL.iter().find(|(k, _)| *k == suffix))?;
    Some(hit.1)
}

/// JS `Number.prototype.toFixed` for the finite, non-negative values `bytesToUnits` passes.
fn js_to_fixed(x: f64, f: usize) -> String {
    if !x.is_finite() || x.abs() >= 1e21 {
        return number_to_string(x);
    }
    let body = if exact_tie(x.abs(), f) {
        let more = format!("{:.*}", f + 1, x.abs());
        increment_truncated(&more, f)
    } else {
        format!("{:.*}", f, x.abs())
    };
    if x < 0.0 { format!("-{body}") } else { body }
}

/// True when x * 10^f is exactly an odd multiple of 0.5: the tie where JS rounds away from zero
/// and Rust's formatter rounds to even.
fn exact_tie(x: f64, f: usize) -> bool {
    if x <= 0.0 || !x.is_finite() {
        return false;
    }
    let bits = x.to_bits();
    let exp_bits = ((bits >> 52) & 0x7ff) as i32;
    let frac = bits & 0x000f_ffff_ffff_ffff;
    let (mant, mut exp) = if exp_bits == 0 {
        (frac, -1074)
    } else {
        ((1u64 << 52) | frac, exp_bits - 1075)
    };
    if mant == 0 {
        return false;
    }
    let zeros = mant.trailing_zeros() as i32;
    exp += zeros;
    exp + f as i32 == -1
}

fn increment_truncated(s: &str, f: usize) -> String {
    let dot = s.find('.').unwrap_or(s.len());
    let mut digits: Vec<u8> = s.bytes().filter(|&b| b != b'.').collect();
    digits.truncate(dot + f);
    let mut i = digits.len();
    loop {
        if i == 0 {
            digits.insert(0, b'1');
            break;
        }
        i -= 1;
        if digits[i] == b'9' {
            digits[i] = b'0';
        } else {
            digits[i] += 1;
            break;
        }
    }
    if f == 0 {
        return String::from_utf8_lossy(&digits).into_owned();
    }
    let split = digits.len() - f;
    format!(
        "{}.{}",
        String::from_utf8_lossy(&digits[..split]),
        String::from_utf8_lossy(&digits[split..])
    )
}

fn parse_int_prefix(s: &str) -> f64 {
    let bytes = s.as_bytes();
    let mut i = 0;
    while bytes.get(i).is_some_and(u8::is_ascii_whitespace) {
        i += 1;
    }
    let negative = bytes.get(i) == Some(&b'-');
    if matches!(bytes.get(i), Some(b'+' | b'-')) {
        i += 1;
    }
    let start = i;
    while bytes.get(i).is_some_and(u8::is_ascii_digit) {
        i += 1;
    }
    if i == start {
        return f64::NAN;
    }
    let n: f64 = s[start..i].parse().unwrap_or(f64::NAN);
    if negative { -n } else { n }
}

fn to_number(value: &Value) -> f64 {
    if let Some(n) = as_number(value) {
        return n;
    }
    match value {
        Value::Null => 0.0,
        Value::Bool(b) => {
            if *b {
                1.0
            } else {
                0.0
            }
        }
        Value::String(s) => string_to_number(s),
        Value::Array(items) => {
            let joined = items.iter().map(js_to_string).collect::<Vec<_>>().join(",");
            string_to_number(&joined)
        }
        _ => f64::NAN,
    }
}

/// JS `String(value)` for the values `Array.prototype.join` stringifies.
fn js_to_string(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::Bool(b) => b.to_string(),
        Value::String(s) => s.clone(),
        Value::Array(items) => items
            .iter()
            .map(|item| match item {
                Value::Null => String::new(),
                _ if is_undefined(item) => String::new(),
                _ => js_to_string(item),
            })
            .collect::<Vec<_>>()
            .join(","),
        _ if is_undefined(value) => String::new(),
        _ => match as_number(value) {
            Some(n) => number_to_string(n),
            None => "[object Object]".to_string(),
        },
    }
}

fn string_to_number(s: &str) -> f64 {
    let t = s.trim();
    if t.is_empty() {
        return 0.0;
    }
    if t.strip_prefix('+').unwrap_or(t) == number_to_string(f64::INFINITY) {
        return f64::INFINITY;
    }
    if t == number_to_string(f64::NEG_INFINITY) {
        return f64::NEG_INFINITY;
    }
    if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        return u128::from_str_radix(hex, 16).map_or(f64::NAN, |v| v as f64);
    }
    if let Some(bin) = t.strip_prefix("0b").or_else(|| t.strip_prefix("0B")) {
        return u128::from_str_radix(bin, 2).map_or(f64::NAN, |v| v as f64);
    }
    if let Some(oct) = t.strip_prefix("0o").or_else(|| t.strip_prefix("0O")) {
        return u128::from_str_radix(oct, 8).map_or(f64::NAN, |v| v as f64);
    }
    let body = t
        .strip_prefix('+')
        .or_else(|| t.strip_prefix('-'))
        .unwrap_or(t);
    let mut has_digit = false;
    let mut dots = 0;
    let mut exp = false;
    for (i, c) in body.char_indices() {
        match c {
            '0'..='9' => has_digit = true,
            '.' if dots == 0 && !exp => dots += 1,
            'e' | 'E' if !exp && has_digit && i + 1 < body.len() => exp = true,
            '+' | '-' if exp && i > 0 && matches!(body.as_bytes()[i - 1], b'e' | b'E') => {}
            _ => return f64::NAN,
        }
    }
    if !has_digit {
        return f64::NAN;
    }
    t.parse().unwrap_or(f64::NAN)
}

fn options_precision(arg1: &Value) -> Result<Value, String> {
    if arg1.is_null() {
        return Err("TypeError: Cannot read properties of null (reading 'precision')".to_string());
    }
    if is_undefined(arg1) {
        return Ok(Value::from(1));
    }
    if let Some(map) = arg1.as_object() {
        match map.get("precision") {
            Some(value) if !is_undefined(value) => return Ok(value.clone()),
            _ => return Ok(Value::from(1)),
        }
    }
    Ok(Value::from(1))
}

fn precision_digits(raw: &Value) -> Result<usize, String> {
    let n = to_number(raw);
    let f = if n.is_nan() || n == 0.0 {
        0.0
    } else if n.is_infinite() {
        n
    } else {
        n.trunc()
    };
    if !f.is_finite() || f < 0.0 || f > 100.0 {
        return Err("RangeError: toFixed() digits argument must be between 0 and 100".to_string());
    }
    Ok(f as usize)
}

/// Implementation of `bytesToUnits`.
pub fn bytes_to_units(bytes: f64, arg1: Value) -> Result<String, String> {
    let raw_precision = options_precision(&arg1)?;
    if !(bytes > 0.0 && bytes.is_finite()) {
        return Ok("N/A".to_string());
    }
    let precision = precision_digits(&raw_precision)?;
    let index = (bytes.ln() / BASE_MAGNITUDE.ln()).floor();
    let (suffix, magnitude) = if index.is_nan() || index < 1.0 {
        BINARY[0]
    } else if index <= 6.0 {
        BINARY[index as usize]
    } else {
        ("EiB", EIB)
    };
    Ok(format!(
        "{}{}",
        js_to_fixed(bytes / magnitude, precision),
        suffix
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_units_scalars_and_suffixes() {
        assert_eq!(units_to_bytes("1234".into()), Ok(1234.0));
        assert!(units_to_bytes("nope".into()).unwrap_or(0.0).is_nan());
        assert_eq!(
            units_to_bytes("I am not a number, but this is 0.1".into()),
            Ok(0.1)
        );
        assert_eq!(units_to_bytes("1KiB".into()), Ok(1024.0));
        assert_eq!(units_to_bytes("1Ki".into()), Ok(1024.0));
        assert_eq!(units_to_bytes("500k".into()), Ok(500_000.0));
        assert_eq!(units_to_bytes("3000m".into()), Ok(3.0));
        assert_eq!(units_to_bytes("1E".into()), Ok(1e18));
        assert_eq!(units_to_bytes("1E3".into()), Ok(1000.0));
        assert_eq!(units_to_bytes("1.e3".into()), Ok(1000.0));
        assert_eq!(units_to_bytes("1.e".into()), Ok(1.0));
        assert_eq!(units_to_bytes("1e21Ki".into()), Ok(1.0));
        assert!(units_to_bytes("1e999Ki".into()).unwrap_or(0.0).is_nan());
        assert_eq!(units_to_bytes("0.98B".into()), Ok(1.0));
    }

    #[test]
    fn formats_units_and_options() {
        assert_eq!(bytes_to_units(100.0, json!({})), Ok("100.0B".into()));
        assert_eq!(bytes_to_units(1024.0, json!({})), Ok("1.0KiB".into()));
        assert_eq!(bytes_to_units(1280.0, json!({})), Ok("1.3KiB".into()));
        assert_eq!(
            bytes_to_units(1280.0, json!({"precision": 2})),
            Ok("1.25KiB".into())
        );
        assert_eq!(bytes_to_units(0.0, json!({})), Ok("N/A".into()));
        assert_eq!(bytes_to_units(f64::NAN, json!({})), Ok("N/A".into()));
        assert_eq!(bytes_to_units(f64::INFINITY, json!({})), Ok("N/A".into()));
        assert_eq!(
            bytes_to_units(1024.0, json!({"precision": -1})),
            Err("RangeError: toFixed() digits argument must be between 0 and 100".into())
        );
        assert!(bytes_to_units(1024.0, Value::Null).is_err());
        assert_eq!(
            bytes_to_units(-1.0, json!({"precision": -1})),
            Ok("N/A".into())
        );
        assert_eq!(
            bytes_to_units(1024.0, json!({"precision": null})),
            Ok("1KiB".into())
        );
    }

    #[test]
    fn to_fixed_rounds_ties_away_from_zero() {
        assert_eq!(js_to_fixed(1.25, 1), "1.3");
        assert_eq!(js_to_fixed(2.5, 0), "3");
        assert_eq!(js_to_fixed(0.125, 2), "0.13");
        assert_eq!(js_to_fixed(1.15, 1), "1.1");
        assert_eq!(js_to_fixed(1024.0f64.powi(6), 1), "1152921504606846976.0");
        assert_eq!(js_to_fixed(1e21, 1), "1e+21");
        assert_eq!(js_to_fixed(f64::INFINITY, 1), "Infinity");
    }
}
