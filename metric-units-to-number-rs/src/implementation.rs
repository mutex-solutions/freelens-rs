//! Core Rust implementation.

#![forbid(unsafe_code)]

/// Implementation of `metricUnitsToNumber`.
pub fn metric_units_to_number(value: String) -> Result<f64, String> {
    let last = value.to_lowercase().chars().last();
    let index = last.and_then(|c| "kmgtq".find(c));
    let scale = index.map_or(1.0, |i| [1.0, 1e3, 1e6, 1e9, 1e12, 1e15][i + 1]);
    Ok(fixed_1_as_int(parse_float(&value) * scale))
}

fn is_js_space(c: char) -> bool {
    (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}'
}

/// JS `parseFloat` decimal prefix after JS leading whitespace; non-finite values
/// leave `metricUnitsToNumber` as NaN after `toFixed(1)` and `parseInt`.
fn parse_float(value: &str) -> f64 {
    let rest = value.trim_start_matches(is_js_space);
    let body = rest.strip_prefix(&['+', '-'][..]).map_or(rest, |body| body);
    if !matches!(body.as_bytes().first(), Some(b'0'..=b'9' | b'.')) {
        return f64::NAN;
    }
    (1..=rest.len())
        .rev()
        .find_map(|end| rest.get(..end)?.parse::<f64>().ok())
        .map_or(f64::NAN, f64::from)
}

/// JS `parseInt((x).toFixed(1))` for the values `metricUnitsToNumber` produces.
fn fixed_1_as_int(x: f64) -> f64 {
    let abs = x.abs();
    let magnitude = if !x.is_finite() {
        f64::NAN
    } else if abs >= 1e21 {
        let repr = format!("{abs:e}");
        repr.bytes()
            .next()
            .map_or(f64::NAN, |b| f64::from(b - b'0'))
    } else {
        (rounded_abs_times_10(abs) / 10) as f64
    };
    if x < 0.0 { -magnitude } else { magnitude }
}

/// Exact `floor(x * 10 + 0.5)` from the IEEE-754 bits of a finite non-negative `x`.
fn rounded_abs_times_10(x: f64) -> u128 {
    let bits = x.to_bits();
    let exponent = ((bits >> 52) & 0x7ff) as i32;
    let mantissa = (bits & ((1u64 << 52) - 1)) | (u64::from(exponent != 0) << 52);
    let exp2 = exponent.max(1) - 1075;
    let scaled = u128::from(mantissa) * 10;
    match exp2 {
        e if e >= 0 => scaled << e as u32,
        e if e >= -64 => (scaled + (1u128 << ((-e - 1) as u32))) >> ((-e) as u32),
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(value: &str) -> f64 {
        metric_units_to_number(value.to_string()).map_or(f64::NAN, f64::from)
    }

    #[test]
    fn suffixes_and_prefix_parsing() {
        for (input, expected) in [("124", 124.0), ("124k", 124_000.0), ("124m", 124_000_000.0)] {
            assert_eq!(call(input), expected, "input {input:?}");
        }
    }

    #[test]
    fn rounds_and_handles_special_values() {
        assert_eq!(call("1.25"), 1.0);
        assert_eq!(call("99.95"), 100.0);
        assert!(call("-0.05").is_sign_negative());
        assert!(call("1e400").is_nan());
        assert_eq!(call("1e21"), 1.0);
    }
}
