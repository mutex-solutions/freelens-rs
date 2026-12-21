//! Core Rust implementation.

#![forbid(unsafe_code)]

use std::cmp::Ordering;
use std::sync::LazyLock;

use icu_collator::preferences::CollationNumericOrdering;
use icu_collator::{Collator, CollatorBorrowed, CollatorPreferences};
use icu_locale_core::Locale;
use regex::{Captures, Regex};
use serde_json::Value;

use crate::js;

const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;

// `new Intl.Collator("en", { numeric: true })` from the source.
static COLLATOR: LazyLock<Result<CollatorBorrowed<'static>, String>> = LazyLock::new(|| {
    let locale: Locale = "en"
        .parse()
        .map_err(|_| "Error: invalid locale".to_string())?;
    let mut prefs = CollatorPreferences::from(&locale);
    prefs.numeric_ordering = Some(CollationNumericOrdering::True);
    Collator::try_new(prefs, Default::default()).map_err(|e| format!("Error: {e}"))
});

// verkit's loose `coerce` pattern: up to 16 ASCII digits per component, optional minor/patch.
static COERCE: LazyLock<Result<Regex, String>> = LazyLock::new(|| {
    Regex::new(r"(?:^|[^0-9])([0-9]{1,16})(?:\.([0-9]{1,16}))?(?:\.([0-9]{1,16}))?(?:$|[^0-9])")
        .map_err(|e| e.to_string())
});

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Semver {
    major: u64,
    minor: u64,
    patch: u64,
}

fn component(caps: &Captures<'_>, index: usize) -> Option<u64> {
    let Some(matched) = caps.get(index) else {
        return Some(0);
    };
    let value = matched.as_str().parse::<u64>().ok()?;
    (value <= MAX_SAFE_INTEGER).then_some(value)
}

fn coerce_text(text: &str) -> Option<Semver> {
    let pattern = COERCE.as_ref().ok()?;
    let caps = pattern.captures(text)?;
    Some(Semver {
        major: component(&caps, 1)?,
        minor: component(&caps, 2)?,
        patch: component(&caps, 3)?,
    })
}

fn coerce(value: Option<&Value>) -> Option<Semver> {
    let value = value?;
    if js::is_undefined(value) {
        return None;
    }
    match value {
        Value::String(text) => coerce_text(text),
        Value::Number(number) => coerce_text(&js::number_to_string(number.as_f64()?)),
        Value::Object(map) if map.len() == 1 && map.contains_key("$num") => {
            coerce_text(&js::number_to_string(js::as_number(value)?))
        }
        _ => None,
    }
}

fn compare_utf16(left: &str, right: &str) -> Ordering {
    left.encode_utf16().cmp(right.encode_utf16())
}

fn version_of(item: &Value) -> Option<&Value> {
    match item {
        Value::Object(map) => map.get("version"),
        _ => None,
    }
}

fn is_undefined(value: Option<&Value>) -> bool {
    match value {
        None => true,
        Some(value) => js::is_undefined(value),
    }
}

fn same_js_value(left: Option<&Value>, right: Option<&Value>) -> bool {
    if is_undefined(left) || is_undefined(right) {
        return is_undefined(left) && is_undefined(right);
    }
    match (left, right) {
        (Some(Value::Null), Some(Value::Null)) => true,
        (Some(left), Some(right)) => left == right,
        _ => false,
    }
}

fn js_less_than(left: Option<&Value>, right: Option<&Value>) -> bool {
    match (left, right) {
        (Some(Value::Number(a)), Some(Value::Number(b))) => {
            a.as_f64().zip(b.as_f64()).is_some_and(|(a, b)| a < b)
        }
        (Some(Value::Bool(a)), Some(Value::Bool(b))) => !a && *b,
        (Some(Value::Null), Some(Value::Number(b))) => b.as_f64().is_some_and(|b| 0.0 < b),
        (Some(Value::Number(a)), Some(Value::Null)) => a.as_f64().is_some_and(|a| a < 0.0),
        _ => false,
    }
}

fn sort_compare(
    left: Option<&Value>,
    right: Option<&Value>,
    collator: &CollatorBorrowed<'_>,
) -> Ordering {
    if let (Some(Value::String(a)), Some(Value::String(b))) = (left, right) {
        let ordering = collator.compare(a, b);
        if ordering != Ordering::Equal {
            return ordering;
        }
        return compare_utf16(a, b);
    }
    if same_js_value(left, right) {
        Ordering::Equal
    } else if js_less_than(left, right) {
        Ordering::Less
    } else {
        Ordering::Greater
    }
}

/// Implementation of `sortBySemverVersion`.
pub fn sort_by_semver_version(
    versioned: Vec<serde_json::Value>,
) -> Result<Vec<serde_json::Value>, String> {
    let collator = match COLLATOR.as_ref() {
        Ok(collator) => collator,
        Err(error) => return Err(error.clone()),
    };
    let mut entries: Vec<(Value, Option<Semver>)> = Vec::with_capacity(versioned.len());
    for item in versioned {
        if item.is_null() || js::is_undefined(&item) {
            return Err("TypeError: cannot read version".to_string());
        }
        let coerced = coerce(version_of(&item));
        entries.push((item, coerced));
    }
    entries.sort_by(|(left, left_version), (right, right_version)| {
        match (left_version, right_version) {
            (Some(a), Some(b)) => b.cmp(a),
            (None, Some(_)) => Ordering::Greater,
            (Some(_), None) => Ordering::Less,
            (None, None) => sort_compare(version_of(left), version_of(right), collator),
        }
    });
    Ok(entries.into_iter().map(|(item, _)| item).collect())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::sort_by_semver_version;

    fn versions(items: &[&str]) -> Vec<serde_json::Value> {
        items
            .iter()
            .map(|version| json!({ "version": version }))
            .collect()
    }

    #[test]
    fn semver_descending_is_stable() -> Result<(), String> {
        let input = versions(&["3.4.2", "4.5.6", "3.4.12", "3.4.2"]);
        let out = sort_by_semver_version(input)?;
        assert_eq!(out, versions(&["4.5.6", "3.4.12", "3.4.2", "3.4.2"]));
        Ok(())
    }

    #[test]
    fn invalid_versions_use_natural_order() -> Result<(), String> {
        let input = vec![
            json!({ "version": "zeta" }),
            json!({ "version": "Beta" }),
            json!({ "version": "alpha" }),
        ];
        let out = sort_by_semver_version(input)?;
        assert_eq!(out, versions(&["alpha", "Beta", "zeta"]));
        Ok(())
    }

    #[test]
    fn loose_coerce_reads_first_number_and_ignores_leading_zeros() -> Result<(), String> {
        let input = versions(&["pkg-07", "pkg-10", "pkg-7"]);
        let out = sort_by_semver_version(input)?;
        assert_eq!(out, versions(&["pkg-10", "pkg-07", "pkg-7"]));
        Ok(())
    }

    #[test]
    fn collator_ties_fall_back_to_code_units() -> Result<(), String> {
        let input = versions(&["qé", "qe\u{301}"]);
        let out = sort_by_semver_version(input)?;
        assert_eq!(out, versions(&["qe\u{301}", "qé"]));
        Ok(())
    }

    #[test]
    fn missing_versions_compare_equal_and_null_items_throw() -> Result<(), String> {
        let out = sort_by_semver_version(vec![json!("x"), json!(2)])?;
        assert_eq!(out, vec![json!("x"), json!(2)]);
        assert!(matches!(
            sort_by_semver_version(vec![serde_json::Value::Null]),
            Err(error) if error.starts_with("TypeError:")
        ));
        Ok(())
    }
}
