//! URL frontier: per-host FIFO queues served round-robin with a politeness gap, plus a Bloom
//! filter of seen URLs that can be persisted for resume.
use crate::types::UrlItem;
use anyhow::{Result, bail};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub const BLOOM_ITEMS: u64 = 100_000_000;
pub const BLOOM_FP_RATE: f64 = 0.01;
const MAGIC: &[u8; 8] = b"GGGBLOM1";

/// Bit-set Bloom filter with double hashing (SHA-256 derived).
pub struct Bloom {
    bits: Vec<u64>,
    m: u64,
    k: u32,
}

impl Bloom {
    pub fn with_estimates(n: u64, p: f64) -> Self {
        let ln2 = std::f64::consts::LN_2;
        let m = ((-(n as f64) * p.ln()) / (ln2 * ln2)).ceil().max(64.0) as u64;
        let k = ((m as f64 / n as f64) * ln2).ceil().max(1.0) as u32;
        Self { bits: vec![0; m.div_ceil(64) as usize], m, k }
    }

    fn hashes(&self, data: &[u8]) -> (u64, u64) {
        let d = Sha256::digest(data);
        let a = u64::from_le_bytes(d[0..8].try_into().unwrap());
        let b = u64::from_le_bytes(d[8..16].try_into().unwrap()) | 1;
        (a, b)
    }

    pub fn add(&mut self, data: &[u8]) {
        let (a, b) = self.hashes(data);
        for i in 0..self.k as u64 {
            let bit = a.wrapping_add(i.wrapping_mul(b)) % self.m;
            self.bits[(bit / 64) as usize] |= 1 << (bit % 64);
        }
    }

    pub fn contains(&self, data: &[u8]) -> bool {
        let (a, b) = self.hashes(data);
        (0..self.k as u64).all(|i| {
            let bit = a.wrapping_add(i.wrapping_mul(b)) % self.m;
            self.bits[(bit / 64) as usize] & (1 << (bit % 64)) != 0
        })
    }

    /// Sparse encoding (non-zero words only) so near-empty filters stay tiny on disk.
    fn to_bytes(&self) -> Vec<u8> {
        let nz: Vec<(u64, u64)> =
            self.bits.iter().enumerate().filter(|(_, w)| **w != 0).map(|(i, w)| (i as u64, *w)).collect();
        let mut v = Vec::with_capacity(32 + nz.len() * 16);
        v.extend_from_slice(MAGIC);
        v.extend_from_slice(&self.m.to_le_bytes());
        v.extend_from_slice(&(self.k as u64).to_le_bytes());
        v.extend_from_slice(&(nz.len() as u64).to_le_bytes());
        for (i, w) in nz {
            v.extend_from_slice(&i.to_le_bytes());
            v.extend_from_slice(&w.to_le_bytes());
        }
        v
    }

    fn from_bytes(b: &[u8]) -> Result<Self> {
        if b.is_empty() {
            bail!("corrupt bloom file: empty");
        }
        if b.len() < 32 || &b[..8] != MAGIC {
            bail!("corrupt bloom file: bad header");
        }
        let rd = |o: usize| u64::from_le_bytes(b[o..o + 8].try_into().unwrap());
        let (m, k, nnz) = (rd(8), rd(16), rd(24));
        let words = m.div_ceil(64);
        if m == 0 || k == 0 || k > 64 || words > (1 << 31) || b.len() as u64 != 32 + nnz.saturating_mul(16) {
            bail!("corrupt bloom file: size mismatch");
        }
        let mut bits = vec![0u64; words as usize];
        for j in 0..nnz as usize {
            let (i, w) = (rd(32 + j * 16), rd(40 + j * 16));
            if i >= words {
                bail!("corrupt bloom file: index out of range");
            }
            bits[i as usize] = w;
        }
        Ok(Self { bits, m, k: k as u32 })
    }
}

struct HostQueue {
    urls: std::collections::VecDeque<UrlItem>,
    last_access: Option<Instant>,
    politeness: Duration,
}

struct Inner {
    queues: HashMap<String, HostQueue>,
    seen: Bloom,
    discovered: usize,
    processed: usize,
    hosts: Vec<String>,
    host_index: usize,
}

pub struct Frontier {
    inner: Mutex<Inner>,
}

/// `host[:port]` of a URL, as Go's `url.Parse(..).Host`.
pub fn host_of(raw: &str) -> Option<String> {
    let u = url::Url::parse(raw).ok()?;
    let h = u.host_str()?;
    Some(match u.port() {
        Some(p) => format!("{h}:{p}"),
        None => h.to_string(),
    })
}

impl Default for Frontier {
    fn default() -> Self {
        Self::new()
    }
}

impl Frontier {
    pub fn new() -> Self {
        Self::with_bloom(BLOOM_ITEMS, BLOOM_FP_RATE)
    }

    pub fn with_bloom(n: u64, p: f64) -> Self {
        Self {
            inner: Mutex::new(Inner {
                queues: HashMap::new(),
                seen: Bloom::with_estimates(n, p),
                discovered: 0,
                processed: 0,
                hosts: Vec::new(),
                host_index: 0,
            }),
        }
    }

    /// Enqueue unless the URL is (probably) already seen. Returns true if newly added.
    pub fn add(&self, item: UrlItem) -> bool {
        let mut f = self.inner.lock().unwrap();
        if f.seen.contains(item.url.as_bytes()) {
            return false;
        }
        Self::enqueue_locked(&mut f, item)
    }

    /// Enqueue bypassing the seen filter (resume of persisted pending work).
    pub fn requeue(&self, item: UrlItem) -> bool {
        Self::enqueue_locked(&mut self.inner.lock().unwrap(), item)
    }

    pub fn mark_seen(&self, url: &str) {
        self.inner.lock().unwrap().seen.add(url.as_bytes());
    }

    fn enqueue_locked(f: &mut Inner, item: UrlItem) -> bool {
        f.seen.add(item.url.as_bytes());
        f.discovered += 1;
        let Some(host) = host_of(&item.url) else { return false };
        if !f.queues.contains_key(&host) {
            f.queues.insert(
                host.clone(),
                HostQueue { urls: Default::default(), last_access: None, politeness: Duration::from_millis(100) },
            );
            f.hosts.push(host.clone());
        }
        f.queues.get_mut(&host).unwrap().urls.push_back(item);
        true
    }

    /// Next item from a host whose politeness gap has elapsed (round-robin), if any.
    pub fn next(&self) -> Option<UrlItem> {
        let mut f = self.inner.lock().unwrap();
        let now = Instant::now();
        for _ in 0..f.hosts.len() {
            f.host_index = (f.host_index + 1) % f.hosts.len();
            let host = f.hosts[f.host_index].clone();
            let q = f.queues.get_mut(&host).unwrap();
            if q.last_access.is_some_and(|t| now.duration_since(t) < q.politeness) {
                continue;
            }
            if let Some(item) = q.urls.pop_front() {
                q.last_access = Some(now);
                return Some(item);
            }
        }
        None
    }

    pub fn mark_processed(&self) {
        self.inner.lock().unwrap().processed += 1;
    }

    pub fn stats(&self) -> (usize, usize) {
        let f = self.inner.lock().unwrap();
        (f.discovered, f.processed)
    }

    pub fn is_empty(&self) -> bool {
        self.inner.lock().unwrap().queues.values().all(|q| q.urls.is_empty())
    }

    pub fn size(&self) -> usize {
        self.inner.lock().unwrap().queues.values().map(|q| q.urls.len()).sum()
    }

    pub fn save_bloom(&self, path: impl AsRef<Path>) -> Result<()> {
        let bytes = self.inner.lock().unwrap().seen.to_bytes();
        Ok(fs::write(path, bytes)?)
    }

    pub fn load_bloom(&self, path: impl AsRef<Path>) -> Result<()> {
        let bytes = fs::read(path)?;
        let loaded = Bloom::from_bytes(&bytes)?;
        self.inner.lock().unwrap().seen = loaded;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn small() -> Frontier {
        Frontier::with_bloom(10_000, 0.01)
    }

    #[test]
    fn add_dedups_and_counts() {
        let f = small();
        assert!(f.add(UrlItem::new("https://example.com/a", 0)));
        assert!(!f.add(UrlItem::new("https://example.com/a", 0)));
        assert_eq!(f.size(), 1);
        assert!(!f.is_empty());
        assert_eq!(f.stats().0, 1);
    }

    #[test]
    fn requeue_bypasses_seen_and_mark_seen_blocks_add() {
        let f = small();
        f.mark_seen("https://example.com/a");
        assert!(!f.add(UrlItem::new("https://example.com/a", 0)));
        assert!(f.requeue(UrlItem::new("https://example.com/a", 0)));
        assert_eq!(f.size(), 1);
    }

    #[test]
    fn next_respects_politeness_per_host_and_round_robins() {
        let f = small();
        f.add(UrlItem::new("https://a.test/1", 0));
        f.add(UrlItem::new("https://a.test/2", 0));
        f.add(UrlItem::new("https://b.test/1", 0));
        let first = f.next().unwrap();
        let second = f.next().unwrap();
        assert_ne!(super::host_of(&first.url), super::host_of(&second.url));
        assert!(f.next().is_none(), "both hosts inside 100ms politeness gap");
        std::thread::sleep(Duration::from_millis(120));
        assert!(f.next().is_some());
    }

    #[test]
    fn next_on_empty_is_none() {
        assert!(small().next().is_none());
    }

    #[test]
    fn unparseable_url_not_queued() {
        let f = small();
        assert!(!f.add(UrlItem::new("::not a url", 0)));
        assert_eq!(f.size(), 0);
    }

    #[test]
    fn bloom_roundtrip() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("seen.bloom");
        let f = small();
        f.add(UrlItem::new("https://example.com/a", 0));
        f.add(UrlItem::new("https://example.com/b", 0));
        f.save_bloom(&path).unwrap();
        let f2 = small();
        f2.load_bloom(&path).unwrap();
        assert!(!f2.add(UrlItem::new("https://example.com/a", 0)), "seen URL must be rejected after load");
        assert!(f2.add(UrlItem::new("https://example.com/c", 0)));
    }

    #[test]
    fn bloom_corrupt_and_empty_error() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("seen.bloom");
        fs::write(&path, b"not-a-bloom").unwrap();
        assert!(small().load_bloom(&path).is_err());
        fs::write(&path, b"").unwrap();
        assert!(small().load_bloom(&path).unwrap_err().to_string().contains("empty"));
        assert!(small().load_bloom(d.path().join("missing")).is_err());
    }

    #[test]
    fn bloom_false_positive_rate_reasonable() {
        let mut b = Bloom::with_estimates(10_000, 0.01);
        for i in 0..10_000 {
            b.add(format!("https://x.test/{i}").as_bytes());
        }
        assert!((0..10_000).all(|i| b.contains(format!("https://x.test/{i}").as_bytes())));
        let fp = (0..10_000).filter(|i| b.contains(format!("https://y.test/{i}").as_bytes())).count();
        assert!(fp < 300, "false positives {fp}");
    }
}
