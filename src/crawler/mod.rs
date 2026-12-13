//! The crawler: worker pool, robots.txt, retries, link extraction, storage, resume.
pub mod frontier;
pub mod metrics;
pub mod politeness;
pub mod robots;

use crate::http::{HeaderRotator, RetryConfig, RetryHandler};
use crate::navigation::WeightedNavigator;
use crate::parser;
use crate::persona::{Persona, PersonaPool};
use crate::renderer::{self, ChromeRenderer};
use crate::seeding;
use crate::storage::{SqliteStorage, Storage};
use crate::types::{Config, Link, PageResult, Results, UrlItem};
use anyhow::{Context, Result, anyhow, bail};
use chrono::Utc;
use reqwest::blocking::Client;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::Read;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

pub use frontier::Frontier;
use metrics::Metrics;
pub use politeness::{DEFAULT_USER_AGENT, HostGovernor, robots_agent_token};
use robots::Robots;

/// The most bytes read from one page's body (10 MiB); a longer body is recorded as an error, like robots.txt's 512 KiB cap.
const MAX_PAGE_BODY: u64 = 10 * 1024 * 1024;

/// Counting semaphore bounding concurrent workers.
struct Sem {
    permits: Mutex<usize>,
    cv: Condvar,
}

impl Sem {
    fn new(n: usize) -> Self {
        Self { permits: Mutex::new(n), cv: Condvar::new() }
    }
    fn acquire(&self) {
        let mut p = self.permits.lock().unwrap();
        while *p == 0 {
            p = self.cv.wait(p).unwrap();
        }
        *p -= 1;
    }
    fn release(&self) {
        *self.permits.lock().unwrap() += 1;
        self.cv.notify_one();
    }
}

/// Go's `time.Duration.String()` for the durations we print.
pub fn go_duration_string(d: Duration) -> String {
    let secs = d.as_secs();
    let (h, m, s) = (secs / 3600, (secs % 3600) / 60, secs % 60);
    let frac = d.subsec_nanos();
    if secs == 0 && frac == 0 {
        return "0s".into();
    }
    if secs == 0 {
        return if frac.is_multiple_of(1_000_000) {
            format!("{}ms", frac / 1_000_000)
        } else {
            format!("{}µs", frac as f64 / 1000.0)
        };
    }
    let sec_str =
        if frac == 0 { format!("{s}s") } else { format!("{}s", format!("{}.{:09}", s, frac).trim_end_matches('0')) };
    if h > 0 {
        format!("{h}h{m}m{sec_str}")
    } else if m > 0 {
        format!("{m}m{sec_str}")
    } else {
        sec_str
    }
}

pub fn validate_config(c: &Config) -> Result<()> {
    if c.start_url.is_empty() {
        bail!("start URL is required");
    }
    if c.workers <= 0 {
        bail!("workers must be positive, got {}", c.workers);
    }
    if c.workers > 1000 {
        bail!("workers too high (max 1000), got {}", c.workers);
    }
    if c.timeout.is_zero() {
        bail!("timeout must be positive, got {}", go_duration_string(c.timeout));
    }
    if c.data_dir.is_empty() {
        bail!("data directory is required");
    }
    if c.enable_personas && c.max_personas > 1000 {
        bail!("max personas too high (max 1000), got {}", c.max_personas);
    }
    if c.max_retries < 0 {
        bail!("max retries cannot be negative, got {}", c.max_retries);
    }
    if c.max_retries > 10 {
        bail!("max retries too high (max 10), got {}", c.max_retries);
    }
    if c.max_depth < 0 {
        bail!("max depth cannot be negative, got {}", c.max_depth);
    }
    if c.max_pages < 0 {
        bail!("max pages cannot be negative, got {}", c.max_pages);
    }
    Ok(())
}

pub struct Crawler {
    config: Config,
    frontier: Frontier,
    metrics: Arc<Metrics>,
    storage: Storage,
    client: Client,
    robots_cache: Mutex<HashMap<String, Arc<Robots>>>,
    hosts: HostGovernor,
    agent_token: String,
    discovered: AtomicI64,
    processed: AtomicI64,
    errors: AtomicI64,
    in_flight: AtomicI64,
    panics: AtomicI64,
    sem: Sem,
    shutdown: AtomicBool,
    persona_pool: Option<PersonaPool>,
    navigator: Option<WeightedNavigator>,
    retry: RetryHandler,
    header_rotator: Option<HeaderRotator>,
    renderer: Option<ChromeRenderer>,
    sqlite: Option<SqliteStorage>,
}

/// Validate then build a crawler (the CLI entry point).
pub fn new_from_config(config: Config) -> Result<Crawler> {
    validate_config(&config).context("invalid configuration")?;
    println!("Creating crawler...");
    Crawler::new(config)
}

impl Crawler {
    pub fn new(config: Config) -> Result<Self> {
        if config.start_url.is_empty() {
            bail!("start URL is required");
        }
        std::fs::create_dir_all(&config.data_dir).context("failed to create data directory")?;
        let storage = Storage::new(&config.data_dir).context("failed to initialize storage")?;
        let client = Client::builder()
            .timeout(config.timeout)
            .pool_max_idle_per_host(10)
            .pool_idle_timeout(Duration::from_secs(90))
            .build()
            .context("failed to build HTTP client")?;

        let mut persona_pool = None;
        if config.enable_personas {
            let max = if config.max_personas <= 0 { 50 } else { config.max_personas };
            let lifetime =
                if config.persona_lifetime.is_zero() { Duration::from_secs(30 * 60) } else { config.persona_lifetime };
            let reuse = if config.persona_reuse_limit <= 0 { 100 } else { config.persona_reuse_limit };
            persona_pool = Some(PersonaPool::new(max as usize, lifetime, reuse));
            println!("Persona system enabled: max={max}, lifetime={}, reuse={reuse}", go_duration_string(lifetime));
        }
        let navigator = config.enable_weighted_nav.then(|| {
            println!("Weighted navigation enabled");
            WeightedNavigator::new()
        });
        let mut rc = RetryConfig::default();
        if config.max_retries > 0 {
            rc.max_retries = config.max_retries;
        }
        let header_rotator = config.use_header_rotation.then(|| {
            println!("Header rotation enabled");
            HeaderRotator::new()
        });

        let mut renderer = None;
        if config.enable_js_rendering {
            let rcfg = renderer::Config {
                max_tabs: config.js_max_tabs.max(0) as usize,
                idle_timeout: config.js_idle_timeout,
                extra_flags: config.chrome_flags.clone().unwrap_or_default(),
                ..Default::default()
            };
            match ChromeRenderer::with_config(rcfg) {
                Ok(r) => {
                    let eff = r.config();
                    println!(
                        "JavaScript rendering enabled (max tabs {}, idle timeout {})",
                        eff.max_tabs,
                        go_duration_string(eff.idle_timeout)
                    );
                    renderer = Some(r);
                }
                Err(e) => {
                    println!("Warning: failed to initialize Chrome renderer: {e}");
                    println!("Continuing without JavaScript rendering...");
                }
            }
        }
        let mut sqlite = None;
        if config.enable_sqlite {
            match SqliteStorage::new(format!("{}/crawl.db", config.data_dir)) {
                Ok(s) => {
                    println!("SQLite storage enabled");
                    sqlite = Some(s);
                }
                Err(e) => {
                    println!("Warning: failed to initialize SQLite storage: {e}");
                    println!("Continuing with JSONL storage only...");
                }
            }
        }

        let c = Crawler {
            frontier: Frontier::new(),
            metrics: Arc::new(Metrics::default()),
            storage,
            client,
            robots_cache: Mutex::new(HashMap::new()),
            hosts: HostGovernor::new(config.per_host_concurrency.max(0) as usize),
            agent_token: robots_agent_token(&config.user_agent),
            discovered: AtomicI64::new(0),
            processed: AtomicI64::new(0),
            errors: AtomicI64::new(0),
            in_flight: AtomicI64::new(0),
            panics: AtomicI64::new(0),
            sem: Sem::new(config.workers.max(1) as usize),
            shutdown: AtomicBool::new(false),
            persona_pool,
            navigator,
            retry: RetryHandler::new(rc),
            header_rotator,
            renderer,
            sqlite,
            config,
        };
        c.enqueue(UrlItem::new(c.config.start_url.clone(), 0));
        c.run_seeding().context("seeding failed")?;
        Ok(c)
    }

    /// Restore a crawl from `data_dir` (config.json, seen.bloom and, with SQLite, crawl.db).
    pub fn resume(data_dir: &str) -> Result<Self> {
        let store = Storage::new(data_dir).context("failed to load storage")?;
        let config = store.load_config().context("failed to load config")?;
        store.close().ok();
        let mut c = Crawler::new(config)?;
        // New() seeds StartURL; resume must not treat that as restored work.
        let urls = c.storage.load_pending_urls().context("failed to load pending URLs")?;
        c.frontier = Frontier::new();
        let bloom_path = format!("{data_dir}/seen.bloom");
        if let Err(e) = c.frontier.load_bloom(&bloom_path) {
            println!("[bloom] load {bloom_path}: {e} — rebuilding fresh filter");
            c.frontier = Frontier::new();
        }
        for item in urls {
            c.frontier.add(item);
        }
        if let Some(db) = &c.sqlite {
            let completed = db.completed_urls().context("failed to load completed URLs")?;
            for u in &completed {
                c.frontier.mark_seen(u);
            }
            let pending = db.load_pending().context("failed to load pending URLs from SQLite")?;
            let n = pending.len();
            for item in pending {
                c.frontier.requeue(item);
            }
            println!("Resume from SQLite: {} completed, {n} pending", completed.len());
        }
        Ok(c)
    }

    pub fn frontier_size(&self) -> usize {
        self.frontier.size()
    }

    /// Add to the frontier and, with SQLite, persist as pending work. True if newly added.
    fn enqueue(&self, item: UrlItem) -> bool {
        if !self.frontier.add(item.clone()) {
            return false;
        }
        if let Some(db) = &self.sqlite
            && let Err(e) = db.enqueue_pending(&item)
        {
            println!("[sqlite] enqueue {}: {e}", item.url);
        }
        true
    }

    /// Run the crawl to completion (or until `max_pages`).
    pub fn crawl(self) -> Result<Results> {
        let c = Arc::new(self);
        c.storage.save_config(&c.config).context("failed to save config")?;
        println!("Starting crawl with {} workers", c.config.workers);
        println!("Initial frontier size: {} URLs", c.frontier.size());
        c.print_feature_status();
        c.start_metrics_server();

        let stop_progress = Arc::new(AtomicBool::new(false));
        let progress = {
            let (c, stop) = (c.clone(), stop_progress.clone());
            std::thread::spawn(move || {
                let mut ticks = 0;
                while !stop.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(100));
                    ticks += 1;
                    if ticks % 50 == 0 {
                        c.report_progress();
                    }
                }
            })
        };

        while !c.shutdown.load(Ordering::SeqCst) {
            // Finish only when the queue is empty AND no worker is still fetching.
            if c.frontier.is_empty() && c.in_flight.load(Ordering::SeqCst) == 0 {
                std::thread::sleep(Duration::from_millis(200));
                if c.frontier.is_empty() && c.in_flight.load(Ordering::SeqCst) == 0 {
                    println!("\nFrontier exhausted, finishing...");
                    break;
                }
                continue;
            }
            if c.frontier.is_empty() {
                std::thread::sleep(Duration::from_millis(50));
                continue;
            }
            if c.config.max_pages > 0 {
                let done = c.processed.load(Ordering::SeqCst) + c.errors.load(Ordering::SeqCst);
                if done >= c.config.max_pages {
                    println!("\nMax pages limit reached ({}), finishing...", c.config.max_pages);
                    break;
                }
            }
            let Some(item) = c.frontier.next() else {
                std::thread::sleep(Duration::from_millis(50));
                continue;
            };
            c.sem.acquire();
            // Re-check the budget now that a worker slot is free (earlier workers may have finished
            // while we waited); the popped item stays pending in SQLite for resume.
            if c.config.max_pages > 0
                && c.processed.load(Ordering::SeqCst) + c.errors.load(Ordering::SeqCst) >= c.config.max_pages
            {
                c.sem.release();
                println!(
                    "
Max pages limit reached ({}), finishing...",
                    c.config.max_pages
                );
                break;
            }
            c.in_flight.fetch_add(1, Ordering::SeqCst);
            c.metrics.active_workers.store(c.in_flight.load(Ordering::SeqCst), Ordering::SeqCst);
            let worker = c.clone();
            std::thread::spawn(move || {
                worker.process_url_safely(item);
                worker.in_flight.fetch_sub(1, Ordering::SeqCst);
                worker.sem.release();
            });
        }
        while c.in_flight.load(Ordering::SeqCst) > 0 {
            std::thread::sleep(Duration::from_millis(10));
        }

        let results = Results {
            discovered: c.discovered.load(Ordering::SeqCst),
            processed: c.processed.load(Ordering::SeqCst),
            errors: c.errors.load(Ordering::SeqCst),
        };
        let panics = c.panics.load(Ordering::SeqCst);
        if panics > 0 {
            println!("\n[WARNING] Total panics recovered: {panics}");
        }
        c.print_final_stats(&results);
        let bloom_path = format!("{}/seen.bloom", c.config.data_dir);
        match c.frontier.save_bloom(&bloom_path) {
            Ok(()) => println!("[bloom] saved {bloom_path}"),
            Err(e) => println!("[bloom] save failed: {e}"),
        }
        stop_progress.store(true, Ordering::SeqCst);
        let _ = progress.join();
        c.close();
        Ok(results)
    }

    fn process_url_safely(&self, item: UrlItem) {
        let it = item.clone();
        if let Err(p) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.process_url(it))) {
            self.panics.fetch_add(1, Ordering::SeqCst);
            let msg = p
                .downcast_ref::<&str>()
                .map(|s| s.to_string())
                .or_else(|| p.downcast_ref::<String>().cloned())
                .unwrap_or_default();
            println!("\n[PANIC] URL: {}, Depth: {}\n[PANIC] Error: {msg}", item.url, item.depth);
            let result = PageResult {
                url: item.url,
                depth: item.depth,
                error: format!("panic during processing: {msg}"),
                ..Default::default()
            };
            let _ = self.storage.save_result(&result);
            self.errors.fetch_add(1, Ordering::SeqCst);
            self.frontier.mark_processed();
        }
    }

    fn fail(&self, mut result: PageResult, msg: String) {
        result.error = msg;
        self.save_result(&result);
        self.errors.fetch_add(1, Ordering::SeqCst);
    }

    fn process_url(&self, item: UrlItem) {
        let mut result =
            PageResult { url: item.url.clone(), depth: item.depth, crawled_at: Utc::now(), ..Default::default() };

        let mut persona: Option<Arc<Persona>> = None;
        if let Some(pool) = &self.persona_pool {
            let parsed = match url::Url::parse(&item.url) {
                Ok(u) => u,
                Err(e) => return self.fail(result, format!("invalid URL: {e}")),
            };
            let p = pool.get_or_create_persona(parsed.host_str().unwrap_or(""));
            std::thread::sleep(p.think_time()); // behavioural delay
            persona = Some(p);
        }

        let mut crawl_delay = Duration::ZERO;
        if !self.config.ignore_robots {
            let (allowed, delay) = self.robots_policy(&item.url);
            if !allowed {
                println!("[robots] skip {}: disallowed for {}", item.url, self.agent_token);
                return self.fail(result, "blocked by robots.txt".into());
            }
            crawl_delay = delay;
        }

        let max_retries = if self.config.max_retries <= 0 { 3 } else { self.config.max_retries };
        let host = frontier::host_of(&item.url).unwrap_or_default();

        // Per-host politeness: concurrency cap + Crawl-Delay spacing.
        let Some(_permit) = self.hosts.acquire(&self.shutdown, &host, crawl_delay) else {
            return self.fail(result, "cancelled: context canceled".into());
        };

        let mut last: Result<reqwest::blocking::Response> = Err(anyhow!("no attempt made"));
        for attempt in 0..=max_retries {
            let (in_backoff, d) = self.retry.is_in_backoff(&host);
            if in_backoff && attempt > 0 {
                std::thread::sleep(d);
            }
            last = self.make_request(&item.url, persona.as_deref());
            match &last {
                Ok(resp) => {
                    let status = resp.status().as_u16();
                    if status == 200 {
                        self.retry.record_success(&host);
                        break;
                    }
                    if self.retry.should_retry(status, false) {
                        self.retry.record_failure(&host, status);
                        self.metrics.retries.fetch_add(1, Ordering::SeqCst);
                        if attempt < max_retries {
                            std::thread::sleep(self.retry.get_backoff(&host, attempt as u32));
                            continue;
                        }
                    }
                    break;
                }
                Err(_) => {
                    self.retry.record_failure(&host, 0);
                    self.metrics.retries.fetch_add(1, Ordering::SeqCst);
                    if attempt < max_retries {
                        std::thread::sleep(self.retry.get_backoff(&host, attempt as u32));
                        continue;
                    }
                    break;
                }
            }
        }

        let mut resp = match last {
            Ok(r) => r,
            Err(e) => return self.fail(result, format!("request failed: {e:#}")),
        };
        result.status_code = resp.status().as_u16() as i64;
        if result.status_code != 200 {
            return self.fail(result.clone(), format!("non-200 status: {}", result.status_code));
        }
        let mut body = Vec::new();
        if let Err(e) = resp.by_ref().take(MAX_PAGE_BODY + 1).read_to_end(&mut body) {
            return self.fail(result, format!("body read failed: {e}"));
        }
        if body.len() as u64 > MAX_PAGE_BODY {
            return self.fail(result, format!("body read failed: body exceeds {MAX_PAGE_BODY} bytes"));
        }
        result.content_length = body.len() as i64;
        result.content_hash = hex::encode(Sha256::digest(&body));
        let mut html = String::from_utf8_lossy(&body).into_owned();

        if let Some(r) = &self.renderer
            && renderer::should_render(&html)
        {
            let timeout = persona.as_ref().map(|p| p.page_load_timeout()).unwrap_or(Duration::from_secs(30));
            if let Ok(rendered) = r.render(&item.url, timeout) {
                result.content_length = rendered.len() as i64;
                html = rendered;
            }
        }

        let links: Vec<String> = if let Some(nav) = &self.navigator {
            let weighted = nav.extract_weighted_links(&html, &item.url);
            nav.filter_visible_links(&weighted)
                .into_iter()
                .filter(|l| {
                    persona.as_ref().is_none_or(|p| p.should_follow_link(l.weight))
                        && self.should_crawl(&l.url, &item.url)
                })
                .map(|l| l.url)
                .collect()
        } else {
            let (links, title) = parser::extract_links(&html, &item.url);
            result.title = title;
            links
        };

        result.link_count = links.len() as i64;
        if let Some(db) = &self.sqlite
            && !links.is_empty()
        {
            let edges: Vec<Link> =
                links.iter().map(|l| Link { target_url: l.clone(), anchor_text: String::new() }).collect();
            if let Err(e) = db.save_links(&item.url, &edges) {
                println!("[sqlite] save links for {}: {e}", item.url);
            }
        }

        for link in &links {
            let next_depth = item.depth + 1;
            if next_depth > self.config.max_depth {
                continue;
            }
            if self.should_crawl(link, &item.url)
                && self.enqueue(UrlItem { url: link.clone(), depth: next_depth, parent_url: item.url.clone() })
            {
                self.discovered.fetch_add(1, Ordering::SeqCst);
            }
        }

        let status = result.status_code;
        self.save_result(&result);
        self.frontier.mark_processed();
        self.processed.fetch_add(1, Ordering::SeqCst);
        self.metrics.pages_fetched.fetch_add(1, Ordering::SeqCst);
        self.metrics.observe_status(status);
    }

    fn make_request(&self, url: &str, persona: Option<&Persona>) -> Result<reqwest::blocking::Response> {
        use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
        let mut headers = HeaderMap::new();
        let mut set = |k: &str, v: &str| {
            if let (Ok(k), Ok(v)) = (HeaderName::from_bytes(k.as_bytes()), HeaderValue::from_str(v)) {
                headers.insert(k, v); // insert replaces any earlier value
            }
        };
        if let Some(p) = persona {
            for (k, v) in p.request_headers() {
                set(k, v);
            }
        } else if let Some(hr) = &self.header_rotator {
            for (k, v) in hr.headers() {
                set(&k, &v);
            }
        } else {
            set("User-Agent", DEFAULT_USER_AGENT);
        }
        // An explicitly configured UA always wins so the identity matches the robots.txt group.
        if !self.config.user_agent.is_empty() {
            set("User-Agent", &self.config.user_agent);
        }
        Ok(self.client.get(url).headers(headers).send()?)
    }

    fn save_result(&self, result: &PageResult) {
        let _ = self.storage.save_result(result);
        if let Some(db) = &self.sqlite {
            if let Err(e) = db.save_page(result) {
                println!("[sqlite] save page {}: {e}", result.url);
            } else if let Err(e) = db.mark_done(&result.url) {
                println!("[sqlite] mark done {}: {e}", result.url);
            }
        }
    }

    /// Same registrable-scope rule as the Go original: http(s) only, and (unless
    /// `crawl_external_links`) the same host or a proper subdomain of the base host.
    pub fn should_crawl(&self, link: &str, base_url: &str) -> bool {
        should_crawl(self.config.crawl_external_links, link, base_url)
    }

    fn robots_policy(&self, url_str: &str) -> (bool, Duration) {
        let Ok(u) = url::Url::parse(url_str) else { return (false, Duration::ZERO) };
        let robots_url = format!("{}://{}/robots.txt", u.scheme(), frontier::host_of(url_str).unwrap_or_default());
        let cached = self.robots_cache.lock().unwrap().get(&robots_url).cloned();
        let robots = match cached {
            Some(r) => r,
            None => {
                let r = Arc::new(self.fetch_robots(&robots_url));
                self.robots_cache.lock().unwrap().insert(robots_url, r.clone());
                r
            }
        };
        let Some(group) = robots.find_group(&self.agent_token) else { return (true, Duration::ZERO) };
        let mut path = u.path().to_string();
        if let Some(q) = u.query().filter(|q| !q.is_empty()) {
            path.push('?');
            path.push_str(q);
        }
        (group.test(&path), group.crawl_delay)
    }

    fn fetch_robots(&self, robots_url: &str) -> Robots {
        let ua = if self.config.user_agent.is_empty() { DEFAULT_USER_AGENT } else { self.config.user_agent.as_str() };
        let Ok(resp) = self.client.get(robots_url).header("User-Agent", ua).send() else { return Robots::allow_all() };
        let status = resp.status().as_u16();
        let mut body = Vec::new();
        if resp.take(512 * 1024).read_to_end(&mut body).is_err() {
            return Robots::allow_all();
        }
        Robots::from_status_and_bytes(status, &body)
    }

    fn run_seeding(&self) -> Result<()> {
        if self.config.seeding_strategy == "none" {
            return Ok(());
        }
        let strategies: Vec<&str> = if self.config.seeding_strategy == "all" {
            vec!["sitemap", "ct", "commoncrawl"]
        } else {
            self.config.seeding_strategy.split(',').collect()
        };
        for strategy in strategies {
            println!("Running seeding strategy: {strategy}");
            let urls = match strategy {
                "sitemap" => seeding::discover_from_sitemap(&self.config.start_url, &self.client),
                "ct" => seeding::discover_from_certificate_transparency(&self.config.start_url, &self.client),
                "commoncrawl" => seeding::discover_from_common_crawl(&self.config.start_url, &self.client),
                _ => {
                    println!("Unknown seeding strategy: {strategy}");
                    continue;
                }
            };
            match urls {
                Err(e) => println!("Seeding strategy {strategy} failed: {e}"),
                Ok(urls) => {
                    let added = urls.into_iter().filter(|u| self.enqueue(UrlItem::new(u.clone(), 0))).count();
                    println!("Added {added} URLs from {strategy}");
                }
            }
        }
        Ok(())
    }

    fn print_feature_status(&self) {
        println!("\n=== Enabled Features ===");
        if let Some(p) = &self.persona_pool {
            println!("[+] Persona management");
            println!("  Max personas: {}", p.stats().2);
        }
        if self.navigator.is_some() {
            println!("[+] Weighted navigation");
        }
        if self.renderer.is_some() {
            println!("[+] JavaScript rendering");
        }
        if self.sqlite.is_some() {
            println!("[+] SQLite storage");
        }
        if self.header_rotator.is_some() {
            println!("[+] Header rotation");
        }
        println!("[+] Intelligent retry");
        println!("========================");
    }

    fn report_progress(&self) {
        print!(
            "\r[Progress] Discovered: {} | Processed: {} | Errors: {} | Pending: {}",
            self.discovered.load(Ordering::SeqCst),
            self.processed.load(Ordering::SeqCst),
            self.errors.load(Ordering::SeqCst),
            self.frontier.size()
        );
        if let Some(p) = &self.persona_pool {
            let (total, active, _) = p.stats();
            print!(" | Personas: {active}/{total}");
        }
    }

    fn print_final_stats(&self, r: &Results) {
        println!("\n\n=== Final Statistics ===");
        println!("Total discovered: {}", r.discovered);
        println!("Total processed:  {}", r.processed);
        println!("Total errors:     {}", r.errors);
        if r.processed > 0 {
            let total = r.processed + r.errors;
            println!("Success rate:     {:.1}%", r.processed as f64 / total as f64 * 100.0);
        }
        if let Some(p) = &self.persona_pool {
            let (total, active, _) = p.stats();
            println!("\n--- Persona Statistics ---");
            println!("Total personas created: {total}");
            println!("Active personas:        {active}");
        }
        if let Some(db) = &self.sqlite
            && let Ok((total, ok, failed)) = db.stats()
        {
            println!("\n--- Database Statistics ---");
            println!("Total pages in DB:       {total}");
            println!("Successful pages in DB:  {ok}");
            println!("Failed pages in DB:      {failed}");
        }
        println!("========================");
    }

    fn start_metrics_server(self: &Arc<Self>) {
        if self.config.metrics_addr.is_empty() {
            return;
        }
        let mut addr = self.config.metrics_addr.clone();
        if addr.starts_with(':') {
            addr = format!("0.0.0.0{addr}");
        }
        let c = self.clone();
        std::thread::spawn(move || {
            let server = match tiny_http::Server::http(&addr) {
                Ok(s) => s,
                Err(e) => {
                    println!("[metrics] server stopped: {e}");
                    return;
                }
            };
            println!("[metrics] serving Prometheus text on http://{addr}/metrics");
            for req in server.incoming_requests() {
                if req.url() == "/metrics" {
                    c.metrics.frontier_size.store(c.frontier.size() as i64, Ordering::SeqCst);
                    let header = tiny_http::Header::from_bytes(
                        &b"Content-Type"[..],
                        &b"text/plain; version=0.0.4; charset=utf-8"[..],
                    )
                    .unwrap();
                    let _ = req.respond(tiny_http::Response::from_string(c.metrics.render()).with_header(header));
                } else {
                    let _ = req.respond(tiny_http::Response::from_string("404 page not found\n").with_status_code(404));
                }
            }
        });
    }

    pub fn close(&self) {
        self.shutdown.store(true, Ordering::SeqCst);
        if let Some(r) = &self.renderer {
            let s = r.stats();
            println!(
                "JS renders: {} (failures {}), Chrome launches {}, idle shutdowns {}",
                s.renders, s.failures, s.browser_start, s.idle_stops
            );
            r.close();
        }
        let _ = self.storage.close();
    }
}

pub fn should_crawl(crawl_external: bool, link: &str, base_url: &str) -> bool {
    let Ok(l) = url::Url::parse(link) else { return false };
    if l.scheme() != "http" && l.scheme() != "https" {
        return false;
    }
    if crawl_external {
        return true;
    }
    let Ok(b) = url::Url::parse(base_url) else { return false };
    let lh = l.host_str().unwrap_or("").to_lowercase();
    let bh = b.host_str().unwrap_or("").to_lowercase();
    lh == bh || lh.ends_with(&format!(".{bh}"))
}

#[cfg(test)]
mod tests;
