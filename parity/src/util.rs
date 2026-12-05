//! Process running + normalisation helpers for the parity harness.
use regex::Regex;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

pub struct Out {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
    pub timed_out: bool,
}

pub struct Proc(Child);

impl Proc {
    pub fn wait_timeout(mut self, secs: u64) -> Out {
        let start = Instant::now();
        let mut timed_out = false;
        let code = loop {
            if let Ok(Some(st)) = self.0.try_wait() {
                break st.code().unwrap_or(-1);
            }
            if start.elapsed() > Duration::from_secs(secs) {
                let _ = self.0.kill();
                let _ = self.0.wait();
                timed_out = true;
                break -1;
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        let (mut so, mut se) = (String::new(), String::new());
        if let Some(mut o) = self.0.stdout.take() {
            let _ = o.read_to_string(&mut so);
        }
        if let Some(mut e) = self.0.stderr.take() {
            let _ = e.read_to_string(&mut se);
        }
        Out { code, stdout: so, stderr: se, timed_out }
    }
}

pub fn spawn(bin: &Path, args: &[String]) -> Proc {
    let mut c = Command::new(bin);
    c.args(args).env("TZ", "UTC").stdout(Stdio::piped()).stderr(Stdio::piped());
    Proc(c.spawn().unwrap_or_else(|e| panic!("spawn {}: {e}", bin.display())))
}

/// Run to completion (stdout/stderr drained on threads to avoid pipe stalls).
pub fn run(bin: &Path, args: &[String], timeout_secs: u64) -> Out {
    let mut c = Command::new(bin);
    c.args(args).env("TZ", "UTC").stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = c.spawn().unwrap_or_else(|e| panic!("spawn {}: {e}", bin.display()));
    let (mut o, mut e) = (child.stdout.take().unwrap(), child.stderr.take().unwrap());
    let to = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = o.read_to_string(&mut s);
        s
    });
    let te = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = e.read_to_string(&mut s);
        s
    });
    let start = Instant::now();
    let (mut timed_out, code) = (
        false,
        loop {
            if let Ok(Some(st)) = child.try_wait() {
                break st.code().unwrap_or(-1);
            }
            if start.elapsed() > Duration::from_secs(timeout_secs) {
                let _ = child.kill();
                let _ = child.wait();
                break -1;
            }
            std::thread::sleep(Duration::from_millis(20));
        },
    );
    if start.elapsed() > Duration::from_secs(timeout_secs) && code == -1 {
        timed_out = true;
    }
    Out { code, stdout: to.join().unwrap_or_default(), stderr: te.join().unwrap_or_default(), timed_out }
}

pub fn set(v: &[String]) -> BTreeSet<String> {
    v.iter().cloned().collect()
}

pub fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

pub fn http_get(addr: &str, path: &str) -> Option<String> {
    let mut s = std::net::TcpStream::connect_timeout(&addr.parse().ok()?, Duration::from_millis(500)).ok()?;
    s.set_read_timeout(Some(Duration::from_secs(2))).ok()?;
    write!(s, "GET {path} HTTP/1.0\r\nHost: {addr}\r\n\r\n").ok()?;
    let mut buf = String::new();
    s.read_to_string(&mut buf).ok()?;
    buf.split_once("\r\n\r\n").map(|(_, b)| b.to_string())
}

fn read_jsonl(dir: &str) -> Vec<Value> {
    let text = std::fs::read_to_string(Path::new(dir).join("sitemap.jsonl")).unwrap_or_default();
    text.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()).collect()
}

fn sort_by_url(mut v: Vec<Value>) -> Vec<Value> {
    v.sort_by_key(|x| x["url"].as_str().unwrap_or("").to_string());
    v
}

/// `sitemap.jsonl` rows without the (non-deterministic) timestamp, sorted by URL.
pub fn norm_jsonl(dir: &str) -> Vec<Value> {
    let rows = read_jsonl(dir).into_iter().map(|mut v| {
        if let Some(o) = v.as_object_mut() {
            o.remove("crawled_at");
        }
        v
    });
    sort_by_url(rows.collect())
}

/// Like `norm_jsonl` but `request failed: <os-specific text>` becomes `request failed`.
pub fn norm_jsonl_errors(dir: &str) -> Vec<Value> {
    norm_jsonl(dir)
        .into_iter()
        .map(|mut v| {
            if let Some(e) = v["error"].as_str().filter(|e| e.starts_with("request failed")) {
                let _ = e;
                v["error"] = json!("request failed");
            }
            v
        })
        .collect()
}

pub fn config_keys(dir: &str) -> BTreeSet<String> {
    let text = std::fs::read_to_string(Path::new(dir).join("config.json")).unwrap_or_default();
    serde_json::from_str::<Value>(&text)
        .ok()
        .and_then(|v| v.as_object().map(|o| o.keys().cloned().collect()))
        .unwrap_or_default()
}

fn db(dir: &str) -> Option<rusqlite::Connection> {
    rusqlite::Connection::open_with_flags(Path::new(dir).join("crawl.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .ok()
}

fn rows(c: &rusqlite::Connection, sql: &str) -> Vec<Value> {
    let Ok(mut st) = c.prepare(sql) else { return vec![json!("<query failed>")] };
    let n = st.column_count();
    let mut out: Vec<Value> = st
        .query_map([], |r| {
            Ok((0..n)
                .map(|i| match r.get_ref(i).unwrap() {
                    rusqlite::types::ValueRef::Null => Value::Null,
                    rusqlite::types::ValueRef::Integer(i) => json!(i),
                    rusqlite::types::ValueRef::Real(f) => json!(f),
                    rusqlite::types::ValueRef::Text(t) => json!(String::from_utf8_lossy(t)),
                    rusqlite::types::ValueRef::Blob(_) => json!("<blob>"),
                })
                .collect::<Vec<_>>())
        })
        .map(|it| it.filter_map(|r| r.ok()).map(Value::from).collect())
        .unwrap_or_default();
    out.sort_by_key(|v| v.to_string());
    out
}

/// Deterministic content of crawl.db (no ids / timestamps).
pub fn sqlite_dump(dir: &str) -> Value {
    let Some(c) = db(dir) else { return json!("<no crawl.db>") };
    json!({
        "pages": rows(&c, "SELECT url, depth, status_code, content_length, title, link_count, error, meta_description, meta_keywords, image_count, script_count, content_hash FROM pages"),
        "links": rows(&c, "SELECT source_url, target_url, anchor_text FROM links"),
        "frontier": rows(&c, "SELECT url, depth, parent_url FROM frontier"),
    })
}

pub fn sqlite_links(dir: &str) -> BTreeSet<String> {
    let Some(c) = db(dir) else { return BTreeSet::new() };
    rows(&c, "SELECT target_url FROM links").into_iter().map(|v| v[0].as_str().unwrap_or("").to_string()).collect()
}

/// Exported sitemap files (name -> content); index `<lastmod>` (export time) is masked.
pub fn read_dir_xml(dir: &str) -> BTreeMap<String, String> {
    let re = Regex::new(r"<lastmod>20\d\d-\d\d-\d\dT\d\d:\d\d:\d\dZ</lastmod>\n  </sitemap>").unwrap();
    let mut m = BTreeMap::new();
    for e in std::fs::read_dir(Path::new(dir).join("out")).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let text = std::fs::read_to_string(e.path()).unwrap_or_default();
        let text = if text.contains("<sitemapindex") {
            re.replace_all(&text, "<lastmod>MASKED</lastmod>\n  </sitemap>").into_owned()
        } else {
            text
        };
        m.insert(name, text);
    }
    m
}

pub fn parquet_dump(p: &Path) -> Value {
    parquet_dump_skip(p, &[])
}

/// Schema (name/type/nullability) and rows of a Parquet file, sorted; `skip` columns dropped.
pub fn parquet_dump_skip(p: &Path, skip: &[&str]) -> Value {
    use arrow_array::{Array, RecordBatchReader, cast::AsArray};
    use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
    let Ok(f) = std::fs::File::open(p) else { return json!("<missing file>") };
    let Ok(b) = ParquetRecordBatchReaderBuilder::try_new(f) else { return json!("<unreadable parquet>") };
    let reader = b.build().unwrap();
    let schema = reader.schema();
    let fields: Vec<Value> = schema
        .fields()
        .iter()
        .filter(|f| !skip.contains(&f.name().as_str()))
        .map(|f| json!(format!("{}:{}:{}", f.name(), f.data_type(), f.is_nullable())))
        .collect();
    let mut out = Vec::new();
    for batch in reader.flatten() {
        for i in 0..batch.num_rows() {
            let mut row = serde_json::Map::new();
            for (ci, field) in batch.schema().fields().iter().enumerate() {
                if skip.contains(&field.name().as_str()) {
                    continue;
                }
                let col = batch.column(ci);
                let v = if col.is_null(i) {
                    Value::Null
                } else {
                    use arrow_array::types::{Int32Type, Int64Type, TimestampMillisecondType};
                    if let Some(a) = col.as_string_opt::<i32>() {
                        json!(a.value(i))
                    } else if let Some(a) = col.as_primitive_opt::<Int32Type>() {
                        json!(a.value(i))
                    } else if let Some(a) = col.as_primitive_opt::<Int64Type>() {
                        json!(a.value(i))
                    } else if let Some(a) = col.as_primitive_opt::<TimestampMillisecondType>() {
                        json!(a.value(i))
                    } else {
                        json!("<unsupported>")
                    }
                };
                row.insert(field.name().clone(), v);
            }
            out.push(Value::Object(row));
        }
    }
    out.sort_by_key(|v| v.to_string());
    json!({"schema": fields, "rows": out})
}

fn norm_default(v: &str) -> String {
    let v = v.trim().trim_matches('"').to_string();
    if matches!(v.as_str(), "false" | "0" | "") {
        return String::new();
    }
    // durations: 1m0s / 60s -> seconds
    let re = Regex::new(r"^(?:(\d+)h)?(?:(\d+)m)?(?:(\d+(?:\.\d+)?)s)?$").unwrap();
    if let Some(c) = re.captures(&v).filter(|_| v.ends_with('s') || v.ends_with('m') || v.ends_with('h')) {
        let g = |i| c.get(i).map_or(0.0, |m| m.as_str().parse::<f64>().unwrap_or(0.0));
        return format!("{}s", g(1) * 3600.0 + g(2) * 60.0 + g(3));
    }
    v
}

/// flag name -> normalised default, from either cobra's or clap's `--help` text.
pub fn parse_help(text: &str) -> BTreeMap<String, String> {
    let head = Regex::new(r"^\s+(?:-\w, )?--([a-z][a-z-]*)").unwrap();
    let go_def = Regex::new(r#"\(default ([^)]*)\)"#).unwrap();
    let rs_def = Regex::new(r"\[default: ([^\]]*)\]").unwrap();
    let mut m: BTreeMap<String, String> = BTreeMap::new();
    let mut cur: Option<String> = None;
    for line in text.lines() {
        if let Some(c) = head.captures(line) {
            let name = c[1].to_string();
            cur = (name != "help").then_some(name.clone());
            if let Some(n) = &cur {
                m.insert(n.clone(), String::new());
            }
        }
        if let Some(n) = &cur {
            if let Some(d) = go_def.captures(line).or_else(|| rs_def.captures(line)) {
                m.insert(n.clone(), norm_default(&d[1]));
            }
        }
    }
    m
}

/// Metric names with their HELP/TYPE lines (values removed).
pub fn metric_shape(body: &str) -> Vec<String> {
    body.lines()
        .map(|l| {
            if l.starts_with('#') {
                l.to_string()
            } else {
                l.rsplit_once(' ').map(|x| x.0.to_string()).unwrap_or_default()
            }
        })
        .collect()
}
