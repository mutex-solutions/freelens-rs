//! Core Rust implementation.

#![forbid(unsafe_code)]

/// Implementation of `lowerAndPluralize`.
pub fn lower_and_pluralize(str: String) -> Result<serde_json::Value, String> {
    let mut out = str.to_lowercase();

    if out.ends_with('y') {
        out.pop();
        out.push_str("ies");
    } else if out.ends_with('s')
        || out.ends_with('x')
        || out.ends_with('z')
        || out.ends_with("ch")
        || out.ends_with("sh")
    {
        out.push_str("es");
    } else {
        out.push('s');
    }

    Ok(serde_json::Value::String(out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn call(input: &str) -> Option<String> {
        match lower_and_pluralize(input.to_string()) {
            Ok(Value::String(s)) => Some(s),
            _ => None,
        }
    }

    #[test]
    fn pluralizes_by_suffix() {
        for (input, expected) in [
            ("", "s"),
            ("Pod", "pods"),
            ("Policy", "policies"),
            ("Key", "keies"),
            ("Ingress", "ingresses"),
            ("Box", "boxes"),
            ("Quiz", "quizes"),
            ("Branch", "branches"),
            ("Mesh", "meshes"),
            ("CH", "ches"),
            ("SH", "shes"),
        ] {
            assert_eq!(call(input).as_deref(), Some(expected), "input: {input:?}");
        }
    }

    #[test]
    fn lowercases_before_pluralizing() {
        assert_eq!(call("APIService").as_deref(), Some("apiservices"));
        assert_eq!(call("MY").as_deref(), Some("mies"));
        assert_eq!(call("XYZ").as_deref(), Some("xyzes"));
    }

    #[test]
    fn handles_unicode_case_mapping() {
        assert_eq!(call("İ").as_deref(), Some("i\u{307}s"));
        assert_eq!(call("Σ").as_deref(), Some("σs"));
        assert_eq!(call("ΑΣ").as_deref(), Some("αςs"));
        assert_eq!(call("\u{212a}").as_deref(), Some("ks"));
        assert_eq!(call("Pod🚀").as_deref(), Some("pod🚀s"));
    }
}
