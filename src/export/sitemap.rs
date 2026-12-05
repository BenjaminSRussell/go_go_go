//! Sitemap XML writing with Go `encoding/xml`-compatible formatting and sitemap-index splitting.
use crate::storage::Storage;
use crate::types::PageResult;
use anyhow::{Context, Result};
use chrono::{SecondsFormat, Utc};
use std::fs;
use std::path::Path;

pub const MAX_SITEMAP_URLS: usize = 50_000;
const NS: &str = "http://www.sitemaps.org/schemas/sitemap/0.9";
const HEADER: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n";

#[derive(Debug, Clone, Default)]
pub struct SitemapConfig {
    pub data_dir: String,
    pub output_file: String,
    pub include_lastmod: bool,
    pub include_changefreq: bool,
    pub default_priority: f64,
    pub max_urls_per_file: usize,
    pub base_url: String,
}

#[derive(Debug, Clone, Default)]
pub struct Url {
    pub loc: String,
    pub lastmod: String,
    pub changefreq: String,
    pub priority: f64,
}

/// Escape like Go's `xml.EscapeText`.
fn esc(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => o.push_str("&#34;"),
            '\'' => o.push_str("&#39;"),
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '\t' => o.push_str("&#x9;"),
            '\n' => o.push_str("&#xA;"),
            '\r' => o.push_str("&#xD;"),
            c => o.push(c),
        }
    }
    o
}

/// Go prints float64 with the shortest representation that round-trips.
fn fmt_f64(p: f64) -> String {
    format!("{p}")
}

fn urlset_xml(urls: &[Url]) -> String {
    let mut s = format!("<urlset xmlns=\"{NS}\">");
    if urls.is_empty() {
        s.push_str("</urlset>");
        return s;
    }
    s.push('\n');
    for u in urls {
        s.push_str("  <url>\n");
        s.push_str(&format!("    <loc>{}</loc>\n", esc(&u.loc)));
        if !u.lastmod.is_empty() {
            s.push_str(&format!("    <lastmod>{}</lastmod>\n", esc(&u.lastmod)));
        }
        if !u.changefreq.is_empty() {
            s.push_str(&format!("    <changefreq>{}</changefreq>\n", esc(&u.changefreq)));
        }
        if u.priority != 0.0 {
            s.push_str(&format!("    <priority>{}</priority>\n", fmt_f64(u.priority)));
        }
        s.push_str("  </url>\n");
    }
    s.push_str("</urlset>");
    s
}

fn write_xml(path: &Path, body: &str) -> Result<()> {
    fs::write(path, format!("{HEADER}{body}")).context("failed to write sitemap")
}

fn write_urlset(path: &Path, urls: &[Url]) -> Result<()> {
    write_xml(path, &urlset_xml(urls))
}

/// Used by `Exporter::export_sitemap` (the Go original hand-formatted this variant).
pub fn write_urlset_compact(path: &Path, urls: &[Url]) -> Result<()> {
    let mut s = String::from("<urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">\n");
    for u in urls {
        s.push_str("  <url>\n");
        s.push_str(&format!("    <loc>{}</loc>\n", esc_basic(&u.loc)));
        if !u.lastmod.is_empty() {
            s.push_str(&format!("    <lastmod>{}</lastmod>\n", esc_basic(&u.lastmod)));
        }
        if !u.changefreq.is_empty() {
            s.push_str(&format!("    <changefreq>{}</changefreq>\n", esc_basic(&u.changefreq)));
        }
        if u.priority > 0.0 {
            s.push_str(&format!("    <priority>{:.1}</priority>\n", u.priority));
        }
        s.push_str("  </url>\n");
    }
    s.push_str("</urlset>");
    write_xml(path, &s)
}

fn esc_basic(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&apos;")
}

pub fn export_sitemap(cfg: &SitemapConfig) -> Result<usize> {
    let store = Storage::new(&cfg.data_dir).context("failed to open storage")?;
    let results = store.load_results().context("failed to load results")?;
    store.close().ok();
    let urls: Vec<Url> = results.iter().filter(|r| r.status_code == 200).map(|r| url_for(r, cfg)).collect();
    write_sitemaps(&urls, cfg)?;
    Ok(urls.len())
}

fn url_for(r: &PageResult, cfg: &SitemapConfig) -> Url {
    Url {
        loc: r.url.clone(),
        lastmod: if cfg.include_lastmod {
            r.crawled_at.to_rfc3339_opts(SecondsFormat::Secs, true)
        } else {
            String::new()
        },
        changefreq: if cfg.include_changefreq { "weekly".into() } else { String::new() },
        priority: cfg.default_priority,
    }
}

/// Write one sitemap, or a sitemap index plus `<stem>-N<ext>` children when over the limit.
pub fn write_sitemaps(urls: &[Url], cfg: &SitemapConfig) -> Result<()> {
    let limit = if cfg.max_urls_per_file == 0 || cfg.max_urls_per_file > MAX_SITEMAP_URLS {
        MAX_SITEMAP_URLS
    } else {
        cfg.max_urls_per_file
    };
    let out = Path::new(&cfg.output_file);
    if urls.len() <= limit {
        return write_urlset(out, urls);
    }
    let file_name = out.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
    let (stem_name, ext) = match file_name.rfind('.') {
        Some(i) if i > 0 || file_name.starts_with('.') => (file_name[..i].to_string(), file_name[i..].to_string()),
        _ => (file_name.clone(), String::new()),
    };
    let ext = if ext.is_empty() { ".xml".to_string() } else { ext };
    let parent = out.parent().map(|p| p.to_path_buf()).unwrap_or_default();
    let now = Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true);
    let mut idx = format!("<sitemapindex xmlns=\"{NS}\">\n");
    for (part, chunk) in urls.chunks(limit).enumerate() {
        let child_name = format!("{stem_name}-{}{ext}", part + 1);
        write_urlset(&parent.join(&child_name), chunk)?;
        let loc = if cfg.base_url.is_empty() {
            child_name
        } else {
            format!("{}/{}", cfg.base_url.trim_end_matches('/'), child_name)
        };
        idx.push_str(&format!(
            "  <sitemap>\n    <loc>{}</loc>\n    <lastmod>{}</lastmod>\n  </sitemap>\n",
            esc(&loc),
            now
        ));
    }
    idx.push_str("</sitemapindex>");
    write_xml(out, &idx)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn urls(n: usize) -> Vec<Url> {
        (0..n).map(|i| Url { loc: format!("https://example.com/p/{i}"), ..Default::default() }).collect()
    }

    #[test]
    fn single_file_under_limit() {
        let d = tempfile::tempdir().unwrap();
        let out = d.path().join("sitemap.xml");
        let cfg =
            SitemapConfig { output_file: out.to_string_lossy().into(), max_urls_per_file: 5, ..Default::default() };
        write_sitemaps(&urls(3), &cfg).unwrap();
        assert!(fs::read_to_string(&out).unwrap().contains("<urlset"));
        assert!(!d.path().join("sitemap-1.xml").exists());
    }

    #[test]
    fn index_over_limit() {
        let d = tempfile::tempdir().unwrap();
        let out = d.path().join("sitemap.xml");
        let cfg = SitemapConfig {
            output_file: out.to_string_lossy().into(),
            max_urls_per_file: 2,
            base_url: "https://example.com/".into(),
            ..Default::default()
        };
        write_sitemaps(&urls(5), &cfg).unwrap();
        let idx = fs::read_to_string(&out).unwrap();
        assert!(idx.contains("<sitemapindex"));
        for i in 1..=3 {
            assert!(idx.contains(&format!("https://example.com/sitemap-{i}.xml")), "index missing child {i}");
            let child = fs::read_to_string(d.path().join(format!("sitemap-{i}.xml"))).unwrap();
            assert!(child.contains("<urlset"));
        }
        assert_eq!(fs::read_to_string(d.path().join("sitemap-3.xml")).unwrap().matches("<url>").count(), 1);
    }

    #[test]
    fn go_compatible_formatting() {
        let d = tempfile::tempdir().unwrap();
        let out = d.path().join("s.xml");
        let u = vec![Url {
            loc: "https://a.test/?q=\"x\"&r='y'".into(),
            lastmod: "2026-01-02T03:04:05Z".into(),
            changefreq: "weekly".into(),
            priority: 0.5,
        }];
        let cfg = SitemapConfig { output_file: out.to_string_lossy().into(), ..Default::default() };
        write_sitemaps(&u, &cfg).unwrap();
        assert_eq!(
            fs::read_to_string(&out).unwrap(),
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">\n  <url>\n    <loc>https://a.test/?q=&#34;x&#34;&amp;r=&#39;y&#39;</loc>\n    <lastmod>2026-01-02T03:04:05Z</lastmod>\n    <changefreq>weekly</changefreq>\n    <priority>0.5</priority>\n  </url>\n</urlset>"
        );
        write_sitemaps(&[], &cfg).unwrap();
        assert!(fs::read_to_string(&out).unwrap().ends_with("0.9\"></urlset>"));
    }

    #[test]
    fn marshal_escapes_ampersand_in_loc() {
        assert_eq!(esc("a&b"), "a&amp;b");
    }

    #[test]
    fn export_from_jsonl_only_200() {
        let d = tempfile::tempdir().unwrap();
        let s = Storage::new(d.path()).unwrap();
        s.save_result(&PageResult { url: "https://x.test/ok".into(), status_code: 200, ..Default::default() }).unwrap();
        s.save_result(&PageResult { url: "https://x.test/nf".into(), status_code: 404, ..Default::default() }).unwrap();
        s.close().unwrap();
        let out = d.path().join("sitemap.xml");
        let cfg = SitemapConfig {
            data_dir: d.path().to_string_lossy().into(),
            output_file: out.to_string_lossy().into(),
            include_lastmod: true,
            include_changefreq: true,
            default_priority: 0.5,
            ..Default::default()
        };
        assert_eq!(export_sitemap(&cfg).unwrap(), 1);
        let x = fs::read_to_string(&out).unwrap();
        assert!(x.contains("https://x.test/ok") && !x.contains("/nf"));
    }
}
