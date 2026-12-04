//! Ports of `internal/crawler/politeness_test.go` governor tests.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gogogo_politeness::HostGovernor;
use tokio::sync::Mutex;
use tokio::time::timeout;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn caps_concurrency_per_host() {
    let gov = Arc::new(HostGovernor::new(2));
    let cur = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));

    let mut handles = Vec::new();
    for _ in 0..8 {
        let (gov, cur, peak) = (gov.clone(), cur.clone(), peak.clone());
        handles.push(tokio::spawn(async move {
            let _permit = gov.acquire("a.example", Duration::ZERO).await;
            let n = cur.fetch_add(1, Ordering::SeqCst) + 1;
            peak.fetch_max(n, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(20)).await;
            cur.fetch_sub(1, Ordering::SeqCst);
        }));
    }
    for h in handles {
        h.await.unwrap();
    }
    assert_eq!(peak.load(Ordering::SeqCst), 2, "peak concurrency");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn spaces_starts_by_delay() {
    const DELAY: Duration = Duration::from_millis(50);
    let gov = Arc::new(HostGovernor::new(4));
    let starts = Arc::new(Mutex::new(Vec::new()));

    let mut handles = Vec::new();
    for _ in 0..4 {
        let (gov, starts) = (gov.clone(), starts.clone());
        handles.push(tokio::spawn(async move {
            let _permit = gov.acquire("b.example", DELAY).await;
            starts.lock().await.push(Instant::now());
        }));
    }
    for h in handles {
        h.await.unwrap();
    }

    let mut starts = starts.lock().await.clone();
    starts.sort();
    assert_eq!(starts.len(), 4);
    for pair in starts.windows(2) {
        let gap = pair[1].duration_since(pair[0]);
        // Allow a little scheduler slack below the nominal delay.
        assert!(
            gap + Duration::from_millis(5) >= DELAY,
            "gap {gap:?} shorter than delay {DELAY:?}"
        );
    }
}

#[tokio::test]
async fn acquire_honors_cancellation_while_slot_held() {
    let gov = HostGovernor::new(1);
    let _held = gov.acquire("c.example", Duration::ZERO).await;

    let res = timeout(
        Duration::from_millis(20),
        gov.acquire("c.example", Duration::ZERO),
    )
    .await;
    assert!(res.is_err(), "expected timeout while host slot is held");
}

#[tokio::test]
async fn cancelled_acquire_releases_slot() {
    let gov = HostGovernor::new(1);
    // Cancel a waiter that is blocked on the delay, not on the semaphore.
    let _ = timeout(
        Duration::from_millis(10),
        gov.acquire("d.example", Duration::from_secs(60)),
    )
    .await;
    // The slot must be free again; a zero-delay acquire has to finish quickly.
    let res = timeout(
        Duration::from_millis(500),
        gov.acquire("d.example", Duration::ZERO),
    )
    .await;
    assert!(res.is_ok(), "slot leaked after cancellation");
}
