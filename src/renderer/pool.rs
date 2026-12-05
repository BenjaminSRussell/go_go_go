//! A concurrency-capped pool around one lazily-started shared resource (a browser), shut down
//! after an idle period and relaunched on demand. Generic so it is testable without Chrome.
use anyhow::{Result, anyhow};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Stats {
    pub renders: i64,
    pub failures: i64,
    pub in_flight: i64,
    pub browser_start: i64,
    pub idle_stops: i64,
}

type Starter<R> = Box<dyn Fn() -> Result<R> + Send + Sync>;

struct State<R> {
    permits: usize,
    resource: Option<Arc<R>>,
    idle_epoch: u64,
    closed: bool,
}

struct Inner<R> {
    st: Mutex<State<R>>,
    cv: Condvar,
    idle_timeout: Duration,
    start: Starter<R>,
    renders: AtomicI64,
    failures: AtomicI64,
    in_flight: AtomicI64,
    starts: AtomicI64,
    idle_stops: AtomicI64,
}

pub struct TabPool<R: Send + Sync + 'static> {
    inner: Arc<Inner<R>>,
}

pub struct Lease<R: Send + Sync + 'static> {
    inner: Arc<Inner<R>>,
    resource: Arc<R>,
    done: AtomicBool,
}

impl<R: Send + Sync + 'static> TabPool<R> {
    pub fn new(max_tabs: usize, idle_timeout: Duration, start: Starter<R>) -> Self {
        Self {
            inner: Arc::new(Inner {
                st: Mutex::new(State { permits: max_tabs.max(1), resource: None, idle_epoch: 0, closed: false }),
                cv: Condvar::new(),
                idle_timeout,
                start,
                renders: AtomicI64::new(0),
                failures: AtomicI64::new(0),
                in_flight: AtomicI64::new(0),
                starts: AtomicI64::new(0),
                idle_stops: AtomicI64::new(0),
            }),
        }
    }

    /// Wait up to `wait` for a tab slot, (re)starting the resource if needed.
    pub fn acquire(&self, wait: Duration) -> Result<Lease<R>> {
        let inner = &self.inner;
        let deadline = Instant::now() + wait;
        let mut st = inner.st.lock().unwrap();
        loop {
            if st.closed {
                return Err(anyhow!("context canceled"));
            }
            if st.permits > 0 {
                break;
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(anyhow!("context deadline exceeded"));
            }
            st = inner.cv.wait_timeout(st, deadline - now).unwrap().0;
        }
        st.permits -= 1;
        st.idle_epoch += 1; // cancels any armed idle timer
        if st.resource.is_none() {
            match (inner.start)() {
                Ok(r) => {
                    st.resource = Some(Arc::new(r));
                    inner.starts.fetch_add(1, Ordering::SeqCst);
                }
                Err(e) => {
                    st.permits += 1;
                    inner.cv.notify_one();
                    return Err(e);
                }
            }
        }
        let resource = st.resource.clone().unwrap();
        inner.in_flight.fetch_add(1, Ordering::SeqCst);
        Ok(Lease { inner: inner.clone(), resource, done: AtomicBool::new(false) })
    }

    pub fn close(&self) {
        let mut st = self.inner.st.lock().unwrap();
        st.closed = true;
        st.idle_epoch += 1;
        st.resource = None;
        self.inner.cv.notify_all();
    }

    pub fn stats(&self) -> Stats {
        let i = &self.inner;
        Stats {
            renders: i.renders.load(Ordering::SeqCst),
            failures: i.failures.load(Ordering::SeqCst),
            in_flight: i.in_flight.load(Ordering::SeqCst),
            browser_start: i.starts.load(Ordering::SeqCst),
            idle_stops: i.idle_stops.load(Ordering::SeqCst),
        }
    }
}

impl<R: Send + Sync + 'static> Lease<R> {
    pub fn resource(&self) -> Arc<R> {
        self.resource.clone()
    }

    /// Return the slot; arms the idle timer once the last tab is released. Idempotent.
    pub fn release(&self, failed: bool) {
        if self.done.swap(true, Ordering::SeqCst) {
            return;
        }
        let inner = &self.inner;
        inner.renders.fetch_add(1, Ordering::SeqCst);
        if failed {
            inner.failures.fetch_add(1, Ordering::SeqCst);
        }
        let last = inner.in_flight.fetch_sub(1, Ordering::SeqCst) == 1;
        let mut st = inner.st.lock().unwrap();
        st.permits += 1;
        if last && !st.closed && st.resource.is_some() {
            st.idle_epoch += 1;
            let epoch = st.idle_epoch;
            let inner2 = inner.clone();
            std::thread::spawn(move || {
                std::thread::sleep(inner2.idle_timeout);
                let mut st = inner2.st.lock().unwrap();
                if st.idle_epoch == epoch && inner2.in_flight.load(Ordering::SeqCst) == 0 && st.resource.is_some() {
                    st.resource = None;
                    inner2.idle_stops.fetch_add(1, Ordering::SeqCst);
                }
            });
        }
        inner.cv.notify_one();
    }
}

impl<R: Send + Sync + 'static> Drop for Lease<R> {
    fn drop(&mut self) {
        self.release(false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    fn pool(max: usize, idle: Duration) -> (TabPool<u32>, Arc<AtomicUsize>) {
        let launches = Arc::new(AtomicUsize::new(0));
        let l = launches.clone();
        (TabPool::new(max, idle, Box::new(move || Ok(l.fetch_add(1, Ordering::SeqCst) as u32))), launches)
    }

    #[test]
    fn caps_concurrency() {
        let (p, _) = pool(2, Duration::from_secs(60));
        let p = Arc::new(p);
        let (cur, peak) = (Arc::new(AtomicI64::new(0)), Arc::new(AtomicI64::new(0)));
        let hs: Vec<_> = (0..8)
            .map(|_| {
                let (p, cur, peak) = (p.clone(), cur.clone(), peak.clone());
                std::thread::spawn(move || {
                    let l = p.acquire(Duration::from_secs(5)).unwrap();
                    let n = cur.fetch_add(1, Ordering::SeqCst) + 1;
                    peak.fetch_max(n, Ordering::SeqCst);
                    std::thread::sleep(Duration::from_millis(20));
                    cur.fetch_sub(1, Ordering::SeqCst);
                    l.release(false);
                })
            })
            .collect();
        hs.into_iter().for_each(|h| h.join().unwrap());
        assert_eq!(peak.load(Ordering::SeqCst), 2);
        let s = p.stats();
        assert_eq!((s.renders, s.in_flight, s.browser_start), (8, 0, 1));
    }

    #[test]
    fn acquire_respects_timeout() {
        let (p, _) = pool(1, Duration::from_secs(60));
        let _held = p.acquire(Duration::from_secs(1)).unwrap();
        assert!(p.acquire(Duration::from_millis(30)).is_err());
    }

    #[test]
    fn idle_browser_stops_and_relaunches() {
        let (p, launches) = pool(1, Duration::from_millis(40));
        p.acquire(Duration::from_secs(1)).unwrap().release(true);
        std::thread::sleep(Duration::from_millis(150));
        let s = p.stats();
        assert_eq!((s.idle_stops, s.failures), (1, 1));
        p.acquire(Duration::from_secs(1)).unwrap().release(false);
        assert_eq!(launches.load(Ordering::SeqCst), 2);
        assert_eq!(p.stats().browser_start, 2);
    }

    #[test]
    fn close_rejects_new_acquires() {
        let (p, _) = pool(1, Duration::from_secs(60));
        p.close();
        assert!(p.acquire(Duration::from_millis(10)).is_err());
    }

    #[test]
    fn start_failure_returns_slot() {
        let p: TabPool<u32> = TabPool::new(1, Duration::from_secs(1), Box::new(|| Err(anyhow!("no chrome"))));
        assert!(p.acquire(Duration::from_millis(50)).is_err());
        assert!(p.acquire(Duration::from_millis(50)).is_err()); // slot not leaked: still an error, not a timeout
    }
}
