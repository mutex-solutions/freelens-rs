//! Core Rust implementation.

#![forbid(unsafe_code)]

/// Implementation of `displayMode`.
/// Formats the exact IEEE-754 value in base 8, as V8's `Number.prototype.toString(8)` does.
pub fn display_mode(mode: f64) -> Result<String, String> {
    let bits = mode.to_bits();
    let exp_bits = ((bits >> 52) & 0x7ff) as i32;
    let frac = bits & ((1u64 << 52) - 1);
    let sign = if mode < 0.0 { "-" } else { "" };
    match (exp_bits, frac) {
        (0x7ff, 0) => return Ok(format!("0o{sign}Infinity")),
        (0x7ff, _) => return Ok("0oNaN".into()),
        (0, 0) => return Ok("0o0".into()),
        _ => {}
    }
    let mant = frac | (u64::from(exp_bits != 0) << 52);
    let e = (exp_bits - 1075).max(-1074);
    let high = (e + 63 - mant.leading_zeros() as i32).div_euclid(3).max(0);
    let low = (e + mant.trailing_zeros() as i32).div_euclid(3).min(-1);
    let (mut ints, mut fracs) = (String::new(), String::new());
    for j in (low..=high).rev() {
        let mut d = 0u8;
        for off in 0..3 {
            let i = 3 * j + off - e;
            if (0..64).contains(&i) && (mant >> i) & 1 == 1 {
                d |= 1 << off;
            }
        }
        let target = if j < 0 { &mut fracs } else { &mut ints };
        target.push(char::from(b'0' + d));
    }
    let fracs = fracs.trim_end_matches('0');
    let dot = if fracs.is_empty() { "" } else { "." };
    Ok(format!("0o{sign}{ints}{dot}{fracs}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn formats_like_js() {
        for (mode, want) in [
            (420.0, "0o644"),
            (493.0, "0o755"),
            (-8.0, "0o-10"),
            (-0.0, "0o0"),
            (0.5, "0o0.4"),
            (-2.5, "0o-2.4"),
            (0.1, "0o0.0631463146314631464"),
            (1e21, "0o154327115334273650000000"),
            (f64::NAN, "0oNaN"),
            (f64::INFINITY, "0oInfinity"),
            (f64::NEG_INFINITY, "0o-Infinity"),
        ] {
            assert_eq!(display_mode(mode), Ok(want.to_string()));
        }
        assert_eq!(
            display_mode(5e-324),
            Ok(format!("0o0.{}1", "0".repeat(357)))
        );
    }
}
