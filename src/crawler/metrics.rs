//! Optional Prometheus text-format `/metrics` endpoint.
use std::sync::atomic::{AtomicI64, Ordering};

#[derive(Default)]
pub struct Metrics {
    pub pages_fetched: AtomicI64,
    pub status_2xx: AtomicI64,
    pub status_3xx: AtomicI64,
    pub status_4xx: AtomicI64,
    pub status_5xx: AtomicI64,
    pub retries: AtomicI64,
    pub active_workers: AtomicI64,
    pub frontier_size: AtomicI64,
}

impl Metrics {
    pub fn observe_status(&self, code: i64) {
        let c = match code {
            200..=299 => &self.status_2xx,
            300..=399 => &self.status_3xx,
            400..=499 => &self.status_4xx,
            c if c >= 500 => &self.status_5xx,
            _ => return,
        };
        c.fetch_add(1, Ordering::SeqCst);
    }

    pub fn render(&self) -> String {
        let g = |a: &AtomicI64| a.load(Ordering::SeqCst);
        format!(
            "# HELP gogogo_pages_fetched_total Pages successfully fetched\n# TYPE gogogo_pages_fetched_total counter\ngogogo_pages_fetched_total {}\n\
             # HELP gogogo_http_responses_total HTTP responses by status class\n# TYPE gogogo_http_responses_total counter\n\
             gogogo_http_responses_total{{class=\"2xx\"}} {}\ngogogo_http_responses_total{{class=\"3xx\"}} {}\n\
             gogogo_http_responses_total{{class=\"4xx\"}} {}\ngogogo_http_responses_total{{class=\"5xx\"}} {}\n\
             # HELP gogogo_retries_total Retry attempts\n# TYPE gogogo_retries_total counter\ngogogo_retries_total {}\n\
             # HELP gogogo_frontier_size Pending URLs in frontier\n# TYPE gogogo_frontier_size gauge\ngogogo_frontier_size {}\n\
             # HELP gogogo_active_workers In-flight workers\n# TYPE gogogo_active_workers gauge\ngogogo_active_workers {}\n",
            g(&self.pages_fetched),
            g(&self.status_2xx),
            g(&self.status_3xx),
            g(&self.status_4xx),
            g(&self.status_5xx),
            g(&self.retries),
            g(&self.frontier_size),
            g(&self.active_workers)
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_statuses() {
        let m = Metrics::default();
        for c in [200, 204, 301, 404, 404, 500, 503, 99] {
            m.observe_status(c);
        }
        let t = m.render();
        assert!(t.contains("gogogo_http_responses_total{class=\"2xx\"} 2"));
        assert!(t.contains("{class=\"3xx\"} 1") && t.contains("{class=\"4xx\"} 2") && t.contains("{class=\"5xx\"} 2"));
        assert!(t.contains("# TYPE gogogo_active_workers gauge"));
    }
}
