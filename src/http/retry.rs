//! Per-host retry/backoff state.
//!
//! NOTE (intentional difference from the Go original): Go's `RecordFailure` called `GetBackoff`
//! while holding the same non-reentrant mutex, deadlocking the worker on the first retryable
//! failure. Here the backoff is computed without re-locking.
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct RetryConfig {
    pub max_retries: i64,
    pub initial_backoff: Duration,
    pub max_backoff: Duration,
    pub backoff_factor: f64,
}

impl Default for RetryConfig {
    fn default() -> Self {
        Self {
            max_retries: 3,
            initial_backoff: Duration::from_secs(1),
            max_backoff: Duration::from_secs(30),
            backoff_factor: 2.0,
        }
    }
}

#[derive(Debug, Default, Clone)]
struct HostState {
    consecutive_fails: u32,
    last_fail: Option<Instant>,
    backoff_until: Option<Instant>,
}

#[derive(Debug)]
pub struct RetryHandler {
    pub config: RetryConfig,
    hosts: Mutex<HashMap<String, HostState>>,
}

impl RetryHandler {
    pub fn new(config: RetryConfig) -> Self {
        Self { config, hosts: Mutex::new(HashMap::new()) }
    }

    /// Network errors and 429/500/502/503/504 are retryable.
    pub fn should_retry(&self, status: u16, err: bool) -> bool {
        err || matches!(status, 429 | 500 | 502 | 503 | 504)
    }

    fn compute_backoff(&self, st: &HostState, attempt: u32) -> Duration {
        if let Some(until) = st.backoff_until {
            let now = Instant::now();
            if now < until {
                return until - now;
            }
        }
        let mut backoff = self.config.initial_backoff.as_secs_f64();
        let max = self.config.max_backoff.as_secs_f64();
        for _ in 0..attempt {
            backoff *= self.config.backoff_factor;
            if backoff > max {
                backoff = max;
                break;
            }
        }
        let jitter = backoff * 0.2 * (2.0 * rand::random::<f64>() - 1.0);
        Duration::from_secs_f64((backoff + jitter).max(0.0))
    }

    pub fn get_backoff(&self, host: &str, attempt: u32) -> Duration {
        let mut g = self.hosts.lock().unwrap();
        let st = g.entry(host.to_string()).or_default();
        self.compute_backoff(&st.clone(), attempt)
    }

    pub fn record_failure(&self, host: &str, status: u16) {
        let mut g = self.hosts.lock().unwrap();
        let st = g.entry(host.to_string()).or_default();
        st.consecutive_fails += 1;
        st.last_fail = Some(Instant::now());
        let backoff = self.compute_backoff(&st.clone(), st.consecutive_fails);
        let factor = if status == 429 { 2 } else { 1 };
        st.backoff_until = Some(Instant::now() + backoff * factor);
    }

    pub fn record_success(&self, host: &str) {
        let mut g = self.hosts.lock().unwrap();
        let st = g.entry(host.to_string()).or_default();
        st.consecutive_fails = 0;
        st.backoff_until = None;
    }

    pub fn is_in_backoff(&self, host: &str) -> (bool, Duration) {
        let g = self.hosts.lock().unwrap();
        if let Some(until) = g.get(host).and_then(|s| s.backoff_until) {
            let now = Instant::now();
            if now < until {
                return (true, until - now);
            }
        }
        (false, Duration::ZERO)
    }

    pub fn consecutive_fails(&self, host: &str) -> u32 {
        self.hosts.lock().unwrap().get(host).map(|s| s.consecutive_fails).unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config() {
        let c = RetryConfig::default();
        assert_eq!(c.max_retries, 3);
        assert_eq!(c.initial_backoff, Duration::from_secs(1));
        assert_eq!(c.max_backoff, Duration::from_secs(30));
        assert_eq!(c.backoff_factor, 2.0);
    }

    #[test]
    fn should_retry_table() {
        let rh = RetryHandler::new(RetryConfig::default());
        for (s, e, want) in [
            (200, false, false),
            (404, false, false),
            (429, false, true),
            (500, false, true),
            (502, false, true),
            (503, false, true),
            (504, false, true),
            (0, true, true),
        ] {
            assert_eq!(rh.should_retry(s, e), want, "status {s} err {e}");
        }
    }

    #[test]
    fn backoff_positive_and_capped() {
        let rh = RetryHandler::new(RetryConfig::default());
        assert!(rh.get_backoff("example.com", 0) > Duration::ZERO);
        assert!(rh.get_backoff("example.com", 20) <= Duration::from_secs_f64(30.0 * 1.2));
    }

    #[test]
    fn record_failure_does_not_deadlock_and_success_resets() {
        let rh = RetryHandler::new(RetryConfig::default());
        rh.record_failure("h", 500);
        rh.record_failure("h", 429);
        assert_eq!(rh.consecutive_fails("h"), 2);
        assert!(rh.is_in_backoff("h").0);
        rh.record_success("h");
        assert_eq!(rh.consecutive_fails("h"), 0);
        assert!(!rh.is_in_backoff("h").0);
    }
}
