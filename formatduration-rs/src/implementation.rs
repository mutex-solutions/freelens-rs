//! Core Rust implementation.

#![forbid(unsafe_code)]

use crate::js::number_to_string;
use serde_json::Value;

// 400 Gregorian years have exactly 146097 days and 4800 months. moment used
// these ratios to normalize a duration into years/months/days; we reproduce
// them so the output matches the previous moment-based implementation.
const DAYS_TO_MONTHS: f64 = 4800.0 / 146097.0;
const MONTHS_TO_DAYS: f64 = 146097.0 / 4800.0;
const DAYS_PER_YEAR: f64 = 146097.0 / 400.0;

#[derive(Debug, Clone, Copy)]
struct DurationParts {
    as_seconds: f64,
    as_minutes: f64,
    as_hours: f64,
    as_days: f64,
    as_years: f64,
    seconds: f64,
    minutes: f64,
    hours: f64,
    days: f64,
}

/// Breaks a millisecond duration into the total and remainder components that
/// moment's `Duration` exposed, using moment's normalization rules.
fn get_duration_parts(time_value: f64) -> DurationParts {
    let total_seconds = (time_value / 1000.0).floor();
    let total_minutes = (total_seconds / 60.0).floor();
    let total_hours = (total_minutes / 60.0).floor();
    let total_days = (total_hours / 24.0).floor();

    let months_from_days = (total_days * DAYS_TO_MONTHS).floor();

    DurationParts {
        as_seconds: time_value / 1000.0,
        as_minutes: time_value / 60000.0,
        as_hours: time_value / 3_600_000.0,
        as_days: time_value / 86_400_000.0,
        as_years: time_value / 86_400_000.0 / DAYS_PER_YEAR,
        seconds: total_seconds % 60.0,
        minutes: total_minutes % 60.0,
        hours: total_hours % 24.0,
        days: total_days - (months_from_days * MONTHS_TO_DAYS).ceil(),
    }
}

fn get_meaningful_values(values: &[f64], suffixes: &[&str], separator: &str) -> String {
    let mut parts = Vec::new();
    for (value, suffix) in values.iter().zip(suffixes.iter()) {
        if *value > 0.0 {
            parts.push(format!("{}{}", number_to_string(*value), suffix));
        }
    }
    parts.join(separator)
}

/// Implementation of `formatDuration`.
pub fn format_duration(
    time_value: f64,
    compact: Option<bool>,
) -> Result<serde_json::Value, String> {
    let compact = compact.unwrap_or(true);
    let duration = get_duration_parts(time_value);
    let seconds = duration.as_seconds.floor();
    let separator = if compact { "" } else { " " };

    if seconds < 0.0 {
        return Ok(Value::String("0s".to_string()));
    } else if seconds < 60.0 * 2.0 {
        return Ok(Value::String(format!("{}s", number_to_string(seconds))));
    }

    let minutes = duration.as_minutes.floor();

    if minutes < 10.0 {
        return Ok(Value::String(get_meaningful_values(
            &[minutes, duration.seconds],
            &["m", "s"],
            separator,
        )));
    } else if minutes < 60.0 * 3.0 {
        if !compact {
            return Ok(Value::String(get_meaningful_values(
                &[minutes, duration.seconds],
                &["m", "s"],
                " ",
            )));
        }

        return Ok(Value::String(format!("{}m", number_to_string(minutes))));
    }

    let hours = duration.as_hours.floor();

    if hours < 8.0 {
        return Ok(Value::String(get_meaningful_values(
            &[hours, duration.minutes],
            &["h", "m"],
            separator,
        )));
    } else if hours < 48.0 {
        if compact {
            return Ok(Value::String(format!("{}h", number_to_string(hours))));
        } else {
            return Ok(Value::String(get_meaningful_values(
                &[hours, duration.minutes],
                &["h", "m"],
                " ",
            )));
        }
    }

    let days = duration.as_days.floor();

    if days < 8.0 {
        let hours = duration.hours;

        if compact {
            return Ok(Value::String(get_meaningful_values(
                &[days, hours],
                &["d", "h"],
                separator,
            )));
        } else {
            return Ok(Value::String(get_meaningful_values(
                &[days, hours, duration.minutes],
                &["d", "h", "m"],
                " ",
            )));
        }
    }
    let years = duration.as_years.floor();

    if years < 2.0 {
        if compact {
            return Ok(Value::String(format!("{}d", number_to_string(days))));
        } else {
            return Ok(Value::String(get_meaningful_values(
                &[days, duration.hours, duration.minutes],
                &["d", "h", "m"],
                " ",
            )));
        }
    } else if years < 8.0 {
        let days = duration.days;

        if compact {
            return Ok(Value::String(get_meaningful_values(
                &[years, days],
                &["y", "d"],
                separator,
            )));
        }
    }

    if compact {
        return Ok(Value::String(format!("{}y", number_to_string(years))));
    }

    Ok(Value::String(get_meaningful_values(
        &[years, duration.days, duration.hours, duration.minutes],
        &["y", "d", "h", "m"],
        " ",
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(value: Result<Value, String>) -> String {
        match value {
            Ok(Value::String(s)) => s,
            Ok(other) => format!("unexpected value: {other:?}"),
            Err(e) => format!("unexpected error: {e}"),
        }
    }

    #[test]
    fn formats_seconds() {
        assert_eq!(text(format_duration(0.0, None)), "0s");
        assert_eq!(text(format_duration(8000.0, None)), "8s");
        assert_eq!(text(format_duration(-1000.0, None)), "0s");
        assert_eq!(text(format_duration(119_999.0, None)), "119s");
    }

    #[test]
    fn formats_minutes_and_hours() {
        assert_eq!(text(format_duration(8.0 * 60.0 * 1000.0, None)), "8m");
        assert_eq!(
            text(format_duration(9.0 * 60.0 * 1000.0 + 5000.0, None)),
            "9m5s"
        );
        assert_eq!(
            text(format_duration(9.0 * 60.0 * 1000.0 + 5000.0, Some(false))),
            "9m 5s"
        );
        assert_eq!(text(format_duration(75.0 * 60.0 * 1000.0, None)), "75m");
        assert_eq!(
            text(format_duration(
                6.0 * 60.0 * 60.0 * 1000.0 + 15.0 * 60.0 * 1000.0,
                None
            )),
            "6h15m"
        );
        assert_eq!(
            text(format_duration(
                6.0 * 60.0 * 60.0 * 1000.0 + 15.0 * 60.0 * 1000.0,
                Some(false)
            )),
            "6h 15m"
        );
    }

    #[test]
    fn formats_days_and_years() {
        let day = 24.0 * 60.0 * 60.0 * 1000.0;
        assert_eq!(
            text(format_duration(28.0 * 60.0 * 60.0 * 1000.0, None)),
            "28h"
        );
        assert_eq!(
            text(format_duration(
                28.0 * 60.0 * 60.0 * 1000.0 + 15.0 * 60.0 * 1000.0,
                None
            )),
            "28h"
        );
        assert_eq!(
            text(format_duration(
                28.0 * 60.0 * 60.0 * 1000.0 + 15.0 * 60.0 * 1000.0,
                Some(false)
            )),
            "28h 15m"
        );
        assert_eq!(text(format_duration(6.0 * day + 120_000.0, None)), "6d");
        assert_eq!(
            text(format_duration(6.0 * day + 120_000.0, Some(false))),
            "6d 2m"
        );
        assert_eq!(
            text(format_duration(400.0 * day + 15_300_000.0, None)),
            "400d"
        );
        assert_eq!(
            text(format_duration(400.0 * day + 15_300_000.0, Some(false))),
            "400d 4h 15m"
        );
        assert_eq!(text(format_duration(9.0 * 365.0 * day, None)), "8y");
    }

    #[test]
    fn handles_non_finite_values_like_js() {
        assert_eq!(text(format_duration(f64::NAN, None)), "NaNy");
        assert_eq!(text(format_duration(f64::NAN, Some(false))), "");
        assert_eq!(text(format_duration(f64::INFINITY, None)), "Infinityy");
        assert_eq!(
            text(format_duration(f64::INFINITY, Some(false))),
            "Infinityy"
        );
    }
}
