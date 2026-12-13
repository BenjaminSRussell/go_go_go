//! Exporters: JSON/CSV/sitemap helpers, sitemap (index) writer, Parquet.
pub mod parquet;
pub mod sitemap;
pub use parquet::{ParquetConfig, ParquetStats, export_parquet};
pub use sitemap::{MAX_SITEMAP_URLS, SitemapConfig, Url, export_sitemap, write_sitemaps};

use crate::types::PageResult;
use anyhow::{Context, Result};
use chrono::SecondsFormat;
use std::fs;
use std::path::{Path, PathBuf};

pub struct Exporter {
    #[allow(dead_code)]
    output_dir: PathBuf,
}

impl Exporter {
    pub fn new(output_dir: impl AsRef<Path>) -> Result<Self> {
        fs::create_dir_all(output_dir.as_ref()).context("failed to create output directory")?;
        Ok(Self { output_dir: output_dir.as_ref().to_path_buf() })
    }

    pub fn export_json(&self, results: &[PageResult], out: impl AsRef<Path>) -> Result<()> {
        let data = serde_json::to_vec_pretty(results).context("failed to marshal JSON")?;
        fs::write(out, data).context("failed to write JSON file")
    }

    pub fn export_csv(&self, results: &[PageResult], out: impl AsRef<Path>) -> Result<()> {
        let mut w = csv::Writer::from_path(out).context("failed to create CSV file")?;
        w.write_record(["URL", "StatusCode", "ContentLength", "LinkCount", "CrawledAt", "Title", "Error"])?;
        for r in results {
            w.write_record([
                r.url.as_str(),
                &r.status_code.to_string(),
                &r.content_length.to_string(),
                &r.link_count.to_string(),
                &r.crawled_at.to_rfc3339_opts(SecondsFormat::Secs, true),
                r.title.as_str(),
                r.error.as_str(),
            ])?;
        }
        w.flush()?;
        Ok(())
    }

    /// Write a single-file sitemap of the 200-status results (priority 0.8, weekly).
    pub fn export_sitemap(&self, results: &[PageResult], out: impl AsRef<Path>) -> Result<()> {
        let urls: Vec<Url> = results
            .iter()
            .filter(|r| r.status_code == 200)
            .map(|r| Url {
                loc: r.url.clone(),
                lastmod: r.crawled_at.to_rfc3339_opts(SecondsFormat::Secs, true),
                changefreq: "weekly".into(),
                priority: 0.8,
            })
            .collect();
        sitemap::write_urlset_compact(out.as_ref(), &urls)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{TimeZone, Utc};

    fn sample() -> Vec<PageResult> {
        let t = Utc.with_ymd_and_hms(2026, 1, 2, 3, 4, 5).unwrap();
        vec![
            PageResult {
                url: "https://example.com/a?x=1&y=2".into(),
                status_code: 200,
                content_length: 100,
                link_count: 3,
                title: "Hello, \"World\"".into(),
                crawled_at: t,
                ..Default::default()
            },
            PageResult {
                url: "https://example.com/b".into(),
                status_code: 404,
                error: "non-200 status: 404".into(),
                crawled_at: t,
                ..Default::default()
            },
        ]
    }

    #[test]
    fn new_creates_dir() {
        let d = tempfile::tempdir().unwrap();
        Exporter::new(d.path().join("x/y")).unwrap();
        assert!(d.path().join("x/y").is_dir());
    }

    #[test]
    fn json_export_roundtrips() {
        let d = tempfile::tempdir().unwrap();
        let e = Exporter::new(d.path()).unwrap();
        let out = d.path().join("o.json");
        e.export_json(&sample(), &out).unwrap();
        let back: Vec<PageResult> = serde_json::from_slice(&fs::read(&out).unwrap()).unwrap();
        assert_eq!(back, sample());
        e.export_json(&[], &out).unwrap();
        assert_eq!(fs::read_to_string(&out).unwrap().trim(), "[]");
    }

    #[test]
    fn csv_has_header_title_and_error() {
        let d = tempfile::tempdir().unwrap();
        let e = Exporter::new(d.path()).unwrap();
        let out = d.path().join("o.csv");
        e.export_csv(&sample(), &out).unwrap();
        let s = fs::read_to_string(&out).unwrap();
        let mut lines = s.lines();
        assert_eq!(lines.next().unwrap(), "URL,StatusCode,ContentLength,LinkCount,CrawledAt,Title,Error");
        assert!(s.contains("\"Hello, \"\"World\"\"\""));
        assert!(s.contains("non-200 status: 404"));
        assert!(s.contains("2026-01-02T03:04:05Z"));
    }

    #[test]
    fn sitemap_export_filters_200_and_escapes() {
        let d = tempfile::tempdir().unwrap();
        let e = Exporter::new(d.path()).unwrap();
        let out = d.path().join("s.xml");
        e.export_sitemap(&sample(), &out).unwrap();
        let s = fs::read_to_string(&out).unwrap();
        assert!(s.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">\n"));
        assert!(s.contains("<loc>https://example.com/a?x=1&amp;y=2</loc>"));
        assert!(s.contains("<priority>0.8</priority>"));
        assert!(!s.contains("/b<"));
    }

    #[test]
    fn sitemap_export_empty() {
        let d = tempfile::tempdir().unwrap();
        let e = Exporter::new(d.path()).unwrap();
        let out = d.path().join("s.xml");
        e.export_sitemap(&[], &out).unwrap();
        assert!(fs::read_to_string(&out).unwrap().contains("<urlset"));
    }
}
