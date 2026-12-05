//! Crawl persistence: JSONL results + config on disk, and an optional SQLite database.
pub mod sqlite;
pub use sqlite::{LinkRow, SearchResult, SqliteStorage};

use crate::types::{Config, PageResult, UrlItem};
use anyhow::{Context, Result};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub struct Storage {
    data_dir: PathBuf,
    jsonl: Mutex<Option<File>>,
}

impl Storage {
    pub fn new(data_dir: impl AsRef<Path>) -> Result<Self> {
        let data_dir = data_dir.as_ref().to_path_buf();
        fs::create_dir_all(&data_dir).context("failed to create data directory")?;
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(data_dir.join("sitemap.jsonl"))
            .context("failed to open JSONL file")?;
        Ok(Self { data_dir, jsonl: Mutex::new(Some(file)) })
    }

    pub fn save_result(&self, result: &PageResult) -> Result<()> {
        let mut line = serde_json::to_vec(result).context("failed to marshal result")?;
        line.push(b'\n');
        let mut g = self.jsonl.lock().unwrap();
        match g.as_mut() {
            Some(f) => f.write_all(&line).context("failed to write result"),
            None => anyhow::bail!("failed to write result: storage closed"),
        }
    }

    pub fn save_config(&self, config: &Config) -> Result<()> {
        let data = serde_json::to_vec_pretty(config).context("failed to marshal config")?;
        fs::write(self.data_dir.join("config.json"), data).context("failed to write config")
    }

    pub fn load_config(&self) -> Result<Config> {
        let data = fs::read(self.data_dir.join("config.json")).context("failed to read config")?;
        serde_json::from_slice(&data).context("failed to unmarshal config")
    }

    /// Pending URLs are not kept in JSONL mode (kept for API parity; always empty).
    pub fn load_pending_urls(&self) -> Result<Vec<UrlItem>> {
        Ok(Vec::new())
    }

    /// Read every parseable line of `sitemap.jsonl` (bad lines are skipped).
    pub fn load_results(&self) -> Result<Vec<PageResult>> {
        let data = match fs::read(self.data_dir.join("sitemap.jsonl")) {
            Ok(d) => d,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e).context("failed to read JSONL file"),
        };
        Ok(data
            .split(|b| *b == b'\n')
            .filter(|l| !l.is_empty())
            .filter_map(|l| serde_json::from_slice::<PageResult>(l).ok())
            .collect())
    }

    pub fn close(&self) -> Result<()> {
        *self.jsonl.lock().unwrap() = None;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::zero_time;
    use std::time::Duration;

    #[test]
    fn new_creates_dir_and_file() {
        let d = tempfile::tempdir().unwrap();
        let sub = d.path().join("a/b");
        let s = Storage::new(&sub).unwrap();
        assert!(sub.join("sitemap.jsonl").exists());
        s.close().unwrap();
    }

    #[test]
    fn save_and_load_results() {
        let d = tempfile::tempdir().unwrap();
        let s = Storage::new(d.path()).unwrap();
        let r = PageResult {
            url: "https://example.com".into(),
            status_code: 200,
            content_length: 5,
            title: "T".into(),
            link_count: 2,
            ..Default::default()
        };
        s.save_result(&r).unwrap();
        s.save_result(&PageResult { url: "https://example.com/b".into(), error: "boom".into(), ..Default::default() })
            .unwrap();
        let got = s.load_results().unwrap();
        assert_eq!(got.len(), 2);
        assert_eq!(got[0], r);
        assert_eq!(got[1].error, "boom");
        assert_eq!(got[1].crawled_at, zero_time());
    }

    #[test]
    fn load_results_skips_bad_lines_and_missing_file() {
        let d = tempfile::tempdir().unwrap();
        let s = Storage::new(d.path()).unwrap();
        fs::write(d.path().join("sitemap.jsonl"), "not json\n{\"url\":\"u\",\"depth\":0,\"status_code\":200,\"content_length\":0,\"title\":\"\",\"link_count\":0,\"crawled_at\":\"2026-01-02T03:04:05Z\"}").unwrap();
        assert_eq!(s.load_results().unwrap().len(), 1);
        fs::remove_file(d.path().join("sitemap.jsonl")).unwrap();
        assert!(s.load_results().unwrap().is_empty());
    }

    #[test]
    fn config_roundtrip() {
        let d = tempfile::tempdir().unwrap();
        let s = Storage::new(d.path()).unwrap();
        let c = Config {
            start_url: "https://example.com".into(),
            workers: 4,
            timeout: Duration::from_secs(30),
            data_dir: "/x".into(),
            seeding_strategy: "sitemap".into(),
            max_retries: 3,
            ..Default::default()
        };
        s.save_config(&c).unwrap();
        assert_eq!(s.load_config().unwrap(), c);
        let text = fs::read_to_string(d.path().join("config.json")).unwrap();
        assert!(text.contains("\"StartURL\": \"https://example.com\""));
    }

    #[test]
    fn load_config_missing_errors() {
        let d = tempfile::tempdir().unwrap();
        assert!(Storage::new(d.path()).unwrap().load_config().is_err());
    }

    #[test]
    fn reads_go_written_config() {
        // Shape produced by the Go implementation's json.MarshalIndent of types.Config.
        let go = r#"{"StartURL":"https://e.test","Workers":2,"Timeout":20000000000,"DataDir":"d","SeedingStrategy":"none",
          "IgnoreRobots":true,"UserAgent":"","PerHostConcurrency":2,"MaxDepth":3,"MaxPages":0,"EnableJSRendering":false,
          "JSMaxTabs":4,"JSIdleTimeout":60000000000,"ChromeFlags":null,"EnableSQLite":true,"UseHeaderRotation":true,
          "MaxRetries":3,"EnablePersonas":false,"MaxPersonas":50,"PersonaLifetime":1800000000000,"PersonaReuseLimit":100,
          "EnableWeightedNav":false,"CrawlExternalLinks":false,"MetricsAddr":""}"#;
        let c: Config = serde_json::from_str(go).unwrap();
        assert_eq!(c.timeout, Duration::from_secs(20));
        assert_eq!(c.persona_lifetime, Duration::from_secs(1800));
        assert!(c.enable_sqlite && c.chrome_flags.is_none());
    }
}
