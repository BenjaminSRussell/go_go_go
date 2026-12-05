//! Per-host politeness: robots agent token, concurrency cap and Crawl-Delay spacing.
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

pub const DEFAULT_USER_AGENT: &str = "GoGoGoBot/1.0 (+https://github.com/BenjaminSRussell/go_go_go)";
pub const DEFAULT_PER_HOST_CONCURRENCY: usize = 2;

/// Product token used to select a robots.txt group ("GoGoGoBot/1.0 (...)" -> "GoGoGoBot").
pub fn robots_agent_token(user_agent: &str) -> String {
    let ua = user_agent.trim();
    let ua = if ua.is_empty() { DEFAULT_USER_AGENT } else { ua };
    match ua.find(['/', ' ']) {
        Some(i) if i > 0 => ua[..i].to_string(),
        _ => ua.to_string(),
    }
}

struct Slot {
    st: Mutex<SlotState>,
    cv: Condvar,
}

struct SlotState {
    active: usize,
    next: Instant,
}

pub struct HostGovernor {
    limit: usize,
    hosts: Mutex<HashMap<String, Arc<Slot>>>,
}

/// Held while a request to the host is in flight; releases the slot on drop.
pub struct Permit {
    slot: Arc<Slot>,
}

impl Drop for Permit {
    fn drop(&mut self) {
        self.slot.st.lock().unwrap().active -= 1;
        self.slot.cv.notify_one();
    }
}

impl HostGovernor {
    pub fn new(limit: usize) -> Self {
        Self { limit: if limit == 0 { DEFAULT_PER_HOST_CONCURRENCY } else { limit }, hosts: Mutex::new(HashMap::new()) }
    }

    fn slot(&self, host: &str) -> Arc<Slot> {
        self.hosts
            .lock()
            .unwrap()
            .entry(host.to_string())
            .or_insert_with(|| {
                Arc::new(Slot { st: Mutex::new(SlotState { active: 0, next: Instant::now() }), cv: Condvar::new() })
            })
            .clone()
    }

    /// Wait for a slot on `host` (and, if `delay` > 0, for the next spaced start time).
    /// Returns `None` if `cancel` is set while waiting.
    pub fn acquire(&self, cancel: &AtomicBool, host: &str, delay: Duration) -> Option<Permit> {
        let slot = self.slot(host);
        let mut st = slot.st.lock().unwrap();
        while st.active >= self.limit {
            if cancel.load(Ordering::SeqCst) {
                return None;
            }
            st = slot.cv.wait_timeout(st, Duration::from_millis(20)).unwrap().0;
        }
        st.active += 1;
        let permit = Permit { slot: slot.clone() };
        if delay > Duration::ZERO {
            let now = Instant::now();
            let start = st.next.max(now);
            st.next = start + delay;
            drop(st);
            let mut left = start.saturating_duration_since(Instant::now());
            while left > Duration::ZERO {
                if cancel.load(Ordering::SeqCst) {
                    return None; // permit dropped -> slot released
                }
                std::thread::sleep(left.min(Duration::from_millis(20)));
                left = start.saturating_duration_since(Instant::now());
            }
        }
        Some(permit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicI32;

    #[test]
    fn agent_token() {
        for (i, w) in [
            ("", "GoGoGoBot"),
            ("GoGoGoBot/1.0 (+https://x.y)", "GoGoGoBot"),
            ("MyBot", "MyBot"),
            ("Acme Crawler", "Acme"),
        ] {
            assert_eq!(robots_agent_token(i), w, "{i:?}");
        }
    }

    #[test]
    fn caps_concurrency_per_host() {
        let g = Arc::new(HostGovernor::new(2));
        let cancel = Arc::new(AtomicBool::new(false));
        let (cur, peak) = (Arc::new(AtomicI32::new(0)), Arc::new(AtomicI32::new(0)));
        let hs: Vec<_> = (0..8)
            .map(|_| {
                let (g, c, cur, peak) = (g.clone(), cancel.clone(), cur.clone(), peak.clone());
                std::thread::spawn(move || {
                    let p = g.acquire(&c, "a.example", Duration::ZERO).unwrap();
                    let n = cur.fetch_add(1, Ordering::SeqCst) + 1;
                    peak.fetch_max(n, Ordering::SeqCst);
                    std::thread::sleep(Duration::from_millis(20));
                    cur.fetch_sub(1, Ordering::SeqCst);
                    drop(p);
                })
            })
            .collect();
        hs.into_iter().for_each(|h| h.join().unwrap());
        assert_eq!(peak.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn spaces_starts_by_delay() {
        let g = Arc::new(HostGovernor::new(4));
        let cancel = Arc::new(AtomicBool::new(false));
        let delay = Duration::from_millis(50);
        let starts = Arc::new(Mutex::new(Vec::new()));
        let hs: Vec<_> = (0..4)
            .map(|_| {
                let (g, c, s) = (g.clone(), cancel.clone(), starts.clone());
                std::thread::spawn(move || {
                    let p = g.acquire(&c, "b.example", delay).unwrap();
                    s.lock().unwrap().push(Instant::now());
                    drop(p);
                })
            })
            .collect();
        hs.into_iter().for_each(|h| h.join().unwrap());
        let mut v = starts.lock().unwrap().clone();
        v.sort();
        // Start times are recorded after wake-up, so individual gaps can jitter on a loaded runner;
        // the scheduled spacing shows up in the overall span.
        let span = *v.last().unwrap() - v[0];
        assert!(span >= delay * 3 - Duration::from_millis(30), "span {span:?}");
    }

    #[test]
    fn acquire_honors_cancel() {
        let g = Arc::new(HostGovernor::new(1));
        let cancel = Arc::new(AtomicBool::new(false));
        let _held = g.acquire(&cancel, "c.example", Duration::ZERO).unwrap();
        let (g2, c2) = (g.clone(), cancel.clone());
        let h = std::thread::spawn(move || g2.acquire(&c2, "c.example", Duration::ZERO).is_none());
        std::thread::sleep(Duration::from_millis(40));
        cancel.store(true, Ordering::SeqCst);
        assert!(h.join().unwrap(), "expected cancellation while slot held");
    }
}
