//! Shared data types. JSON field names match the original Go program so data
//! directories written by either implementation can be read by the other.
use chrono::{DateTime, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// Serde adapter: `Duration` <-> integer nanoseconds (Go's `time.Duration` JSON form).
pub mod nanos {
    use serde::{Deserialize, Deserializer, Serializer};
    use std::time::Duration;
    pub fn serialize<S: Serializer>(d: &Duration, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_i64(d.as_nanos() as i64)
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Duration, D::Error> {
        let n = i64::deserialize(d)?;
        Ok(Duration::from_nanos(n.max(0) as u64))
    }
}

/// Crawl configuration. Field names are the Go struct field names (no JSON tags there).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Config {
    #[serde(rename = "StartURL")]
    pub start_url: String,
    #[serde(rename = "Workers")]
    pub workers: i64,
    #[serde(rename = "Timeout", with = "nanos")]
    pub timeout: Duration,
    #[serde(rename = "DataDir")]
    pub data_dir: String,
    #[serde(rename = "SeedingStrategy")]
    pub seeding_strategy: String,
    #[serde(rename = "IgnoreRobots")]
    pub ignore_robots: bool,
    #[serde(rename = "UserAgent")]
    pub user_agent: String,
    #[serde(rename = "PerHostConcurrency")]
    pub per_host_concurrency: i64,
    #[serde(rename = "MaxDepth")]
    pub max_depth: i64,
    #[serde(rename = "MaxPages")]
    pub max_pages: i64,
    #[serde(rename = "EnableJSRendering")]
    pub enable_js_rendering: bool,
    #[serde(rename = "JSMaxTabs")]
    pub js_max_tabs: i64,
    #[serde(rename = "JSIdleTimeout", with = "nanos")]
    pub js_idle_timeout: Duration,
    #[serde(rename = "ChromeFlags")]
    pub chrome_flags: Option<Vec<String>>,
    #[serde(rename = "EnableSQLite")]
    pub enable_sqlite: bool,
    #[serde(rename = "UseHeaderRotation")]
    pub use_header_rotation: bool,
    #[serde(rename = "MaxRetries")]
    pub max_retries: i64,
    #[serde(rename = "EnablePersonas")]
    pub enable_personas: bool,
    #[serde(rename = "MaxPersonas")]
    pub max_personas: i64,
    #[serde(rename = "PersonaLifetime", with = "nanos")]
    pub persona_lifetime: Duration,
    #[serde(rename = "PersonaReuseLimit")]
    pub persona_reuse_limit: i64,
    #[serde(rename = "EnableWeightedNav")]
    pub enable_weighted_nav: bool,
    #[serde(rename = "CrawlExternalLinks")]
    pub crawl_external_links: bool,
    #[serde(rename = "MetricsAddr")]
    pub metrics_addr: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Results {
    pub discovered: i64,
    pub processed: i64,
    pub errors: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UrlItem {
    pub url: String,
    pub depth: i64,
    pub parent_url: String,
}

impl UrlItem {
    pub fn new(url: impl Into<String>, depth: i64) -> Self {
        Self { url: url.into(), depth, parent_url: String::new() }
    }
}

/// Go's zero `time.Time` (0001-01-01T00:00:00Z).
pub fn zero_time() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(1, 1, 1, 0, 0, 0).unwrap()
}

fn is_zero_i64(v: &i64) -> bool {
    *v == 0
}
fn is_empty(v: &str) -> bool {
    v.is_empty()
}

/// One crawled page; serialized one-per-line into `sitemap.jsonl`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PageResult {
    pub url: String,
    pub depth: i64,
    pub status_code: i64,
    pub content_length: i64,
    pub title: String,
    pub link_count: i64,
    pub crawled_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "is_empty")]
    pub error: String,
    #[serde(default, skip_serializing_if = "is_empty")]
    pub meta_description: String,
    #[serde(default, skip_serializing_if = "is_empty")]
    pub meta_keywords: String,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub image_count: i64,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub script_count: i64,
    #[serde(default, skip_serializing_if = "is_empty")]
    pub content_hash: String,
}

impl Default for PageResult {
    fn default() -> Self {
        Self {
            url: String::new(),
            depth: 0,
            status_code: 0,
            content_length: 0,
            title: String::new(),
            link_count: 0,
            crawled_at: zero_time(),
            error: String::new(),
            meta_description: String::new(),
            meta_keywords: String::new(),
            image_count: 0,
            script_count: 0,
            content_hash: String::new(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Link {
    pub target_url: String,
    #[serde(default, skip_serializing_if = "is_empty")]
    pub anchor_text: String,
}

/// Parse a Go-style duration string ("60s", "1m30s", "250ms", "1h").
pub fn parse_go_duration(s: &str) -> Result<Duration, String> {
    let s = s.trim();
    if s == "0" {
        return Ok(Duration::ZERO);
    }
    if s.is_empty() {
        return Err("empty duration".into());
    }
    let mut total = 0f64;
    let mut num = String::new();
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c.is_ascii_digit() || c == '.' {
            num.push(c);
            continue;
        }
        let mut unit = c.to_string();
        while let Some(&n) = chars.peek() {
            if n.is_ascii_digit() || n == '.' {
                break;
            }
            unit.push(n);
            chars.next();
        }
        let v: f64 = num.parse().map_err(|_| format!("invalid duration {s:?}"))?;
        num.clear();
        let mult = match unit.as_str() {
            "ns" => 1e-9,
            "us" | "µs" => 1e-6,
            "ms" => 1e-3,
            "s" => 1.0,
            "m" => 60.0,
            "h" => 3600.0,
            _ => return Err(format!("unknown unit {unit:?} in duration {s:?}")),
        };
        total += v * mult;
    }
    if !num.is_empty() {
        return Err(format!("missing unit in duration {s:?}"));
    }
    Ok(Duration::from_secs_f64(total))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_validation_basics() {
        assert!(Config::default().start_url.is_empty());
        let c = Config { start_url: "https://example.com".into(), workers: 4, ..Default::default() };
        assert!(!c.start_url.is_empty() && c.workers > 0);
    }

    #[test]
    fn results_and_items() {
        let r = Results { discovered: 100, processed: 50, errors: 5 };
        assert_eq!((r.discovered, r.processed, r.errors), (100, 50, 5));
        let it = UrlItem { url: "https://example.com/page".into(), depth: 2, parent_url: "https://example.com".into() };
        assert_eq!(it.depth, 2);
        let pr = PageResult {
            status_code: 200,
            content_length: 1024,
            link_count: 5,
            title: "Example".into(),
            ..Default::default()
        };
        assert_eq!((pr.status_code, pr.link_count), (200, 5));
    }

    #[test]
    fn config_json_uses_go_field_names_and_nanos() {
        let c = Config { start_url: "u".into(), timeout: Duration::from_secs(20), ..Default::default() };
        let j = serde_json::to_value(&c).unwrap();
        assert_eq!(j["StartURL"], "u");
        assert_eq!(j["Timeout"], 20_000_000_000i64);
        let back: Config = serde_json::from_value(j).unwrap();
        assert_eq!(back, c);
    }

    #[test]
    fn page_result_omitempty() {
        let p = PageResult { url: "u".into(), ..Default::default() };
        let j = serde_json::to_value(&p).unwrap();
        assert!(j.get("error").is_none() && j.get("content_hash").is_none() && j.get("image_count").is_none());
        assert_eq!(j["crawled_at"], "0001-01-01T00:00:00Z");
    }

    #[test]
    fn go_durations() {
        assert_eq!(parse_go_duration("60s").unwrap(), Duration::from_secs(60));
        assert_eq!(parse_go_duration("1m30s").unwrap(), Duration::from_secs(90));
        assert_eq!(parse_go_duration("250ms").unwrap(), Duration::from_millis(250));
        assert!(parse_go_duration("12").is_err());
    }
}
