//! Core Rust implementation.

#![forbid(unsafe_code)]

use crate::js::{number, undefined};
use serde_json::Value;

/// The unit converter table, matching `1000 ** n` scaling.
const UNIT_CONVERTERS: [(&str, f64); 10] = [
    ("n", 1.0 / 1_000_000_000.0),
    ("u", 1.0 / 1_000_000.0),
    ("m", 1.0 / 1_000.0),
    ("", 1.0),
    ("k", 1_000.0),
    ("M", 1_000_000.0),
    ("G", 1_000_000_000.0),
    ("T", 1_000_000_000_000.0),
    ("P", 1_000_000_000_000_000.0),
    ("E", 1_000_000_000_000_000_000.0),
];

/// Implementation of `cpuUnitsToNumber`.
pub fn cpu_units_to_number(value: String) -> Result<Value, String> {
    let Some((digits, unit)) = split_cpu_units(&value) else {
        return Ok(undefined());
    };
    let Some((_, conversion)) = UNIT_CONVERTERS.iter().find(|(key, _)| *key == unit) else {
        return Ok(undefined());
    };
    Ok(number(parse_float_prefix(digits) * conversion))
}

fn scan_digits(bytes: &[u8], mut at: usize) -> usize {
    while matches!(bytes.get(at), Some(b) if b.is_ascii_digit()) {
        at += 1;
    }
    at
}

/// Splits a value of the pattern's shape into its `digits` and unit candidate: an optional sign,
/// at least one `[0-9.]`, an optional complete `e[+-]?[0-9]+` exponent, and the rest.
fn split_cpu_units(value: &str) -> Option<(&str, &str)> {
    let bytes = value.as_bytes();
    let mut at = usize::from(matches!(bytes.first(), Some(b'+' | b'-')));
    let base = at;
    while matches!(bytes.get(at), Some(b) if b.is_ascii_digit() || *b == b'.') {
        at += 1;
    }
    if at == base {
        return None;
    }
    if bytes.get(at) == Some(&b'e') {
        let mut exponent = at + 1;
        exponent += usize::from(matches!(bytes.get(exponent), Some(b'+' | b'-')));
        let end = scan_digits(bytes, exponent);
        if end == exponent {
            return None;
        }
        at = end;
    }
    Some((&value[..at], &value[at..]))
}

/// JS `parseFloat` on a slice the pattern accepted: the longest valid decimal literal prefix,
/// so `"1.2.3"` is `1.2` and `"+."` is `NaN`.
fn parse_float_prefix(digits: &str) -> f64 {
    let bytes = digits.as_bytes();
    let mut at = usize::from(matches!(bytes.first(), Some(b'+' | b'-')));
    let start = at;
    at = scan_digits(bytes, at);
    if at == start {
        if bytes.get(at) != Some(&b'.') {
            return f64::NAN;
        }
        at = scan_digits(bytes, at + 1);
        if at == start + 1 {
            return f64::NAN;
        }
    } else if bytes.get(at) == Some(&b'.') {
        at = scan_digits(bytes, at + 1);
    }
    if matches!(bytes.get(at), Some(b'e' | b'E')) {
        let mut exponent = at + 1;
        exponent += usize::from(matches!(bytes.get(exponent), Some(b'+' | b'-')));
        let end = scan_digits(bytes, exponent);
        if end > exponent {
            at = end;
        }
    }
    digits[..at].parse::<f64>().unwrap_or(f64::NAN)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn convert(value: &str) -> Value {
        cpu_units_to_number(value.to_string()).unwrap_or(Value::Null)
    }

    fn assert_bits(value: &str, expected: f64) {
        let actual = convert(value).as_f64().map(f64::to_bits);
        assert_eq!(actual, Some(expected.to_bits()), "{value:?}");
    }

    fn check_bits(spec: &str) {
        for pair in spec.split(',') {
            let (value, expected) = pair.split_once('=').unwrap_or_default();
            assert_bits(value, expected.parse::<f64>().unwrap_or(f64::NAN));
        }
    }

    fn check_undefined(spec: &str) {
        for value in spec.split('|') {
            assert_eq!(convert(value), json!({"$undefined": true}), "{value:?}");
        }
    }

    fn check_markers(spec: &str, marker: &str) {
        for value in spec.split('|') {
            assert_eq!(convert(value), json!({"$num": marker}), "{value:?}");
        }
    }

    #[test]
    fn converts_documented_cpu_units() {
        check_bits("1=1,0.5=0.5,500m=0.5,250000u=0.25,100000000n=0.1,2k=2000,2M=2000000");
        check_bits(
            "2G=2000000000,2T=2e12,2P=2e15,2E=2e18,1e3=1000,-500m=-0.5,+500m=0.5,1.5m=0.0015,1e3m=1",
        );
    }

    #[test]
    fn rejects_unmatched_values_and_unknown_units() {
        check_undefined("|abc|1x|1K|1i|1ki|1mm|1kM|1Ei|1E3|1e|1e+|1e-|e3|m|E|+|-");
        check_undefined(" 1|1 |1 m|NaN|Infinity|-Infinity|0x10|1_000|1é|１|١|1µ|1.2e3.4");
    }

    #[test]
    fn converts_each_unit_and_sign() {
        check_bits("1n=1e-9,1u=1e-6,1m=0.001,1k=1e3,1M=1e6,1G=1e9,1T=1e12,1P=1e15,1E=1e18");
        for (unit, factor) in [("", 1.0), ("m", 1e-3), ("E", 1e18)] {
            assert_bits(&format!("-500{unit}"), -500.0 * factor);
            assert_bits(&format!("+0.25{unit}"), 0.25 * factor);
        }
        check_bits("+1=1,-1=-1,0001=1,1e+3=1000,1e-3=0.001,1.5e2=150,.5e1=5,5.e1=50,1.e3=1000");
        check_bits("1e03=1000,1e-3m=1e-6,1.2e3m=1.2,2.5E=2.5e18,1e3m=1");
    }

    #[test]
    fn matches_js_parse_float_prefix_semantics() {
        check_bits(".5=0.5,5.=5,+.5=0.5,-.5=-0.5,1.2.3=1.2,1..2=1");
        check_bits("1.2.3m=0.0012,1.2.3e4=1.2,1.2.3e4m=0.0012");
        check_markers(".|..|...|+.|-.|.m|+.m|-.m|.e3|+.e3", "NaN");
    }

    #[test]
    fn preserves_negative_zero_and_float_edges() {
        check_markers("-0|-0.0|-.0|-0e10|-0m|-0n|-0E|-1e-999|-1e-999m", "-0");
        check_bits("0n=0,1e308=1e308,1.7976931348623157e308=1.7976931348623157e308");
        check_bits("1e-323=1e-323,5e-324=5e-324,1e00000000000000000000001=10");
        check_bits("1e0000000000000000000000000000001m=0.01,1e-9999999999999999999999=0");
        check_markers("1e309|1e999m|1e9999999999999999999999", "Infinity");
        check_markers("-1e309", "-Infinity");
    }
}
