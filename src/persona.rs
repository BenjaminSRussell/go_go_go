//! Persona management: sticky browser identities with behavioural timing.
#![allow(clippy::approx_constant)] // the Go original's rough math constants are ported verbatim
use crate::http::{BrowserProfile, TlsFingerprinter, TlsProfile};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Debug)]
struct Mutable {
    last_used: Instant,
    request_count: i64,
    proxy_url: String,
}

#[derive(Debug)]
pub struct Persona {
    pub id: String,
    pub created: Instant,
    pub tls_profile: TlsProfile,
    pub header_profile: BrowserProfile,
    pub avg_think_time: Duration,
    pub patience: Duration,
    pub click_bias: f64,
    m: Mutex<Mutable>,
}

pub struct PersonaPool {
    personas: Mutex<HashMap<String, Arc<Persona>>>,
    fingerprinter: TlsFingerprinter,
    max_personas: usize,
    lifetime: Duration,
    reuse_threshold: i64,
}

impl PersonaPool {
    pub fn new(max_personas: usize, lifetime: Duration, reuse_threshold: i64) -> Self {
        Self {
            personas: Mutex::new(HashMap::new()),
            fingerprinter: TlsFingerprinter::new(),
            max_personas,
            lifetime,
            reuse_threshold,
        }
    }

    fn usable(&self, p: &Persona) -> bool {
        let m = p.m.lock().unwrap();
        p.created.elapsed() <= self.lifetime && m.request_count < self.reuse_threshold
    }

    /// Reuse any live persona, otherwise create one (evicting expired ones when full).
    pub fn get_or_create_persona(&self, _host: &str) -> Arc<Persona> {
        let mut map = self.personas.lock().unwrap();
        for p in map.values() {
            if self.usable(p) {
                let mut m = p.m.lock().unwrap();
                m.last_used = Instant::now();
                m.request_count += 1;
                return p.clone();
            }
        }
        if map.len() >= self.max_personas {
            let dead: Vec<String> = map.iter().filter(|(_, p)| !self.usable(p)).map(|(k, _)| k.clone()).collect();
            for k in dead {
                map.remove(&k);
            }
        }
        let p = Arc::new(Persona::build(&self.fingerprinter, 1));
        map.insert(p.id.clone(), p.clone());
        p
    }

    /// `(total, active, max)`; active = used within the last 5 minutes.
    pub fn stats(&self) -> (usize, usize, usize) {
        let map = self.personas.lock().unwrap();
        let active =
            map.values().filter(|p| p.m.lock().unwrap().last_used.elapsed() < Duration::from_secs(300)).count();
        (map.len(), active, self.max_personas)
    }
}

impl Persona {
    fn build(fp: &TlsFingerprinter, request_count: i64) -> Self {
        let tls_profile = fp.random_profile();
        let header_profile = fp.matching_header_profile(&tls_profile);
        Persona {
            id: generate_id(),
            created: Instant::now(),
            tls_profile,
            header_profile,
            avg_think_time: random_log_normal(3.0, 0.8),
            patience: random_log_normal(15.0, 0.5),
            click_bias: 0.7 + rand::random::<f64>() * 0.3,
            m: Mutex::new(Mutable { last_used: Instant::now(), request_count, proxy_url: String::new() }),
        }
    }

    pub fn new() -> Self {
        Self::build(&TlsFingerprinter::new(), 0)
    }

    pub fn assign_proxy(&self, proxy_url: &str) {
        self.m.lock().unwrap().proxy_url = proxy_url.to_string();
    }

    pub fn proxy_url(&self) -> String {
        self.m.lock().unwrap().proxy_url.clone()
    }

    pub fn request_count(&self) -> i64 {
        self.m.lock().unwrap().request_count
    }

    pub fn think_time(&self) -> Duration {
        random_log_normal(self.avg_think_time.as_secs_f64(), 0.5)
    }

    pub fn page_load_timeout(&self) -> Duration {
        self.patience
    }

    pub fn should_follow_link(&self, weight: f64) -> bool {
        rand::random::<f64>() < self.click_bias * weight
    }

    /// Headers to send for this persona.
    pub fn request_headers(&self) -> Vec<(&'static str, &'static str)> {
        self.header_profile.headers().into_iter().filter(|(k, _)| !matches!(*k, "Cache-Control" | "Pragma")).collect()
    }
}

impl Default for Persona {
    fn default() -> Self {
        Self::new()
    }
}

fn generate_id() -> String {
    (0..16).map(|_| format!("{:02x}", (rand::random::<f64>() * 256.0) as u8)).collect()
}

// The Go original used crude series approximations rather than libm; they are ported verbatim
// so timing distributions (and the 0.5s..30s clamp) match.
fn log_float(x: f64) -> f64 {
    if x <= 0.0 { 0.0 } else { 0.693147 * (x - 1.0) }
}
fn sqrt_float(x: f64) -> f64 {
    if x <= 0.0 {
        return 0.0;
    }
    let mut z = x;
    for _ in 0..10 {
        z -= (z * z - x) / (2.0 * z);
    }
    z
}
fn cos_float(x: f64) -> f64 {
    let tau = 6.283185307179586;
    let x = x - tau * ((x / tau) as i64 as f64);
    let (mut result, mut term) = (1.0, 1.0);
    for i in 1..=10 {
        term *= -x * x / (((2 * i - 1) * (2 * i)) as f64);
        result += term;
    }
    result
}
fn exp_float(x: f64) -> f64 {
    let (mut result, mut term) = (1.0, 1.0);
    for i in 1..=20 {
        term *= x / i as f64;
        result += term;
    }
    result
}

fn random_log_normal(mean: f64, sigma: f64) -> Duration {
    let (u1, u2) = (rand::random::<f64>(), rand::random::<f64>());
    let z = sqrt_float(-2.0 * log_float(u1)) * cos_float(2.0 * 3.14159265359 * u2);
    let value = exp_float(log_float(mean) + sigma * z).clamp(0.5, 30.0);
    Duration::from_secs_f64(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pool_reuses_persona() {
        let pool = PersonaPool::new(10, Duration::from_secs(300), 50);
        let p1 = pool.get_or_create_persona("example.com");
        let p2 = pool.get_or_create_persona("example.com");
        assert_eq!(p1.id, p2.id);
        assert_eq!(pool.stats().0, 1);
    }

    #[test]
    fn pool_replaces_overused() {
        let pool = PersonaPool::new(10, Duration::from_secs(300), 2);
        let a = pool.get_or_create_persona("h");
        let b = pool.get_or_create_persona("h"); // request_count now 2 -> overused
        assert_eq!(a.id, b.id);
        assert_ne!(pool.get_or_create_persona("h").id, a.id);
    }

    #[test]
    fn new_persona_fields() {
        let p = Persona::new();
        assert_eq!(p.id.len(), 32);
        assert!(p.think_time() >= Duration::from_millis(500));
        assert!(p.page_load_timeout() > Duration::ZERO);
        assert!((0.7..=1.0).contains(&p.click_bias));
    }

    #[test]
    fn proxy_assignment() {
        let p = Persona::new();
        p.assign_proxy("http://proxy.example.com:8080");
        assert_eq!(p.proxy_url(), "http://proxy.example.com:8080");
    }

    #[test]
    fn follow_link_extremes() {
        let p = Persona::new();
        assert!((0..100).all(|_| !p.should_follow_link(0.0)));
    }

    #[test]
    fn request_headers_include_user_agent() {
        let p = Persona::new();
        assert!(p.request_headers().iter().any(|(k, v)| *k == "User-Agent" && !v.is_empty()));
    }

    #[test]
    fn log_normal_is_clamped() {
        for _ in 0..200 {
            let d = random_log_normal(3.0, 0.8).as_secs_f64();
            assert!((0.5..=30.0).contains(&d));
        }
    }
}
