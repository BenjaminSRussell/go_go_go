use super::*;
use std::sync::Arc;

type Handler = dyn Fn(&str) -> (u16, String) + Send + Sync;

/// Tiny HTTP test server; `handler(path)` -> (status, body). Records the User-Agent of each request.
struct TestServer {
    base: String,
    server: Arc<tiny_http::Server>,
    handle: Option<std::thread::JoinHandle<()>>,
    hits: Arc<Mutex<Vec<(String, std::time::Instant, String)>>>,
}

impl TestServer {
    fn start(handler: Box<Handler>) -> Self {
        let server = Arc::new(tiny_http::Server::http("127.0.0.1:0").unwrap());
        let base = format!("http://{}", server.server_addr().to_ip().unwrap());
        let hits = Arc::new(Mutex::new(Vec::new()));
        let (s2, h2) = (server.clone(), hits.clone());
        let handle = std::thread::spawn(move || {
            for req in s2.incoming_requests() {
                let path = req.url().to_string();
                let ua = req
                    .headers()
                    .iter()
                    .find(|h| h.field.equiv("User-Agent"))
                    .map(|h| h.value.to_string())
                    .unwrap_or_default();
                h2.lock().unwrap().push((path.clone(), std::time::Instant::now(), ua));
                let (code, body) = handler(&path);
                let ct = tiny_http::Header::from_bytes(&b"Content-Type"[..], &b"text/html"[..]).unwrap();
                let _ = req.respond(tiny_http::Response::from_string(body).with_status_code(code).with_header(ct));
            }
        });
        Self { base, server, handle: Some(handle), hits }
    }
    fn hits_for(&self, path: &str) -> usize {
        self.hits.lock().unwrap().iter().filter(|(p, _, _)| p == path).count()
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.server.unblock();
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn cfg(start: &str, dir: &std::path::Path) -> Config {
    Config {
        start_url: start.into(),
        workers: 1,
        timeout: Duration::from_secs(5),
        data_dir: dir.to_string_lossy().into(),
        seeding_strategy: "none".into(),
        ..Default::default()
    }
}

#[test]
fn new_crawler() {
    let d = tempfile::tempdir().unwrap();
    let c = Crawler::new(Config { seeding_strategy: "none".into(), ..cfg("http://example.com", d.path()) }).unwrap();
    assert_eq!(c.frontier_size(), 1);
    assert!(Crawler::new(Config { start_url: String::new(), ..cfg("", d.path()) }).is_err());
}

#[test]
fn should_crawl_host_scope() {
    for (link, base, want) in [
        ("https://example.com/a", "https://example.com/", true),
        ("https://www.example.com/a", "https://example.com/", true),
        ("https://notexample.com/a", "https://example.com/", false),
        ("https://evil-example.com/a", "https://example.com/", false),
        ("https://example.com.evil/a", "https://example.com/", false),
        ("https://other.com/a", "https://example.com/", false),
        ("ftp://example.com/a", "https://example.com/", false),
        ("/relative", "https://example.com/", false),
    ] {
        assert_eq!(should_crawl(false, link, base), want, "{link} vs {base}");
    }
    assert!(should_crawl(true, "https://other.com/a", "https://example.com/"));
    assert!(!should_crawl(true, "mailto:a@b.c", "https://example.com/"));
}

#[test]
fn frontier_exhausted_requires_zero_in_flight() {
    let f = Frontier::with_bloom(1000, 0.01);
    let in_flight = AtomicI64::new(0);
    assert!(f.is_empty() && in_flight.load(Ordering::SeqCst) == 0);
    in_flight.store(1, Ordering::SeqCst);
    assert!(!(f.is_empty() && in_flight.load(Ordering::SeqCst) == 0));
}

#[test]
fn resume_empty_frontier_reports_zero_size() {
    let d = tempfile::tempdir().unwrap();
    let store = Storage::new(d.path()).unwrap();
    store.save_config(&cfg("https://example.com", d.path())).unwrap();
    store.close().unwrap();
    let c = Crawler::resume(&d.path().to_string_lossy()).unwrap();
    assert_eq!(c.frontier_size(), 0);
}

#[test]
fn resume_without_config_errors() {
    let d = tempfile::tempdir().unwrap();
    assert!(Crawler::resume(&d.path().to_string_lossy()).is_err());
}

#[test]
fn success_rate_formula() {
    let (processed, errors) = (8.0f64, 2.0f64);
    assert_eq!(processed / (processed + errors) * 100.0, 80.0);
}

#[test]
fn config_validation() {
    let ok = Config {
        start_url: "u".into(),
        workers: 4,
        timeout: Duration::from_secs(1),
        data_dir: "d".into(),
        ..Default::default()
    };
    assert!(validate_config(&ok).is_ok());
    let bad = |f: &dyn Fn(&mut Config), needle: &str| {
        let mut c = ok.clone();
        f(&mut c);
        let e = validate_config(&c).unwrap_err().to_string();
        assert!(e.contains(needle), "{e} should contain {needle}");
    };
    bad(&|c| c.start_url.clear(), "start URL is required");
    bad(&|c| c.workers = 0, "workers must be positive, got 0");
    bad(&|c| c.workers = 1001, "workers too high (max 1000), got 1001");
    bad(&|c| c.timeout = Duration::ZERO, "timeout must be positive, got 0s");
    bad(&|c| c.data_dir.clear(), "data directory is required");
    bad(
        &|c| {
            c.enable_personas = true;
            c.max_personas = 1001
        },
        "max personas too high (max 1000), got 1001",
    );
    bad(&|c| c.max_retries = -1, "max retries cannot be negative, got -1");
    bad(&|c| c.max_retries = 11, "max retries too high (max 10), got 11");
    bad(&|c| c.max_depth = -1, "max depth cannot be negative, got -1");
    bad(&|c| c.max_pages = -1, "max pages cannot be negative, got -1");
}

#[test]
fn go_duration_strings() {
    assert_eq!(go_duration_string(Duration::from_secs(60)), "1m0s");
    assert_eq!(go_duration_string(Duration::from_secs(30 * 60)), "30m0s");
    assert_eq!(go_duration_string(Duration::from_secs(90)), "1m30s");
    assert_eq!(go_duration_string(Duration::from_secs(3661)), "1h1m1s");
    assert_eq!(go_duration_string(Duration::from_millis(1500)), "1.5s");
    assert_eq!(go_duration_string(Duration::ZERO), "0s");
}

#[test]
fn crawl_honors_robots_disallow_and_crawl_delay() {
    let delay = Duration::from_millis(200);
    let srv = TestServer::start(Box::new(|p| {
        match p {
        "/robots.txt" => (200, "User-agent: PoliteTestBot\nDisallow: /private\nCrawl-delay: 0.2\n\nUser-agent: *\nDisallow: /\n".into()),
        "/" => (200, r#"<html><body><a href="/a">a</a><a href="/b">b</a><a href="/c">c</a><a href="/private">p</a></body></html>"#.into()),
        _ => (200, "<html><body>leaf</body></html>".into()),
    }
    }));
    let d = tempfile::tempdir().unwrap();
    let c = Crawler::new(Config {
        workers: 8,
        max_depth: 1,
        user_agent: "PoliteTestBot/0.1".into(),
        per_host_concurrency: 8,
        ..cfg(&format!("{}/", srv.base), d.path())
    })
    .unwrap();
    c.crawl().unwrap();
    assert_eq!(srv.hits_for("/private"), 0, "/private fetched despite Disallow");
    let hits = srv.hits.lock().unwrap();
    let mut pages: Vec<_> = hits.iter().filter(|(p, _, _)| p != "/robots.txt").collect();
    assert_eq!(pages.len(), 4);
    assert!(pages.iter().all(|(_, _, ua)| ua == "PoliteTestBot/0.1"), "UA must be the configured one");
    pages.sort_by_key(|(_, t, _)| *t);
    // Timestamps are taken in the handler after wake-up; check the overall span, not each gap (CI jitter).
    let span = pages.last().unwrap().1 - pages[0].1;
    assert!(span >= delay * 3 - Duration::from_millis(40), "span {span:?}");
}

#[test]
fn sqlite_crawl_resume_skips_completed() {
    let srv = TestServer::start(Box::new(|p| {
        match p {
        "/" => (200, r#"<html><head><title>home</title></head><body><a href="/a">a</a><a href="/b">b</a><a href="/c">c</a></body></html>"#.into()),
        p => (200, format!("<html><body>leaf {p}</body></html>")),
    }
    }));
    let d = tempfile::tempdir().unwrap();
    let dir = d.path().to_string_lossy().to_string();
    let c = Crawler::new(Config {
        ignore_robots: true,
        max_depth: 2,
        max_pages: 2,
        enable_sqlite: true,
        ..cfg(&format!("{}/", srv.base), d.path())
    })
    .unwrap();
    c.crawl().unwrap();
    {
        let db = SqliteStorage::new(d.path().join("crawl.db")).unwrap();
        assert_eq!(db.completed_urls().unwrap().len(), 2);
        assert_eq!(db.load_pending().unwrap().len(), 2);
        assert_eq!(db.all_links().unwrap().len(), 3);
    }
    let r = Crawler::resume(&dir).unwrap();
    assert_eq!(r.frontier_size(), 2);
    let res = r.crawl().unwrap();
    assert_eq!(res.errors, 0);
    for p in ["/", "/a", "/b", "/c"] {
        assert_eq!(srv.hits_for(p), 1, "{p} fetched {} times, want exactly 1", srv.hits_for(p));
    }
    let db = SqliteStorage::new(d.path().join("crawl.db")).unwrap();
    let pages = db.query_pages(None, None).unwrap();
    assert_eq!(pages.len(), 4);
    assert!(pages.iter().all(|p| p.content_hash.len() == 64), "content_hash must be sha256 hex");
}

#[test]
fn crawl_records_errors_and_respects_depth_and_scope() {
    let srv = TestServer::start(Box::new(|p| {
        match p {
        "/" => (200, r#"<a href="/ok">ok</a><a href="/missing">m</a><a href="https://external.invalid/x">e</a><a href="mailto:x@y.z">mail</a>"#.into()),
        "/ok" => (200, r#"<a href="/deep">deep</a>"#.into()),
        "/deep" => (200, "deep".into()),
        _ => (404, "nope".into()),
    }
    }));
    let d = tempfile::tempdir().unwrap();
    let c = Crawler::new(Config {
        ignore_robots: true,
        max_depth: 1,
        workers: 4,
        ..cfg(&format!("{}/", srv.base), d.path())
    })
    .unwrap();
    let r = c.crawl().unwrap();
    assert_eq!((r.processed, r.errors, r.discovered), (2, 1, 2));
    assert_eq!(srv.hits_for("/deep"), 0, "beyond max-depth");
    let results = Storage::new(d.path()).unwrap().load_results().unwrap();
    let missing = results.iter().find(|r| r.url.ends_with("/missing")).unwrap();
    assert_eq!((missing.status_code, missing.error.as_str()), (404, "non-200 status: 404"));
    assert!(d.path().join("seen.bloom").exists() && d.path().join("config.json").exists());
}

#[test]
fn robots_5xx_disallows_and_404_allows() {
    let srv =
        TestServer::start(Box::new(|p| if p == "/robots.txt" { (503, String::new()) } else { (200, "x".into()) }));
    let d = tempfile::tempdir().unwrap();
    let c = Crawler::new(cfg(&format!("{}/", srv.base), d.path())).unwrap();
    let r = c.crawl().unwrap();
    assert_eq!((r.processed, r.errors), (0, 1));
    let srv2 =
        TestServer::start(Box::new(|p| if p == "/robots.txt" { (404, String::new()) } else { (200, "x".into()) }));
    let d2 = tempfile::tempdir().unwrap();
    let r2 = Crawler::new(cfg(&format!("{}/", srv2.base), d2.path())).unwrap().crawl().unwrap();
    assert_eq!((r2.processed, r2.errors), (1, 0));
}

#[test]
fn retries_5xx_then_gives_up_without_deadlock() {
    let srv = TestServer::start(Box::new(|_| (503, String::new())));
    let d = tempfile::tempdir().unwrap();
    let mut c =
        Crawler::new(Config { ignore_robots: true, max_retries: 1, ..cfg(&format!("{}/", srv.base), d.path()) })
            .unwrap();
    c.retry = RetryHandler::new(RetryConfig {
        max_retries: 1,
        initial_backoff: Duration::from_millis(10),
        max_backoff: Duration::from_millis(20),
        backoff_factor: 2.0,
    });
    let r = c.crawl().unwrap();
    assert_eq!(r.errors, 1);
    assert_eq!(srv.hits_for("/"), 2, "initial attempt + 1 retry");
}

#[test]
fn metrics_endpoint_serves_prometheus_text() {
    let srv = TestServer::start(Box::new(|_| (200, "<html><body>x</body></html>".into())));
    let d = tempfile::tempdir().unwrap();
    let port = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let c = Crawler::new(Config {
        ignore_robots: true,
        metrics_addr: format!("127.0.0.1:{port}"),
        ..cfg(&format!("{}/", srv.base), d.path())
    })
    .unwrap();
    let h = std::thread::spawn(move || c.crawl().unwrap());
    let mut body = String::new();
    for _ in 0..100 {
        std::thread::sleep(Duration::from_millis(50));
        if let Ok(r) = reqwest::blocking::get(format!("http://127.0.0.1:{port}/metrics")) {
            body = r.text().unwrap_or_default();
            break;
        }
    }
    h.join().unwrap();
    assert!(body.contains("# TYPE gogogo_pages_fetched_total counter"), "{body}");
}

#[test]
fn page_body_over_the_cap_is_an_error_not_buffered_whole() {
    // one byte over the 10 MiB page-body cap
    let big = "a".repeat(10 * 1024 * 1024 + 1);
    let srv = TestServer::start(Box::new(move |_| (200, big.clone())));
    let d = tempfile::tempdir().unwrap();
    let c = Crawler::new(Config { ignore_robots: true, ..cfg(&format!("{}/", srv.base), d.path()) }).unwrap();
    let r = c.crawl().unwrap();
    assert_eq!((r.processed, r.errors), (0, 1));
    let results = Storage::new(d.path()).unwrap().load_results().unwrap();
    let page = results.iter().find(|r| r.url.ends_with('/')).unwrap();
    assert_eq!(page.error, "body read failed: body exceeds 10485760 bytes");
}
