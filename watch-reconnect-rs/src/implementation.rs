//! Core Rust implementation.

#![forbid(unsafe_code)]

/// JS `Math.min(a, b)` for non-negative powers of two: propagates NaN, unlike `f64::min`.
fn js_min(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else {
        a.min(b)
    }
}

/// Implementation of `watchBackoff`.
pub fn watch_backoff(failures: f64) -> Result<f64, String> {
    if failures <= 1.0 {
        Ok(0.0)
    } else {
        Ok(js_min(60_000.0, 5_000.0 * 2.0_f64.powf(failures - 2.0)))
    }
}

/// Implementation of `probeDelay`.
pub fn probe_delay(attempt: f64) -> Result<f64, String> {
    Ok(js_min(10_000.0, 2_000.0 * 2.0_f64.powf(attempt)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn backoff(failures: f64) -> f64 {
        watch_backoff(failures).unwrap_or(f64::NAN)
    }

    fn delay(attempt: f64) -> f64 {
        probe_delay(attempt).unwrap_or(f64::NAN)
    }

    #[test]
    fn backoff_starts_at_the_second_failure_and_caps_at_a_minute() {
        for (failures, expected) in [
            (1.0, 0.0),
            (2.0, 5_000.0),
            (3.0, 10_000.0),
            (4.0, 20_000.0),
            (5.0, 40_000.0),
            (6.0, 60_000.0),
            (10.0, 60_000.0),
            (1_000.0, 60_000.0),
        ] {
            assert_eq!(backoff(failures), expected, "failures {failures}");
        }
    }

    #[test]
    fn delay_doubles_from_two_seconds_and_caps_at_ten() {
        for (attempt, expected) in [
            (0.0, 2_000.0),
            (1.0, 4_000.0),
            (2.0, 8_000.0),
            (3.0, 10_000.0),
            (10.0, 10_000.0),
        ] {
            assert_eq!(delay(attempt), expected, "attempt {attempt}");
        }
    }

    #[test]
    fn non_positive_and_fractional_backoffs() {
        assert_eq!(backoff(0.0), 0.0);
        assert_eq!(backoff(-100.0), 0.0);
        assert_eq!(backoff(f64::NEG_INFINITY), 0.0);
        assert_eq!(backoff(1.5), 5_000.0 * 2.0_f64.powf(-0.5));
        assert_eq!(backoff(2.5), 5_000.0 * 2.0_f64.powf(0.5));
        assert!(backoff(0.5).to_bits() == 0, "positive zero");
    }

    #[test]
    fn non_finite_inputs_propagate_nan_and_saturate() {
        assert!(backoff(f64::NAN).is_nan());
        assert_eq!(backoff(f64::INFINITY), 60_000.0);
        assert!(delay(f64::NAN).is_nan());
        assert_eq!(delay(f64::INFINITY), 10_000.0);
        assert_eq!(delay(f64::NEG_INFINITY), 0.0);
        assert_eq!(delay(1_000.0), 10_000.0);
        assert_eq!(delay(0.0), 2_000.0);
        assert_eq!(delay(-1.0), 1_000.0);
        assert_eq!(delay(-1075.0), 0.0);
    }

    #[test]
    fn fractional_delays_are_not_rounded() {
        assert_eq!(delay(0.5), 2_000.0 * 2.0_f64.powf(0.5));
        assert_eq!(delay(-2.5), 2_000.0 * 2.0_f64.powf(-2.5));
        assert_eq!(delay(-10.0), 2_000.0 / 1024.0);
    }
}
