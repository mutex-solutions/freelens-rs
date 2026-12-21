//! Core Rust implementation.

#![forbid(unsafe_code)]

use serde_json::Value;

#[rustfmt::skip] fn js_space(c: char) -> bool { c.is_whitespace() && c != '\u{85}' || c == '\u{feff}' }

#[rustfmt::skip] fn radix_value(digits: &str, base: u32) -> Option<f64> {
    let per = base.ilog2();
    let digs = digits.chars().map(|c| c.to_digit(base)).collect::<Option<Vec<u32>>>()?;
    let bits: Vec<bool> = digs.iter().flat_map(|&d| (0..per).rev().map(move |i| (d >> i) & 1 == 1)).skip_while(|&b| !b).collect();
    let n = bits.len();
    let top = bits.iter().take(53).fold(0u64, |a, &b| a << 1 | u64::from(b));
    let rnd = bits.get(53).copied().unwrap_or(false);
    let sticky = bits.iter().skip(54).any(|&b| b);
    let mut e = n as i32 - 1;
    let mut top = top + u64::from(rnd && (sticky || top & 1 == 1));
    e += i32::from(top == 1 << 53);
    top = if top == 1 << 53 { 1 << 52 } else { top };
    let sig = top << (53 - n.min(53));
    let f = ((e + 1023) as u64) << 52 | sig & ((1 << 52) - 1);
    let f = if e > 1023 { f64::INFINITY } else { f64::from_bits(f) };
    Some(if n == 0 { 0.0 } else { f })
}

#[rustfmt::skip] fn to_number(part: &str) -> Option<f64> {
    let raw = part.trim_matches(js_space);
    let sign = raw.as_bytes().first().is_some_and(|b| matches!(b, b'+' | b'-'));
    let (neg, s) = (raw.starts_with('-'), if sign { &raw[1..] } else { raw });
    let base = match s.get(..2) { Some("0x" | "0X") => Some(16), Some("0b" | "0B") => Some(2), Some("0o" | "0O") => Some(8), _ => None };
    let dec = !matches!(s.as_bytes().first(), Some(b'+' | b'-')) && (s.is_empty() || s.bytes().all(|b| b.is_ascii_digit() || b".eE+-".contains(&b)));
    let value = match (s, base, dec) {
        ("Infinity", _, _) => Some(f64::INFINITY),
        (_, Some(base), _) if !sign && s.len() > 2 => radix_value(&s[2..], base),
        (_, None, true) if s.is_empty() && !sign => Some(0.0),
        (_, None, true) => s.parse::<f64>().ok(),
        _ => None,
    };
    value.map(|v| if neg { -v } else { v })
}

#[rustfmt::skip] fn split_parts(name: &str) -> Vec<&str> {
    let (mut out, mut rest) = (Vec::new(), name);
    let sep = |c: char| "-_./\\".contains(c);
    while let Some(i) = rest.find(sep) {
        out.push(&rest[..i]);
        rest = rest[i..].trim_start_matches(sep);
    }
    out.push(rest);
    out
}

/// Implementation of `getConvertedParts`.
#[rustfmt::skip] pub fn get_converted_parts(name: String) -> Result<Vec<Value>, String> {
    let part = |p: &str| match to_number(p) { Some(n) if !n.is_nan() => crate::js::number(n), _ => Value::String(p.to_string()) };
    Ok(split_parts(&name).into_iter().map(part).collect())
}

#[cfg(test)] #[rustfmt::skip] mod tests {
    use super::*;
    use serde_json::json;
    fn p(s: &str) -> Vec<Value> { get_converted_parts(s.to_string()).unwrap_or_default() }
    #[test] fn matches_js_semantics() {
        assert_eq!(p("3_hello.1/foobar\\new"), vec![json!(3), json!("hello"), json!(1), json!("foobar"), json!("new")]);
        assert_eq!(p("-_-./\\-"), vec![json!(0), json!(0)]);
        assert_eq!(p("1e+5"), vec![json!(100000)]);
        assert_eq!(p("1e+309"), vec![json!({"$num": "Infinity"})]);
        assert_eq!(p("\u{a0}42\u{3000}"), vec![json!(42)]);
        assert_eq!(p("\u{85}42"), vec![json!("\u{85}42")]);
        assert_eq!(p("0x20000000000003"), vec![json!(9007199254740996.0)]);
        assert_eq!(p("+0x10"), vec![json!("+0x10")]);
        assert_eq!(p(&format!("0x1{}", "0".repeat(256))), vec![json!({"$num": "Infinity"})]);
    }
}
