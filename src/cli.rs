//! Command-line interface (`crawl`, `resume`, `export-sitemap`, `export-parquet`, `search`).
use crate::crawler::{self, Crawler};
use crate::export::{self, MAX_SITEMAP_URLS, ParquetConfig, SitemapConfig};
use crate::storage::SqliteStorage;
use crate::types::{Config, parse_go_duration};
use anyhow::{Context, Result, anyhow};
use clap::{ArgAction, Args, Parser, Subcommand};
use std::path::Path;
use std::time::Duration;

#[derive(Parser, Debug)]
#[command(
    args_override_self = true,
    name = "gogogoscraper",
    about = "A high-performance web scraper written in Rust",
    long_about = "Go Go Go Scraper - A concurrent web crawler optimized for URL discovery and sitemap generation"
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand, Debug)]
pub enum Command {
    /// Start a new crawl
    Crawl(CrawlArgs),
    /// Resume a previous crawl
    Resume(ResumeArgs),
    /// Export crawl results to sitemap
    ExportSitemap(ExportSitemapArgs),
    /// Export crawl results to Parquet (DuckDB/pandas/Spark)
    ExportParquet(ExportParquetArgs),
    /// Full-text search crawled page titles and meta (requires --enable-sqlite crawl)
    Search(SearchArgs),
}

fn parse_duration(s: &str) -> Result<Duration, String> {
    parse_go_duration(s)
}

#[derive(Args, Debug, Clone)]
#[command(args_override_self = true, allow_negative_numbers = true)]
pub struct CrawlArgs {
    /// Starting URL (required)
    #[arg(long = "start-url")]
    pub start_url: Option<String>,
    /// Number of concurrent workers
    #[arg(long, default_value_t = 256)]
    pub workers: i64,
    /// Request timeout in seconds
    #[arg(long, default_value_t = 20)]
    pub timeout: i64,
    /// Data storage directory
    #[arg(long = "data-dir", default_value = "./data")]
    pub data_dir: String,
    /// Seeding strategy: none/sitemap/ct/commoncrawl/all
    #[arg(long = "seeding-strategy", default_value = "all")]
    pub seeding_strategy: String,
    /// Ignore robots.txt
    #[arg(long = "ignore-robots", default_value_t = false, action = ArgAction::Set, num_args = 0..=1, require_equals = true, default_missing_value = "true")]
    pub ignore_robots: bool,
    /// User-Agent to send and match against robots.txt (overrides header rotation/personas; default GoGoGoBot)
    #[arg(long = "user-agent", default_value = "")]
    pub user_agent: String,
    /// Maximum simultaneous requests to a single host
    #[arg(long = "per-host-concurrency", default_value_t = 2)]
    pub per_host_concurrency: i64,
    /// Maximum link depth from start URL (0 = start URL only)
    #[arg(long = "max-depth", default_value_t = 5)]
    pub max_depth: i64,
    /// Maximum pages to process (0 = unlimited)
    #[arg(long = "max-pages", default_value_t = 0)]
    pub max_pages: i64,
    /// Enable JavaScript rendering with headless Chrome
    #[arg(long = "enable-js-rendering", default_value_t = false, action = ArgAction::Set, num_args = 0..=1, require_equals = true, default_missing_value = "true")]
    pub enable_js_rendering: bool,
    /// Maximum concurrent headless Chrome tabs
    #[arg(long = "js-max-tabs", default_value_t = 4)]
    pub js_max_tabs: i64,
    /// Shut Chrome down after this long without renders
    #[arg(long = "js-idle-timeout", default_value = "60s", value_parser = parse_duration)]
    pub js_idle_timeout: Duration,
    /// Extra Chrome switch (repeatable), e.g. --chrome-flag=window-size=1280,800
    #[arg(long = "chrome-flag", value_delimiter = ',')]
    pub chrome_flags: Vec<String>,
    /// Use SQLite for queryable storage instead of JSONL
    #[arg(long = "enable-sqlite", default_value_t = false, action = ArgAction::Set, num_args = 0..=1, require_equals = true, default_missing_value = "true")]
    pub enable_sqlite: bool,
    /// Rotate browser headers
    #[arg(long = "use-header-rotation", default_value_t = true, action = ArgAction::Set, num_args = 0..=1, require_equals = true, default_missing_value = "true")]
    pub use_header_rotation: bool,
    /// Maximum retry attempts per URL
    #[arg(long = "max-retries", default_value_t = 3)]
    pub max_retries: i64,
    /// Crawl links to external websites
    #[arg(long = "crawl-external-links", default_value_t = false, action = ArgAction::Set, num_args = 0..=1, require_equals = true, default_missing_value = "true")]
    pub crawl_external_links: bool,
    /// Optional Prometheus /metrics listen address (e.g. :9090); disabled when empty
    #[arg(long = "metrics-addr", default_value = "")]
    pub metrics_addr: String,
    /// Enable persona-based crawling with session persistence
    #[arg(long = "enable-personas", default_value_t = false, action = ArgAction::Set, num_args = 0..=1, require_equals = true, default_missing_value = "true")]
    pub enable_personas: bool,
    /// Maximum number of concurrent personas
    #[arg(long = "max-personas", default_value_t = 50)]
    pub max_personas: i64,
    /// Persona lifetime in minutes
    #[arg(long = "persona-lifetime", default_value_t = 30)]
    pub persona_lifetime: i64,
    /// Maximum requests per persona
    #[arg(long = "persona-reuse-limit", default_value_t = 100)]
    pub persona_reuse_limit: i64,
    /// Use weighted navigation (prefer visible/important links)
    #[arg(long = "enable-weighted-nav", default_value_t = false, action = ArgAction::Set, num_args = 0..=1, require_equals = true, default_missing_value = "true")]
    pub enable_weighted_nav: bool,
}

impl CrawlArgs {
    pub fn to_config(&self) -> Config {
        Config {
            start_url: self.start_url.clone().unwrap_or_default(),
            workers: self.workers,
            timeout: Duration::from_secs(self.timeout.max(0) as u64),
            data_dir: self.data_dir.clone(),
            seeding_strategy: self.seeding_strategy.clone(),
            ignore_robots: self.ignore_robots,
            user_agent: self.user_agent.clone(),
            per_host_concurrency: self.per_host_concurrency,
            max_depth: self.max_depth,
            max_pages: self.max_pages,
            enable_js_rendering: self.enable_js_rendering,
            js_max_tabs: self.js_max_tabs,
            js_idle_timeout: self.js_idle_timeout,
            chrome_flags: if self.chrome_flags.is_empty() { None } else { Some(self.chrome_flags.clone()) },
            enable_sqlite: self.enable_sqlite,
            use_header_rotation: self.use_header_rotation,
            max_retries: self.max_retries,
            enable_personas: self.enable_personas,
            max_personas: self.max_personas,
            persona_lifetime: Duration::from_secs(self.persona_lifetime.max(0) as u64 * 60),
            persona_reuse_limit: self.persona_reuse_limit,
            enable_weighted_nav: self.enable_weighted_nav,
            crawl_external_links: self.crawl_external_links,
            metrics_addr: self.metrics_addr.clone(),
        }
    }
}

#[derive(Args, Debug)]
#[command(args_override_self = true)]
pub struct ResumeArgs {
    /// Data storage directory
    #[arg(long = "data-dir", default_value = "./data")]
    pub data_dir: String,
}

#[derive(Args, Debug)]
#[command(args_override_self = true)]
pub struct ExportSitemapArgs {
    /// Data storage directory
    #[arg(long = "data-dir", default_value = "./data")]
    pub data_dir: String,
    /// Output file path
    #[arg(long, default_value = "sitemap.xml")]
    pub output: String,
    /// Include lastmod in sitemap
    #[arg(long = "include-lastmod", default_value_t = true, action = ArgAction::Set, num_args = 0..=1, require_equals = true, default_missing_value = "true")]
    pub include_lastmod: bool,
    /// Include changefreq in sitemap
    #[arg(long = "include-changefreq", default_value_t = true, action = ArgAction::Set, num_args = 0..=1, require_equals = true, default_missing_value = "true")]
    pub include_changefreq: bool,
    /// Default priority value
    #[arg(long = "default-priority", default_value_t = 0.5)]
    pub default_priority: f64,
    /// Public base URL for child sitemaps listed in a sitemap index
    #[arg(long = "base-url", default_value = "")]
    pub base_url: String,
    /// Split into a sitemap index when exceeding this many URLs (max 50000)
    #[arg(long = "max-urls-per-file", default_value_t = MAX_SITEMAP_URLS)]
    pub max_urls_per_file: usize,
}

#[derive(Args, Debug)]
#[command(args_override_self = true)]
pub struct ExportParquetArgs {
    /// Crawl data directory
    #[arg(long = "data-dir", default_value = "./data")]
    pub data_dir: String,
    /// Pages Parquet output path
    #[arg(long, default_value = "pages.parquet")]
    pub output: String,
    /// Optional links Parquet output path (requires crawl.db)
    #[arg(long, default_value = "")]
    pub links: String,
}

#[derive(Args, Debug)]
#[command(args_override_self = true)]
pub struct SearchArgs {
    #[arg(required = true, num_args = 1.., value_name = "QUERY")]
    pub query: Vec<String>,
    /// Data storage directory containing crawl.db
    #[arg(long = "data-dir", default_value = "./data")]
    pub data_dir: String,
    /// Maximum results
    #[arg(long, default_value_t = 20)]
    pub limit: i64,
}

fn abs(p: &str) -> String {
    std::path::absolute(p).map(|a| a.to_string_lossy().into_owned()).unwrap_or_else(|_| p.to_string())
}

pub fn run_crawl(a: &CrawlArgs) -> Result<()> {
    if a.start_url.is_none() {
        return Err(anyhow!("required flag(s) \"start-url\" not set"));
    }
    let c = crawler::new_from_config(a.to_config()).context("failed to create crawler")?;
    let results = c.crawl().context("crawl failed")?;
    println!("\nCrawl completed!");
    println!("Discovered: {}, Processed: {}, Errors: {}", results.discovered, results.processed, results.errors);
    Ok(())
}

pub fn run_resume(a: &ResumeArgs) -> Result<()> {
    let abs_dir = abs(&a.data_dir);
    println!("Resuming crawl from data-dir: {abs_dir}");
    let c = Crawler::resume(&a.data_dir).with_context(|| format!("failed to resume crawler from {abs_dir}"))?;
    let frontier = c.frontier_size();
    println!("Restored frontier size: {frontier}");
    if frontier == 0 {
        return Err(anyhow!("resume data-dir {abs_dir} has an empty frontier — nothing to crawl"));
    }
    let results = c.crawl().context("crawl failed")?;
    println!("Crawl resumed and completed!");
    println!("Discovered: {}, Processed: {}, Errors: {}", results.discovered, results.processed, results.errors);
    Ok(())
}

pub fn run_export_sitemap(a: &ExportSitemapArgs) -> Result<()> {
    let count = export::export_sitemap(&SitemapConfig {
        data_dir: a.data_dir.clone(),
        output_file: a.output.clone(),
        include_lastmod: a.include_lastmod,
        include_changefreq: a.include_changefreq,
        default_priority: a.default_priority,
        base_url: a.base_url.clone(),
        max_urls_per_file: a.max_urls_per_file,
    })
    .context("export failed")?;
    println!("Successfully exported {count} URLs to {}", a.output);
    Ok(())
}

pub fn run_export_parquet(a: &ExportParquetArgs) -> Result<()> {
    let stats = export::export_parquet(&ParquetConfig {
        data_dir: a.data_dir.clone(),
        pages_file: a.output.clone(),
        links_file: a.links.clone(),
    })
    .context("parquet export failed")?;
    println!("Exported {} pages to {} (from {})", stats.pages, a.output, stats.source);
    if !a.links.is_empty() {
        println!("Exported {} links to {}", stats.links, a.links);
    }
    Ok(())
}

pub fn run_search(a: &SearchArgs, out: &mut dyn std::io::Write) -> Result<()> {
    let db_path = Path::new(&a.data_dir).join("crawl.db");
    if let Err(e) = std::fs::metadata(&db_path) {
        return Err(anyhow!("no SQLite database at {} (crawl with --enable-sqlite first): {e}", db_path.display()));
    }
    let store = SqliteStorage::new(&db_path)?;
    let results = store.search(&a.query.join(" "), a.limit)?;
    let mode = if store.fts_enabled() { "FTS5" } else { "LIKE fallback (SQLite built without FTS5)" };
    writeln!(out, "{} result(s) [{mode}]", results.len())?;
    for (i, r) in results.iter().enumerate() {
        writeln!(out, "{:2}. {}\n    {}", i + 1, r.title, r.url)?;
        if !r.meta_description.is_empty() {
            writeln!(out, "    {}", r.meta_description)?;
        }
    }
    Ok(())
}

/// Parse `args` (without the program name is NOT assumed: include argv[0]) and run.
pub fn run(args: impl IntoIterator<Item = String>) -> Result<()> {
    let cli = match Cli::try_parse_from(args) {
        Ok(c) => c,
        Err(e) => {
            e.print().ok();
            std::process::exit(if e.use_stderr() { 2 } else { 0 });
        }
    };
    match cli.command {
        Command::Crawl(a) => run_crawl(&a),
        Command::Resume(a) => run_resume(&a),
        Command::ExportSitemap(a) => run_export_sitemap(&a),
        Command::ExportParquet(a) => run_export_parquet(&a),
        Command::Search(a) => run_search(&a, &mut std::io::stdout()),
    }
}

pub fn execute() -> Result<()> {
    run(std::env::args())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Cli {
        Cli::try_parse_from(std::iter::once("gogogoscraper").chain(args.iter().copied())).unwrap()
    }

    fn crawl_args(args: &[&str]) -> CrawlArgs {
        match parse(&[&["crawl"], args].concat()).command {
            Command::Crawl(a) => a,
            _ => unreachable!(),
        }
    }

    #[test]
    fn crawl_flag_defaults_match_go() {
        let a = crawl_args(&["--start-url", "https://example.com"]);
        let c = a.to_config();
        assert_eq!(
            (c.workers, c.timeout, c.data_dir.as_str(), c.seeding_strategy.as_str()),
            (256, Duration::from_secs(20), "./data", "all")
        );
        assert_eq!(
            (c.per_host_concurrency, c.max_depth, c.max_pages, c.js_max_tabs, c.max_retries, c.max_personas),
            (2, 5, 0, 4, 3, 50)
        );
        assert_eq!(
            (c.js_idle_timeout, c.persona_lifetime, c.persona_reuse_limit),
            (Duration::from_secs(60), Duration::from_secs(1800), 100)
        );
        assert!(
            c.use_header_rotation
                && !c.ignore_robots
                && !c.enable_sqlite
                && !c.enable_personas
                && !c.enable_weighted_nav
                && !c.crawl_external_links
        );
        assert!(c.chrome_flags.is_none() && c.metrics_addr.is_empty() && c.user_agent.is_empty());
    }

    #[test]
    fn crawl_flags_parse() {
        let a = crawl_args(&[
            "--start-url=u",
            "--workers",
            "4",
            "--ignore-robots",
            "--use-header-rotation=false",
            "--enable-sqlite",
            "--js-idle-timeout=1m30s",
            "--chrome-flag=a=1",
            "--chrome-flag=b",
            "--persona-lifetime",
            "2",
        ]);
        let c = a.to_config();
        assert!(c.ignore_robots && !c.use_header_rotation && c.enable_sqlite);
        assert_eq!(
            (c.workers, c.js_idle_timeout, c.persona_lifetime),
            (4, Duration::from_secs(90), Duration::from_secs(120))
        );
        assert_eq!(c.chrome_flags, Some(vec!["a=1".to_string(), "b".to_string()]));
    }

    #[test]
    fn missing_start_url_errors_like_cobra() {
        let e = run_crawl(&crawl_args(&[])).unwrap_err().to_string();
        assert_eq!(e, "required flag(s) \"start-url\" not set");
    }

    #[test]
    fn subcommands_and_help_exist() {
        use clap::CommandFactory;
        let names: Vec<_> = Cli::command().get_subcommands().map(|s| s.get_name().to_string()).collect();
        assert_eq!(names, ["crawl", "resume", "export-sitemap", "export-parquet", "search"]);
        assert!(Cli::try_parse_from(["gogogoscraper", "--help"]).is_err());
        assert!(Cli::try_parse_from(["gogogoscraper", "crawl", "--help"]).is_err());
        assert!(Cli::try_parse_from(["gogogoscraper", "search"]).is_err(), "search requires a query");
    }

    #[test]
    fn resume_empty_data_dir_errors_naming_dir() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().to_string_lossy().to_string();
        let e = run_resume(&ResumeArgs { data_dir: dir.clone() }).unwrap_err();
        assert!(format!("{e:#}").contains(&dir), "{e:#}");
    }

    #[test]
    fn export_sitemap_defaults() {
        match parse(&["export-sitemap"]).command {
            Command::ExportSitemap(a) => {
                assert_eq!(
                    (
                        a.output.as_str(),
                        a.include_lastmod,
                        a.include_changefreq,
                        a.default_priority,
                        a.max_urls_per_file
                    ),
                    ("sitemap.xml", true, true, 0.5, 50000)
                );
            }
            _ => unreachable!(),
        }
    }

    #[test]
    fn search_requires_database_and_formats_output() {
        let d = tempfile::tempdir().unwrap();
        let args = SearchArgs { query: vec!["golang".into()], data_dir: d.path().to_string_lossy().into(), limit: 20 };
        let e = run_search(&args, &mut Vec::new()).unwrap_err().to_string();
        assert!(e.contains("no SQLite database at") && e.contains("--enable-sqlite"));
        {
            let db = SqliteStorage::new(d.path().join("crawl.db")).unwrap();
            db.save_page(&crate::types::PageResult {
                url: "https://a.test/go".into(),
                title: "Golang guide".into(),
                meta_description: "About Go".into(),
                status_code: 200,
                ..Default::default()
            })
            .unwrap();
        }
        let mut out = Vec::new();
        run_search(&args, &mut out).unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "1 result(s) [FTS5]\n 1. Golang guide\n    https://a.test/go\n    About Go\n"
        );
    }
}
