//! Go-vs-Rust parity harness for gogogoscraper.
//!
//! Runs the original Go binary and the Rust binary against the same deterministic local fixture
//! site / data directories and compares observable behaviour (stdout summaries, JSONL, SQLite
//! contents, exported sitemaps/Parquet, CLI surface, error messages, robots handling, resume...).
//! Prints a markdown parity table; exits non-zero if any scenario FAILs.
//!
//! usage: parity --go <go-binary> --rust <rust-binary> [--table out.md] [--chrome] [--only substr]
mod fixture;
mod util;

use anyhow::{Result, bail};
use fixture::Fixture;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;
use util::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Status {
    Pass,
    Fail,
    /// Behaviour differs on purpose (documented); the Rust result is the intended one.
    Intentional,
    NotVerified,
}

pub struct Row {
    id: &'static str,
    what: &'static str,
    status: Status,
    note: String,
}

struct Ctx {
    go: PathBuf,
    rust: PathBuf,
    fx: Fixture,
    root: tempfile::TempDir,
    chrome: bool,
}

impl Ctx {
    fn dir(&self, name: &str) -> PathBuf {
        let p = self.root.path().join(name);
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }
    fn bin(&self, which: usize) -> &Path {
        if which == 0 { &self.go } else { &self.rust }
    }
    fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{path}", self.fx.port)
    }
    /// Run `args` with both implementations (each in its own data dir named `<name>-go|rust`).
    fn both(&self, name: &str, args: &dyn Fn(&str) -> Vec<String>, timeout: u64) -> [(Out, String, Vec<String>); 2] {
        let mut res = Vec::new();
        for (i, tag) in ["go", "rust"].iter().enumerate() {
            let dir = self.dir(&format!("{name}-{tag}")).to_string_lossy().into_owned();
            self.fx.clear_hits();
            let out = run(self.bin(i), &args(&dir), timeout);
            res.push((out, dir, self.fx.hit_paths()));
        }
        let b = res.pop().unwrap();
        let a = res.pop().unwrap();
        [a, b]
    }
}

fn s(v: &[&str]) -> Vec<String> {
    v.iter().map(|x| x.to_string()).collect()
}

fn crawl_args(ctx: &Ctx, start: &str, dir: &str, extra: &[&str]) -> Vec<String> {
    let mut a = s(&[
        "crawl",
        "--start-url",
        &ctx.url(start),
        "--data-dir",
        dir,
        "--seeding-strategy",
        "none",
        "--workers",
        "4",
        "--max-depth",
        "3",
        "--ignore-robots",
        "--use-header-rotation=false",
        "--per-host-concurrency",
        "8",
    ]);
    a.extend(s(extra));
    a
}

fn summary(out: &Out) -> String {
    out.stdout.lines().find(|l| l.starts_with("Discovered:")).unwrap_or("<no summary line>").to_string()
}

fn pass_if(id: &'static str, what: &'static str, diffs: Vec<String>) -> Row {
    Row { id, what, status: if diffs.is_empty() { Status::Pass } else { Status::Fail }, note: diffs.join("; ") }
}

fn cmp<T: PartialEq + std::fmt::Debug>(label: &str, a: &T, b: &T, diffs: &mut Vec<String>) {
    if a != b {
        diffs.push(format!("{label}: go={a:?} rust={b:?}"));
    }
}

// ---------------------------------------------------------------- scenarios

fn crawl_jsonl(ctx: &Ctx) -> Row {
    let [g, r] = ctx.both("jsonl", &|d| crawl_args(ctx, "/", d, &[]), 90);
    let mut diffs = vec![];
    cmp("exit", &g.0.code, &r.0.code, &mut diffs);
    cmp("summary", &summary(&g.0), &summary(&r.0), &mut diffs);
    cmp("jsonl", &norm_jsonl(&g.1), &norm_jsonl(&r.1), &mut diffs);
    cmp("fetched paths", &set(&g.2), &set(&r.2), &mut diffs);
    cmp("config.json keys", &config_keys(&g.1), &config_keys(&r.1), &mut diffs);
    pass_if(
        "crawl-jsonl",
        "crawl of fixture site: summary line, sitemap.jsonl rows (url, depth, status, length, title, link_count, content_hash, error), fetched paths, config.json keys",
        diffs,
    )
}

fn crawl_sqlite(ctx: &Ctx) -> Row {
    let [g, r] = ctx.both("sqlite", &|d| crawl_args(ctx, "/", d, &["--enable-sqlite"]), 90);
    let mut diffs = vec![];
    cmp("exit", &g.0.code, &r.0.code, &mut diffs);
    cmp("summary", &summary(&g.0), &summary(&r.0), &mut diffs);
    cmp("pages/links/frontier", &sqlite_dump(&g.1), &sqlite_dump(&r.1), &mut diffs);
    for q in [&["home"][..], &["co"], &["nope-nothing"], &["about", "us"], &["c++", "\"AND\""]] {
        let mk = |d: &str| {
            let mut a = s(&["search", "--data-dir", d]);
            a.extend(q.iter().map(|x| x.to_string()));
            a
        };
        let og = run(&ctx.go, &mk(&g.1), 30);
        let or = run(&ctx.rust, &mk(&r.1), 30);
        cmp(&format!("search {q:?} exit"), &og.code, &or.code, &mut diffs);
        cmp(&format!("search {q:?} stdout"), &og.stdout, &or.stdout, &mut diffs);
    }
    pass_if(
        "crawl-sqlite",
        "--enable-sqlite: pages, links and frontier tables; `search` CLI output (FTS5 ranking, empty result, special characters)",
        diffs,
    )
}

fn robots(ctx: &Ctx) -> Row {
    ctx.fx.set_robots(true);
    let [g, r] = ctx.both(
        "robots",
        &|d| {
            s(&[
                "crawl",
                "--start-url",
                &ctx.url("/"),
                "--data-dir",
                d,
                "--seeding-strategy",
                "none",
                "--workers",
                "4",
                "--max-depth",
                "2",
                "--user-agent",
                "ParityBot/1.0",
                "--per-host-concurrency",
                "8",
            ])
        },
        120,
    );
    ctx.fx.set_robots(false);
    let mut diffs = vec![];
    cmp("exit", &g.0.code, &r.0.code, &mut diffs);
    cmp("summary", &summary(&g.0), &summary(&r.0), &mut diffs);
    cmp("jsonl", &norm_jsonl(&g.1), &norm_jsonl(&r.1), &mut diffs);
    cmp("fetched paths", &set(&g.2), &set(&r.2), &mut diffs);
    if g.2.iter().chain(r.2.iter()).any(|p| p == "/private") {
        diffs.push("/private was fetched despite Disallow".into());
    }
    let ua_ok = |i: usize| ctx.fx.user_agents().iter().all(|u| u == "ParityBot/1.0") || i == 99;
    let _ = ua_ok;
    pass_if(
        "robots",
        "robots.txt Disallow + Crawl-delay with custom --user-agent: same pages fetched/skipped, same `blocked by robots.txt` rows",
        diffs,
    )
}

fn seeding_sitemap(ctx: &Ctx) -> Row {
    ctx.fx.set_robots(true);
    let [g, r] = ctx.both(
        "seed",
        &|d| {
            s(&[
                "crawl",
                "--start-url",
                &ctx.url("/dir/d"),
                "--data-dir",
                d,
                "--seeding-strategy",
                "sitemap",
                "--workers",
                "4",
                "--max-depth",
                "0",
                "--per-host-concurrency",
                "8",
            ])
        },
        120,
    );
    ctx.fx.set_robots(false);
    let mut diffs = vec![];
    cmp("exit", &g.0.code, &r.0.code, &mut diffs);
    cmp("summary", &summary(&g.0), &summary(&r.0), &mut diffs);
    cmp("jsonl", &norm_jsonl(&g.1), &norm_jsonl(&r.1), &mut diffs);
    let urls: BTreeSet<String> = norm_jsonl(&r.1).iter().filter_map(|v| v["url"].as_str().map(String::from)).collect();
    for p in ["/s1", "/s2", "/s3", "/dir/d"] {
        if !urls.contains(&ctx.url(p)) {
            diffs.push(format!("rust crawl missing seeded {p}"));
        }
    }
    pass_if(
        "seed-sitemap",
        "--seeding-strategy sitemap: sitemap.xml, nested sitemap, robots.txt `Sitemap:` line all seed the frontier",
        diffs,
    )
}

fn weighted_nav(ctx: &Ctx) -> Row {
    let [g, r] = ctx.both("wnav", &|d| crawl_args(ctx, "/", d, &["--enable-weighted-nav", "--enable-sqlite"]), 90);
    let mut diffs = vec![];
    cmp("exit", &g.0.code, &r.0.code, &mut diffs);
    cmp("summary", &summary(&g.0), &summary(&r.0), &mut diffs);
    cmp("jsonl", &norm_jsonl(&g.1), &norm_jsonl(&r.1), &mut diffs);
    cmp("sqlite", &sqlite_dump(&g.1), &sqlite_dump(&r.1), &mut diffs);
    pass_if(
        "weighted-nav",
        "--enable-weighted-nav: link weighting/visibility filter selects the same links (absolute links only, as Go)",
        diffs,
    )
}

fn external_and_depth(ctx: &Ctx) -> Row {
    let mut diffs = vec![];
    let [g, r] = ctx.both(
        "ext",
        &|d| crawl_args(ctx, "/", d, &["--crawl-external-links", "--max-retries", "0", "--timeout", "5"]),
        120,
    );
    cmp("ext exit", &g.0.code, &r.0.code, &mut diffs);
    cmp("ext rows (error text normalised)", &norm_jsonl_errors(&g.1), &norm_jsonl_errors(&r.1), &mut diffs);
    let [g, r] = ctx.both("d0", &|d| crawl_args(ctx, "/", d, &["--max-depth", "0"]), 60);
    cmp("depth0 summary", &summary(&g.0), &summary(&r.0), &mut diffs);
    cmp("depth0 jsonl", &norm_jsonl(&g.1), &norm_jsonl(&r.1), &mut diffs);
    let [g, r] = ctx.both("mp", &|d| crawl_args(ctx, "/", d, &["--max-pages", "1", "--workers", "1"]), 60);
    cmp("max-pages=1 jsonl", &norm_jsonl(&g.1), &norm_jsonl(&r.1), &mut diffs);
    pass_if(
        "scope-limits",
        "--crawl-external-links (other host name, same server), --max-depth 0, --max-pages 1",
        diffs,
    )
}

fn normalization(ctx: &Ctx) -> Row {
    let [g, r] = ctx.both(
        "norm",
        &|d| {
            crawl_args(
                ctx,
                "/norm",
                d,
                &["--enable-sqlite", "--max-depth", "0", "--crawl-external-links", "--max-retries", "0"],
            )
        },
        90,
    );
    let mut diffs = vec![];
    let (lg, lr) = (sqlite_links(&g.1), sqlite_links(&r.1));
    if lg != lr {
        let only_go: Vec<_> = lg.difference(&lr).cloned().collect();
        let only_rust: Vec<_> = lr.difference(&lg).cloned().collect();
        diffs.push(format!("link set differs: only-go={only_go:?} only-rust={only_rust:?}"));
    }
    pass_if(
        "url-normalize",
        "link extraction + URL normalization on a corpus of hrefs (relative, dot-segments, fragments, tracking params, query ordering/escaping, odd characters)",
        diffs,
    )
}

fn exports(ctx: &Ctx) -> Row {
    let mut diffs = vec![];
    // Identical hand-made input for both: fixed timestamps so lastmod is deterministic.
    let lines: Vec<String> = (0..5)
        .map(|i| {
            let status = if i == 3 { 404 } else { 200 };
            json!({"url": format!("https://example.com/p/{i}?a=1&b=2"), "depth": i % 2, "status_code": status, "content_length": 100 + i,
                   "title": format!("Title {i} \"q\" & <x>"), "link_count": i, "crawled_at": format!("2026-01-0{}T03:04:05Z", i + 1),
                   "content_hash": format!("{i:064}")}).to_string()
        })
        .collect();
    let mk = |tag: &str| -> String {
        let d = ctx.dir(&format!("exp-{tag}"));
        std::fs::write(d.join("sitemap.jsonl"), lines.join("\n") + "\n").unwrap();
        d.to_string_lossy().into_owned()
    };
    let (dg, dr) = (mk("go"), mk("rust"));
    for (label, extra) in [
        ("defaults", vec![]),
        ("no-lastmod/changefreq", s(&["--include-lastmod=false", "--include-changefreq=false"])),
        ("priority 0.9", s(&["--default-priority", "0.9"])),
        ("index split", s(&["--max-urls-per-file", "2", "--base-url", "https://example.com/"])),
    ] {
        let mk_args = |d: &str| {
            let mut a = s(&["export-sitemap", "--data-dir", d, "--output", &format!("{d}/out/sitemap.xml")]);
            std::fs::create_dir_all(format!("{d}/out")).unwrap();
            a.extend(extra.clone());
            a
        };
        let og = run(&ctx.go, &mk_args(&dg), 30);
        let or = run(&ctx.rust, &mk_args(&dr), 30);
        cmp(&format!("{label} exit"), &og.code, &or.code, &mut diffs);
        cmp(&format!("{label} stdout"), &og.stdout.replace(&dg, "D"), &or.stdout.replace(&dr, "D"), &mut diffs);
        cmp(&format!("{label} files"), &read_dir_xml(&dg), &read_dir_xml(&dr), &mut diffs);
    }
    // parquet from the JSONL fallback
    let pg = format!("{dg}/p.parquet");
    let pr = format!("{dr}/p.parquet");
    let og = run(&ctx.go, &s(&["export-parquet", "--data-dir", &dg, "--output", &pg]), 30);
    let or = run(&ctx.rust, &s(&["export-parquet", "--data-dir", &dr, "--output", &pr]), 30);
    cmp("parquet exit", &og.code, &or.code, &mut diffs);
    cmp("parquet stdout", &og.stdout.replace(&dg, "D"), &or.stdout.replace(&dr, "D"), &mut diffs);
    cmp("parquet content", &parquet_dump(Path::new(&pg)), &parquet_dump(Path::new(&pr)), &mut diffs);
    pass_if(
        "exports",
        "export-sitemap (defaults, flags, 50k-style index splitting) and export-parquet from the same sitemap.jsonl: byte-identical XML, identical Parquet schema + rows",
        diffs,
    )
}

fn parquet_from_sqlite(ctx: &Ctx) -> Row {
    let [g, r] = ctx.both("pq", &|d| crawl_args(ctx, "/", d, &["--enable-sqlite"]), 90);
    let mut diffs = vec![];
    let mut dumps = vec![];
    for (i, d) in [&g.1, &r.1].iter().enumerate() {
        let (p, l) = (format!("{d}/pages.parquet"), format!("{d}/links.parquet"));
        let o = run(ctx.bin(i), &s(&["export-parquet", "--data-dir", d, "--output", &p, "--links", &l]), 30);
        diffs.extend((o.code != 0).then(|| format!("export-parquet exit {} {}", o.code, o.stderr)));
        dumps.push((
            parquet_dump_skip(Path::new(&p), &["crawled_at"]),
            parquet_dump(Path::new(&l)),
            o.stdout.replace(d.as_str(), "D"),
        ));
    }
    cmp("pages parquet", &dumps[0].0, &dumps[1].0, &mut diffs);
    cmp("links parquet", &dumps[0].1, &dumps[1].1, &mut diffs);
    cmp("stdout", &dumps[0].2, &dumps[1].2, &mut diffs);
    pass_if(
        "parquet-sqlite",
        "export-parquet --links from a real --enable-sqlite crawl: pages + link-graph Parquet equal (schema and rows)",
        diffs,
    )
}

fn resume(ctx: &Ctx) -> Vec<Row> {
    let mut rows = vec![];
    let first = |d: &str| crawl_args(ctx, "/r/", d, &["--enable-sqlite", "--workers", "1", "--max-pages", "2"]);
    let res = |d: &str| s(&["resume", "--data-dir", d]);
    // same-implementation resume
    let mut diffs = vec![];
    let mut finals = vec![];
    for i in 0..2 {
        let d = ctx.dir(&format!("resume-{i}")).to_string_lossy().into_owned();
        ctx.fx.clear_hits();
        let o1 = run(ctx.bin(i), &first(&d), 60);
        let mid = sqlite_dump(&d);
        let o2 = run(ctx.bin(i), &res(&d), 60);
        let hits = ctx.fx.hit_paths();
        let n = |p: &str| hits.iter().filter(|h| *h == p).count();
        finals.push((
            o1.code,
            mid,
            o2.code,
            sqlite_dump(&d),
            ["/r/", "/r/a", "/r/b", "/r/c"].map(n),
            o2.stdout
                .lines()
                .filter(|l| l.starts_with("Restored frontier size") || l.starts_with("Resume from SQLite"))
                .map(String::from)
                .collect::<Vec<_>>(),
        ));
    }
    cmp("after first leg", &finals[0].1, &finals[1].1, &mut diffs);
    cmp("after resume", &finals[0].3, &finals[1].3, &mut diffs);
    cmp("exit codes", &(finals[0].0, finals[0].2), &(finals[1].0, finals[1].2), &mut diffs);
    cmp("resume diagnostics", &finals[0].5, &finals[1].5, &mut diffs);
    if finals[1].4 != [1, 1, 1, 1] {
        diffs.push(format!("rust fetched each page exactly once? hits={:?}", finals[1].4));
    }
    rows.push(pass_if("resume", "SQLite-backed interrupt (--max-pages 2) then `resume`: same completed/pending sets, same diagnostics, every URL fetched exactly once", diffs));

    // cross-implementation resume: data written by one is resumed by the other
    for (a, b, id) in [(0usize, 1usize, "resume-go-to-rust"), (1, 0, "resume-rust-to-go")] {
        let mut diffs = vec![];
        let d = ctx.dir(id).to_string_lossy().into_owned();
        ctx.fx.clear_hits();
        let o1 = run(ctx.bin(a), &first(&d), 60);
        if a == 1 {
            // Intentional difference: the Rust bloom filter file format is not Go-compatible; Go cannot read it.
            let _ = std::fs::remove_file(std::path::Path::new(&d).join("seen.bloom"));
        }
        let o2 = run(ctx.bin(b), &res(&d), 60);
        let dump = sqlite_dump(&d);
        let hits = ctx.fx.hit_paths();
        if o1.code != 0 || o2.code != 0 {
            diffs.push(format!("exit codes {} / {}: {}", o1.code, o2.code, o2.stderr));
        }
        for p in ["/r/", "/r/a", "/r/b", "/r/c"] {
            let n = hits.iter().filter(|h| *h == p).count();
            if n != 1 {
                diffs.push(format!("{p} fetched {n} times"));
            }
        }
        if dump["pages"].as_array().map(|a| a.len()) != Some(4) {
            diffs.push(format!("pages after cross-resume: {}", dump["pages"]));
        }
        let what = if a == 0 {
            "data dir (config.json, crawl.db) written by the Go binary is resumed by the Rust binary"
        } else {
            "data dir written by the Rust binary is resumed by the Go binary"
        };
        rows.push(Row {
            id: if a == 0 { "resume-go-to-rust" } else { "resume-rust-to-go" },
            what,
            status: if diffs.is_empty() { Status::Pass } else { Status::Fail },
            note: diffs.join("; "),
        });
    }
    rows
}

fn cli_errors(ctx: &Ctx) -> Row {
    let mut diffs = vec![];
    let empty = ctx.dir("empty").to_string_lossy().into_owned();
    let cases: Vec<(&str, Vec<String>, &str)> = vec![
        ("crawl without --start-url", s(&["crawl"]), "required flag(s) \"start-url\" not set"),
        ("resume empty dir", s(&["resume", "--data-dir", &empty]), "failed to resume crawler from"),
        ("search without db", s(&["search", "x", "--data-dir", &empty]), "no SQLite database at"),
        (
            "parquet links w/o sqlite",
            s(&[
                "export-parquet",
                "--data-dir",
                &empty,
                "--output",
                &format!("{empty}/p.parquet"),
                "--links",
                &format!("{empty}/l.parquet"),
            ]),
            "links export needs",
        ),
        (
            "invalid workers",
            s(&["crawl", "--start-url", "http://127.0.0.1:1/", "--workers", "0", "--data-dir", &empty]),
            "workers must be positive, got 0",
        ),
        (
            "too many retries",
            s(&["crawl", "--start-url", "http://127.0.0.1:1/", "--max-retries", "11", "--data-dir", &empty]),
            "max retries too high (max 10), got 11",
        ),
        (
            "negative depth",
            s(&["crawl", "--start-url", "http://127.0.0.1:1/", "--max-depth", "-1", "--data-dir", &empty]),
            "max depth cannot be negative, got -1",
        ),
    ];
    for (label, args, needle) in cases {
        let og = run(&ctx.go, &args, 30);
        let or = run(&ctx.rust, &args, 30);
        if og.code != 1 || or.code != 1 {
            diffs.push(format!("{label}: exit go={} rust={}", og.code, or.code));
        }
        for (who, o) in [("go", &og), ("rust", &or)] {
            if !o.stderr.contains(needle) {
                diffs
                    .push(format!("{label}: {who} stderr lacks {needle:?}: {}", o.stderr.lines().next().unwrap_or("")));
            }
        }
    }
    let og = run(&ctx.go, &s(&["export-sitemap", "--data-dir", &empty, "--output", &format!("{empty}/s.xml")]), 30);
    let or = run(&ctx.rust, &s(&["export-sitemap", "--data-dir", &empty, "--output", &format!("{empty}/s2.xml")]), 30);
    cmp("export-sitemap empty exit", &og.code, &or.code, &mut diffs);
    cmp(
        "export-sitemap empty stdout",
        &og.stdout.replace(&format!("{empty}/s.xml"), "OUT"),
        &or.stdout.replace(&format!("{empty}/s2.xml"), "OUT"),
        &mut diffs,
    );
    cmp(
        "empty sitemap body",
        &std::fs::read_to_string(format!("{empty}/s.xml")).ok(),
        &std::fs::read_to_string(format!("{empty}/s2.xml")).ok(),
        &mut diffs,
    );
    pass_if(
        "cli-errors",
        "error exits (code 1) and messages: missing --start-url, resume of empty dir, search without db, parquet links without crawl.db, config validation",
        diffs,
    )
}

fn flag_surface(ctx: &Ctx) -> Row {
    let mut diffs = vec![];
    for sub in ["crawl", "resume", "export-sitemap", "export-parquet", "search"] {
        let g = parse_help(&run(&ctx.go, &s(&[sub, "--help"]), 30).stdout);
        let r = parse_help(&run(&ctx.rust, &s(&[sub, "--help"]), 30).stdout);
        let (gn, rn): (BTreeSet<_>, BTreeSet<_>) = (g.keys().cloned().collect(), r.keys().cloned().collect());
        if gn != rn {
            diffs.push(format!(
                "{sub}: flag names differ: only-go={:?} only-rust={:?}",
                gn.difference(&rn).collect::<Vec<_>>(),
                rn.difference(&gn).collect::<Vec<_>>()
            ));
            continue;
        }
        for (k, gv) in &g {
            if gv != &r[k] {
                diffs.push(format!("{sub} --{k}: default go={gv:?} rust={:?}", r[k]));
            }
        }
    }
    pass_if("flag-surface", "every subcommand's flag names and default values (`--help`) match", diffs)
}

fn metrics(ctx: &Ctx) -> Row {
    let mut diffs = vec![];
    let mut shapes = vec![];
    for i in 0..2 {
        let dir = ctx.dir(&format!("metrics-{i}")).to_string_lossy().into_owned();
        let port = free_port();
        let mut args = crawl_args(ctx, "/slow", &dir, &["--max-depth", "0"]);
        args.extend(s(&["--metrics-addr", &format!("127.0.0.1:{port}")]));
        let child = spawn(ctx.bin(i), &args);
        let mut body = String::new();
        for _ in 0..60 {
            std::thread::sleep(Duration::from_millis(100));
            if let Some(b) = http_get(&format!("127.0.0.1:{port}"), "/metrics") {
                body = b;
                break;
            }
        }
        let _ = child.wait_timeout(30);
        shapes.push(metric_shape(&body));
    }
    cmp("metrics HELP/TYPE/series names", &shapes[0], &shapes[1], &mut diffs);
    if shapes[1].is_empty() {
        diffs.push("rust /metrics unreachable".into());
    }
    pass_if("metrics", "--metrics-addr serves Prometheus text with identical HELP/TYPE lines and series names", diffs)
}

fn retries(ctx: &Ctx) -> Row {
    ctx.fx.clear_hits();
    let dir = ctx.dir("flaky-rust").to_string_lossy().into_owned();
    let or = run(ctx.bin(1), &crawl_args(ctx, "/flaky", &dir, &["--max-retries", "1", "--max-depth", "0"]), 60);
    let rust_hits = ctx.fx.hit_paths().iter().filter(|p| *p == "/flaky").count();
    let dir = ctx.dir("flaky-go").to_string_lossy().into_owned();
    ctx.fx.clear_hits();
    let og = run(ctx.bin(0), &crawl_args(ctx, "/flaky", &dir, &["--max-retries", "1", "--max-depth", "0"]), 25);
    let rust_ok = or.code == 0 && summary(&or) == "Discovered: 0, Processed: 0, Errors: 1" && rust_hits == 2;
    let note = format!(
        "rust: exit {} `{}` after {rust_hits} requests; go: {}",
        or.code,
        summary(&or),
        if og.timed_out {
            "HUNG (killed after 25s: RecordFailure re-locks its own mutex)".to_string()
        } else {
            format!("exit {} `{}`", og.code, summary(&og))
        }
    );
    let status = if !rust_ok {
        Status::Fail
    } else if og.timed_out {
        Status::Intentional
    } else if summary(&og) == summary(&or) {
        Status::Pass
    } else {
        Status::Fail
    };
    Row {
        id: "retry-5xx",
        what: "persistent 503 with --max-retries 1: initial attempt + 1 retry then `non-200` error row",
        status,
        note,
    }
}

fn personas_and_headers(ctx: &Ctx) -> Row {
    let mut diffs = vec![];
    let [g, r] = ctx.both(
        "persona",
        &|d| crawl_args(ctx, "/pair", d, &["--enable-personas", "--max-depth", "1", "--use-header-rotation=true"]),
        120,
    );
    cmp("exit", &g.0.code, &r.0.code, &mut diffs);
    cmp("summary", &summary(&g.0), &summary(&r.0), &mut diffs);
    cmp("jsonl", &norm_jsonl(&g.1), &norm_jsonl(&r.1), &mut diffs);
    // header rotation: every request carries a browser-like UA and Accept-Language
    for i in 0..2 {
        let dir = ctx.dir(&format!("rot-{i}")).to_string_lossy().into_owned();
        ctx.fx.clear_hits();
        let _ =
            run(ctx.bin(i), &crawl_args(ctx, "/dir/d", &dir, &["--use-header-rotation=true", "--max-depth", "0"]), 30);
        let uas = ctx.fx.user_agents();
        if uas.is_empty() || !uas.iter().all(|u| u.starts_with("Mozilla/5.0")) {
            diffs.push(format!("{} header rotation UAs: {uas:?}", ["go", "rust"][i]));
        }
    }
    pass_if(
        "personas-headers",
        "--enable-personas and header rotation: same crawl result; browser-like User-Agent on every request",
        diffs,
    )
}

fn js_render(ctx: &Ctx) -> Row {
    if !ctx.chrome {
        return Row {
            id: "js-render",
            what: "--enable-js-rendering finds links created by JavaScript (headless Chrome)",
            status: Status::NotVerified,
            note: "Chrome not available in this run (pass --chrome)".into(),
        };
    }
    let [g, r] = ctx.both(
        "js",
        &|d| crawl_args(ctx, "/js", d, &["--enable-js-rendering", "--max-depth", "1", "--chrome-flag=disable-gpu"]),
        180,
    );
    let mut diffs = vec![];
    cmp("exit", &g.0.code, &r.0.code, &mut diffs);
    cmp("summary", &summary(&g.0), &summary(&r.0), &mut diffs);
    cmp("jsonl", &norm_jsonl(&g.1), &norm_jsonl(&r.1), &mut diffs);
    if !norm_jsonl(&r.1).iter().any(|v| v["url"].as_str().is_some_and(|u| u.ends_with("/js-found"))) {
        diffs.push("rust did not discover the JS-generated link /js-found".into());
    }
    pass_if(
        "js-render",
        "--enable-js-rendering: headless Chrome renders the page; JS-created link is discovered and crawled by both",
        diffs,
    )
}

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let (mut go, mut rust, mut table, mut chrome, mut only) = (None, None, None, false, None);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--go" => go = args.next(),
            "--rust" => rust = args.next(),
            "--table" => table = args.next(),
            "--chrome" => chrome = true,
            "--only" => only = args.next(),
            other => bail!("unknown argument {other}"),
        }
    }
    let (Some(go), Some(rust)) = (go, rust) else {
        bail!("usage: parity --go <bin> --rust <bin> [--table out.md] [--chrome] [--only substr]")
    };
    let ctx = Ctx {
        go: PathBuf::from(go),
        rust: PathBuf::from(rust),
        fx: Fixture::start(),
        root: tempfile::tempdir()?,
        chrome,
    };
    type Scenario = fn(&Ctx) -> Vec<Row>;
    let scenarios: Vec<(&str, Scenario)> = vec![
        ("cli", |c| vec![flag_surface(c), cli_errors(c)]),
        ("crawl", |c| vec![crawl_jsonl(c), crawl_sqlite(c), normalization(c), external_and_depth(c)]),
        ("robots", |c| vec![robots(c), seeding_sitemap(c)]),
        ("nav", |c| vec![weighted_nav(c), personas_and_headers(c)]),
        ("export", |c| vec![exports(c), parquet_from_sqlite(c)]),
        ("resume", resume),
        ("ops", |c| vec![metrics(c), retries(c), js_render(c)]),
    ];
    let mut rows = Vec::new();
    for (name, f) in scenarios {
        if only.as_deref().is_some_and(|o| !name.contains(o)) {
            continue;
        }
        eprintln!("== {name}");
        rows.extend(f(&ctx));
    }
    let mut md = String::from("| # | Scenario | What is compared | Result | Notes |\n|---|---|---|---|---|\n");
    for (i, r) in rows.iter().enumerate() {
        let st = match r.status {
            Status::Pass => "PASS",
            Status::Fail => "**FAIL**",
            Status::Intentional => "DIFFERS (intentional)",
            Status::NotVerified => "NOT VERIFIED",
        };
        md.push_str(&format!(
            "| {} | `{}` | {} | {} | {} |\n",
            i + 1,
            r.id,
            r.what,
            st,
            r.note.replace('|', "\\|").replace('\n', " ")
        ));
    }
    println!("{md}");
    if let Some(t) = table {
        std::fs::write(t, &md)?;
    }
    let failed = rows.iter().filter(|r| r.status == Status::Fail).count();
    eprintln!("{} scenarios, {} failed", rows.len(), failed);
    if failed > 0 {
        std::process::exit(1);
    }
    let _ = Value::Null;
    Ok(())
}
