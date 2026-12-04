//! Rust port of the politeness layer in `internal/crawler/politeness.go`.
//!
//! * [`robots_agent_token`] extracts the product token that robots.txt
//!   `User-agent` groups are matched against.
//! * [`HostGovernor`] caps simultaneous requests per host and spaces request
//!   start times by a per-host minimum delay (robots.txt `Crawl-Delay`).
//!
//! Go's `context.Context` cancellation maps to Rust future cancellation:
//! dropping the future returned by [`HostGovernor::acquire`] releases any
//! concurrency slot it holds.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::{sleep_until, Instant};

/// Identifies the crawler when no user agent is configured.
pub const DEFAULT_USER_AGENT: &str =
    "GoGoGoBot/1.0 (+https://github.com/BenjaminSRussell/go_go_go)";

/// Caps simultaneous requests to a single host by default.
pub const DEFAULT_PER_HOST_CONCURRENCY: usize = 2;

/// Returns the product token robots.txt groups are matched against,
/// e.g. `"GoGoGoBot/1.0 (+url)"` becomes `"GoGoGoBot"`.
///
/// An empty or whitespace-only input falls back to [`DEFAULT_USER_AGENT`].
pub fn robots_agent_token(user_agent: &str) -> String {
    let ua = user_agent.trim();
    let ua = if ua.is_empty() {
        DEFAULT_USER_AGENT
    } else {
        ua
    };
    match ua.find(['/', ' ']) {
        Some(i) if i > 0 => ua[..i].to_string(),
        _ => ua.to_string(),
    }
}

#[derive(Debug)]
struct HostSlot {
    sem: Arc<Semaphore>,
    /// Earliest start time for the next request to this host.
    next: Mutex<Instant>,
}

/// Limits per-host concurrency and spaces request starts per host.
#[derive(Debug)]
pub struct HostGovernor {
    limit: usize,
    hosts: Mutex<HashMap<String, Arc<HostSlot>>>,
}

/// A held concurrency slot for one host. The slot is released on drop.
#[derive(Debug)]
pub struct Permit {
    _permit: OwnedSemaphorePermit,
}

impl HostGovernor {
    /// Creates a governor allowing `limit` concurrent requests per host.
    /// A `limit` of zero selects [`DEFAULT_PER_HOST_CONCURRENCY`].
    pub fn new(limit: usize) -> Self {
        let limit = if limit == 0 {
            DEFAULT_PER_HOST_CONCURRENCY
        } else {
            limit
        };
        Self {
            limit,
            hosts: Mutex::new(HashMap::new()),
        }
    }

    fn slot(&self, host: &str) -> Arc<HostSlot> {
        let mut hosts = self.hosts.lock().expect("governor map poisoned");
        hosts
            .entry(host.to_string())
            .or_insert_with(|| {
                Arc::new(HostSlot {
                    sem: Arc::new(Semaphore::new(self.limit)),
                    next: Mutex::new(Instant::now()),
                })
            })
            .clone()
    }

    /// Waits until a request to `host` may start: a concurrency slot is free
    /// and at least `delay` has passed since the previous start to that host.
    ///
    /// The returned [`Permit`] must be kept alive for the whole request.
    /// Cancelling the future (for example with `tokio::time::timeout`) frees
    /// any slot it had taken.
    pub async fn acquire(&self, host: &str, delay: Duration) -> Permit {
        let slot = self.slot(host);
        let permit = slot
            .sem
            .clone()
            .acquire_owned()
            .await
            .expect("host semaphore is never closed");

        if !delay.is_zero() {
            let start = {
                let mut next = slot.next.lock().expect("slot clock poisoned");
                let now = Instant::now();
                let start = if *next < now { now } else { *next };
                *next = start + delay;
                start
            };
            sleep_until(start).await;
        }

        Permit { _permit: permit }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn robots_agent_token_extracts_product_token() {
        let cases = [
            ("", "GoGoGoBot"),
            ("GoGoGoBot/1.0 (+https://x.y)", "GoGoGoBot"),
            ("MyBot", "MyBot"),
            ("Acme Crawler", "Acme"),
            ("   ", "GoGoGoBot"),
            ("/leading-slash", "/leading-slash"),
        ];
        for (input, want) in cases {
            assert_eq!(robots_agent_token(input), want, "input {input:?}");
        }
    }

    #[test]
    fn zero_limit_uses_default_concurrency() {
        assert_eq!(HostGovernor::new(0).limit, DEFAULT_PER_HOST_CONCURRENCY);
    }
}
