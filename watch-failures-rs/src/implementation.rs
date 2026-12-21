//! Core Rust implementation.

#![forbid(unsafe_code)]

use std::collections::HashMap;

struct WatchFailure {
    failure: String,
    repeats: f64,
}

/// Implementation of `WatchFailures`.
/// holds the per-namespace failure state.
pub struct WatchFailures {
    failures: HashMap<String, WatchFailure>,
}

impl WatchFailures {
    /// Implementation of `WatchFailures`.
    pub fn new() -> Result<Self, String> {
        Ok(Self {
            failures: HashMap::new(),
        })
    }

    /// Implementation of `WatchFailures.failed`.
    pub fn failed(&mut self, namespace: String, failure: String) -> Result<bool, String> {
        let (repeat, repeats) = match self.failures.get(&namespace) {
            Some(last) if last.failure == failure => (true, last.repeats + 1.0),
            Some(last) => (false, last.repeats),
            None => (false, 0.0),
        };

        self.failures
            .insert(namespace, WatchFailure { failure, repeats });

        Ok(!repeat)
    }

    /// Implementation of `WatchFailures.recovered`.
    pub fn recovered(&mut self, namespace: String) -> Result<Option<f64>, String> {
        Ok(self.failures.remove(&namespace).map(|last| last.repeats))
    }

    /// Implementation of `WatchFailures.stopped`.
    pub fn stopped(&mut self, namespace: String) -> Result<(), String> {
        self.failures.remove(&namespace);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fresh() -> WatchFailures {
        let created = WatchFailures::new();
        assert!(created.is_ok());
        created.unwrap_or(WatchFailures {
            failures: HashMap::new(),
        })
    }

    #[test]
    fn first_failure_is_logged_and_recovered_with_zero_repeats() {
        let mut failures = fresh();
        assert_eq!(failures.recovered("ns".to_string()), Ok(None));
        assert_eq!(
            failures.failed("ns".to_string(), "err".to_string()),
            Ok(true)
        );
        assert_eq!(failures.recovered("ns".to_string()), Ok(Some(0.0)));
        assert_eq!(failures.recovered("ns".to_string()), Ok(None));
    }

    #[test]
    fn repeated_failure_counts_debug_only_repeats() {
        let mut failures = fresh();
        assert_eq!(
            failures.failed("ns".to_string(), "err".to_string()),
            Ok(true)
        );
        assert_eq!(
            failures.failed("ns".to_string(), "err".to_string()),
            Ok(false)
        );
        assert_eq!(
            failures.failed("ns".to_string(), "err".to_string()),
            Ok(false)
        );
        assert_eq!(failures.recovered("ns".to_string()), Ok(Some(2.0)));
    }

    #[test]
    fn changed_failure_keeps_existing_repeat_count() {
        let mut failures = fresh();
        assert_eq!(failures.failed("ns".to_string(), "a".to_string()), Ok(true));
        assert_eq!(
            failures.failed("ns".to_string(), "a".to_string()),
            Ok(false)
        );
        assert_eq!(failures.failed("ns".to_string(), "b".to_string()), Ok(true));
        assert_eq!(
            failures.failed("ns".to_string(), "b".to_string()),
            Ok(false)
        );
        assert_eq!(failures.recovered("ns".to_string()), Ok(Some(2.0)));
    }

    #[test]
    fn stopped_forgets_namespace_and_namespaces_are_isolated() {
        let mut failures = fresh();
        assert_eq!(failures.failed("a".to_string(), "x".to_string()), Ok(true));
        assert_eq!(failures.failed("b".to_string(), "x".to_string()), Ok(true));
        assert_eq!(failures.failed("a".to_string(), "x".to_string()), Ok(false));
        assert_eq!(failures.stopped("a".to_string()), Ok(()));
        assert_eq!(failures.stopped("missing".to_string()), Ok(()));
        assert_eq!(failures.recovered("a".to_string()), Ok(None));
        assert_eq!(failures.failed("a".to_string(), "x".to_string()), Ok(true));
        assert_eq!(failures.recovered("b".to_string()), Ok(Some(0.0)));
    }

    #[test]
    fn keys_and_failures_compare_exactly() {
        let mut failures = fresh();
        assert_eq!(failures.failed(String::new(), String::new()), Ok(true));
        assert_eq!(failures.failed(" ".to_string(), String::new()), Ok(true));
        assert_eq!(failures.failed(String::new(), String::new()), Ok(false));
        assert_eq!(failures.failed("ns".to_string(), "é".to_string()), Ok(true));
        assert_eq!(
            failures.failed("ns".to_string(), "e\u{301}".to_string()),
            Ok(true)
        );
        assert_eq!(failures.recovered("ns".to_string()), Ok(Some(0.0)));
        assert_eq!(failures.recovered(" ".to_string()), Ok(Some(0.0)));
        assert_eq!(failures.recovered(String::new()), Ok(Some(1.0)));
    }
}
