//! SQLite storage: pages, link graph, resumable frontier, FTS5 search.
use crate::types::{Link, PageResult, UrlItem};
use anyhow::{Context, Result};
use chrono::{DateTime, SecondsFormat, Utc};
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS pages (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    url TEXT UNIQUE NOT NULL,
    depth INTEGER NOT NULL,
    status_code INTEGER,
    content_length INTEGER,
    title TEXT,
    link_count INTEGER,
    crawled_at TIMESTAMP,
    error TEXT,
    meta_description TEXT,
    meta_keywords TEXT,
    image_count INTEGER,
    script_count INTEGER,
    content_hash TEXT
);
CREATE INDEX IF NOT EXISTS idx_url ON pages(url);
CREATE INDEX IF NOT EXISTS idx_status_code ON pages(status_code);
CREATE INDEX IF NOT EXISTS idx_crawled_at ON pages(crawled_at);
CREATE INDEX IF NOT EXISTS idx_depth ON pages(depth);
CREATE TABLE IF NOT EXISTS links (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    source_url TEXT NOT NULL,
    target_url TEXT NOT NULL,
    anchor_text TEXT,
    UNIQUE(source_url, target_url),
    FOREIGN KEY (source_url) REFERENCES pages(url)
);
CREATE INDEX IF NOT EXISTS idx_source_url ON links(source_url);
CREATE INDEX IF NOT EXISTS idx_target_url ON links(target_url);
CREATE TABLE IF NOT EXISTS frontier (
    url TEXT PRIMARY KEY,
    depth INTEGER NOT NULL,
    parent_url TEXT
);
CREATE TABLE IF NOT EXISTS meta_tags (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    url TEXT NOT NULL,
    name TEXT NOT NULL,
    content TEXT,
    FOREIGN KEY (url) REFERENCES pages(url)
);
CREATE INDEX IF NOT EXISTS idx_meta_url ON meta_tags(url);
CREATE TABLE IF NOT EXISTS structured_data (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    url TEXT NOT NULL,
    json_data TEXT NOT NULL,
    FOREIGN KEY (url) REFERENCES pages(url)
);
CREATE INDEX IF NOT EXISTS idx_structured_url ON structured_data(url);
";

const FTS_SCHEMA: &str = "
CREATE VIRTUAL TABLE pages_fts USING fts5(
    url UNINDEXED, title, meta_description, meta_keywords,
    content='pages', content_rowid='id'
);
CREATE TRIGGER IF NOT EXISTS pages_fts_ai AFTER INSERT ON pages BEGIN
    INSERT INTO pages_fts(rowid, url, title, meta_description, meta_keywords)
    VALUES (new.id, new.url, new.title, new.meta_description, new.meta_keywords);
END;
CREATE TRIGGER IF NOT EXISTS pages_fts_ad AFTER DELETE ON pages BEGIN
    INSERT INTO pages_fts(pages_fts, rowid, url, title, meta_description, meta_keywords)
    VALUES ('delete', old.id, old.url, old.title, old.meta_description, old.meta_keywords);
END;
CREATE TRIGGER IF NOT EXISTS pages_fts_au AFTER UPDATE ON pages BEGIN
    INSERT INTO pages_fts(pages_fts, rowid, url, title, meta_description, meta_keywords)
    VALUES ('delete', old.id, old.url, old.title, old.meta_description, old.meta_keywords);
    INSERT INTO pages_fts(rowid, url, title, meta_description, meta_keywords)
    VALUES (new.id, new.url, new.title, new.meta_description, new.meta_keywords);
END;
INSERT INTO pages_fts(pages_fts) VALUES ('rebuild');
";

#[derive(Debug, Clone, PartialEq)]
pub struct SearchResult {
    pub url: String,
    pub title: String,
    pub meta_description: String,
    pub score: f64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkRow {
    pub source_url: String,
    pub target_url: String,
    pub anchor_text: String,
}

pub struct SqliteStorage {
    db: Mutex<Connection>,
    fts: bool,
}

fn null_if_empty(s: &str) -> Option<&str> {
    if s.is_empty() { None } else { Some(s) }
}

impl SqliteStorage {
    pub fn new(path: impl AsRef<Path>) -> Result<Self> {
        let db = Connection::open(path).context("failed to open database")?;
        db.busy_timeout(std::time::Duration::from_millis(5000))?;
        db.query_row("PRAGMA journal_mode=WAL", [], |_| Ok(()))?;
        // Match the Go driver: foreign keys are not enforced (links are saved before their page row).
        db.execute_batch("PRAGMA foreign_keys=OFF")?;
        db.execute_batch(SCHEMA).context("failed to create schema")?;
        add_column_if_missing(&db, "pages", "content_hash", "TEXT").context("failed to migrate schema")?;
        db.execute("CREATE INDEX IF NOT EXISTS idx_content_hash ON pages(content_hash)", [])
            .context("failed to create content_hash index")?;
        let mut s = Self { db: Mutex::new(db), fts: false };
        s.fts = s.ensure_fts().is_ok();
        Ok(s)
    }

    fn ensure_fts(&self) -> Result<()> {
        let mut db = self.db.lock().unwrap();
        let exists: Option<String> = db
            .query_row("SELECT name FROM sqlite_master WHERE type='table' AND name='pages_fts'", [], |r| r.get(0))
            .optional()?;
        if exists.is_some() {
            return Ok(());
        }
        let tx = db.transaction()?;
        tx.execute_batch(FTS_SCHEMA)?;
        tx.commit()?;
        Ok(())
    }

    pub fn fts_enabled(&self) -> bool {
        self.fts
    }

    pub fn search(&self, query: &str, limit: i64) -> Result<Vec<SearchResult>> {
        let query = query.trim();
        if query.is_empty() {
            return Ok(Vec::new());
        }
        let limit = if limit <= 0 { 20 } else { limit };
        if self.fts { self.search_fts(query, limit) } else { self.search_like(query, limit) }
    }

    fn search_fts(&self, query: &str, limit: i64) -> Result<Vec<SearchResult>> {
        let terms: Vec<String> = query.split_whitespace().map(|t| format!("\"{}\"", t.replace('"', "\"\""))).collect();
        let db = self.db.lock().unwrap();
        let mut stmt = db
            .prepare(
                "SELECT p.url, COALESCE(p.title, ''), COALESCE(p.meta_description, ''),
                        -bm25(pages_fts, 0.0, 10.0, 3.0, 1.0) AS score
                 FROM pages_fts JOIN pages p ON p.id = pages_fts.rowid
                 WHERE pages_fts MATCH ?1
                 ORDER BY score DESC
                 LIMIT ?2",
            )
            .context("fts search")?;
        let rows = stmt.query_map(params![terms.join(" "), limit], scan_search)?;
        rows.collect::<rusqlite::Result<_>>().context("fts search")
    }

    fn search_like(&self, query: &str, limit: i64) -> Result<Vec<SearchResult>> {
        let like = format!("%{}%", query.to_lowercase());
        let db = self.db.lock().unwrap();
        let mut stmt = db
            .prepare(
                "SELECT url, COALESCE(title, ''), COALESCE(meta_description, ''),
                        (CASE WHEN LOWER(COALESCE(title, '')) LIKE ?1 THEN 10 ELSE 0 END) +
                        (CASE WHEN LOWER(COALESCE(meta_description, '')) LIKE ?1 THEN 3 ELSE 0 END) +
                        (CASE WHEN LOWER(COALESCE(meta_keywords, '')) LIKE ?1 THEN 1 ELSE 0 END) AS score
                 FROM pages
                 WHERE score > 0
                 ORDER BY score DESC, url
                 LIMIT ?2",
            )
            .context("search")?;
        let rows = stmt.query_map(params![like, limit], scan_search)?;
        rows.collect::<rusqlite::Result<_>>().context("search")
    }

    /// Force the LIKE fallback (used to test it independent of FTS5 availability).
    pub fn disable_fts(&mut self) {
        self.fts = false;
    }

    pub fn save_page(&self, r: &PageResult) -> Result<()> {
        let db = self.db.lock().unwrap();
        db.execute(
            "INSERT INTO pages
             (url, depth, status_code, content_length, title, link_count, crawled_at, error,
              meta_description, meta_keywords, image_count, script_count, content_hash)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(url) DO UPDATE SET
                depth = excluded.depth, status_code = excluded.status_code,
                content_length = excluded.content_length, title = excluded.title,
                link_count = excluded.link_count, crawled_at = excluded.crawled_at,
                error = excluded.error, meta_description = excluded.meta_description,
                meta_keywords = excluded.meta_keywords, image_count = excluded.image_count,
                script_count = excluded.script_count, content_hash = excluded.content_hash",
            params![
                r.url,
                r.depth,
                r.status_code,
                r.content_length,
                r.title,
                r.link_count,
                r.crawled_at.to_rfc3339_opts(SecondsFormat::Nanos, true),
                r.error,
                r.meta_description,
                r.meta_keywords,
                r.image_count,
                r.script_count,
                null_if_empty(&r.content_hash),
            ],
        )?;
        Ok(())
    }

    pub fn enqueue_pending(&self, item: &UrlItem) -> Result<()> {
        self.db.lock().unwrap().execute(
            "INSERT OR IGNORE INTO frontier (url, depth, parent_url) VALUES (?, ?, ?)",
            params![item.url, item.depth, null_if_empty(&item.parent_url)],
        )?;
        Ok(())
    }

    pub fn mark_done(&self, url: &str) -> Result<()> {
        self.db.lock().unwrap().execute("DELETE FROM frontier WHERE url = ?", params![url])?;
        Ok(())
    }

    pub fn load_pending(&self) -> Result<Vec<UrlItem>> {
        let db = self.db.lock().unwrap();
        let mut stmt = db.prepare(
            "SELECT f.url, f.depth, COALESCE(f.parent_url, '')
             FROM frontier f
             WHERE NOT EXISTS (SELECT 1 FROM pages p WHERE p.url = f.url)
             ORDER BY f.depth, f.rowid",
        )?;
        let rows = stmt.query_map([], |r| Ok(UrlItem { url: r.get(0)?, depth: r.get(1)?, parent_url: r.get(2)? }))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn completed_urls(&self) -> Result<Vec<String>> {
        let db = self.db.lock().unwrap();
        let mut stmt = db.prepare("SELECT url FROM pages")?;
        let rows = stmt.query_map([], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn all_links(&self) -> Result<Vec<LinkRow>> {
        let db = self.db.lock().unwrap();
        let mut stmt = db.prepare("SELECT source_url, target_url, COALESCE(anchor_text, '') FROM links ORDER BY id")?;
        let rows = stmt
            .query_map([], |r| Ok(LinkRow { source_url: r.get(0)?, target_url: r.get(1)?, anchor_text: r.get(2)? }))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn save_meta_tags(&self, url: &str, tags: &HashMap<String, String>) -> Result<()> {
        let mut db = self.db.lock().unwrap();
        let tx = db.transaction()?;
        tx.execute("DELETE FROM meta_tags WHERE url = ?", params![url])?;
        for (name, content) in tags {
            tx.execute("INSERT INTO meta_tags (url, name, content) VALUES (?, ?, ?)", params![url, name, content])?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn save_structured_data(&self, url: &str, json: &str) -> Result<()> {
        let mut db = self.db.lock().unwrap();
        let tx = db.transaction()?;
        tx.execute("DELETE FROM structured_data WHERE url = ?", params![url])?;
        tx.execute("INSERT INTO structured_data (url, json_data) VALUES (?, ?)", params![url, json])?;
        tx.commit()?;
        Ok(())
    }

    /// Replace the outgoing edges of `source`.
    pub fn save_links(&self, source: &str, links: &[Link]) -> Result<()> {
        let mut db = self.db.lock().unwrap();
        let tx = db.transaction()?;
        tx.execute("DELETE FROM links WHERE source_url = ?", params![source])?;
        for l in links.iter().filter(|l| !l.target_url.is_empty()) {
            tx.execute(
                "INSERT OR IGNORE INTO links (source_url, target_url, anchor_text) VALUES (?, ?, ?)",
                params![source, l.target_url, l.anchor_text],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Pages filtered by optional `status_code` / `depth` equality.
    pub fn query_pages(&self, status_code: Option<i64>, depth: Option<i64>) -> Result<Vec<PageResult>> {
        let mut q = String::from(
            "SELECT url, depth, status_code, content_length, title, link_count, crawled_at, error, meta_description,
                    meta_keywords, image_count, script_count, content_hash FROM pages WHERE 1=1",
        );
        let mut args: Vec<i64> = Vec::new();
        if let Some(s) = status_code {
            q.push_str(" AND status_code = ?");
            args.push(s);
        }
        if let Some(d) = depth {
            q.push_str(" AND depth = ?");
            args.push(d);
        }
        let db = self.db.lock().unwrap();
        let mut stmt = db.prepare(&q)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(args), |r| {
            let crawled: Option<String> = r.get(6)?;
            Ok(PageResult {
                url: r.get(0)?,
                depth: r.get(1)?,
                status_code: r.get::<_, Option<i64>>(2)?.unwrap_or(0),
                content_length: r.get::<_, Option<i64>>(3)?.unwrap_or(0),
                title: r.get::<_, Option<String>>(4)?.unwrap_or_default(),
                link_count: r.get::<_, Option<i64>>(5)?.unwrap_or(0),
                crawled_at: crawled
                    .and_then(|s| DateTime::parse_from_rfc3339(&s).ok())
                    .map(|d| d.with_timezone(&Utc))
                    .unwrap_or_else(crate::types::zero_time),
                error: r.get::<_, Option<String>>(7)?.unwrap_or_default(),
                meta_description: r.get::<_, Option<String>>(8)?.unwrap_or_default(),
                meta_keywords: r.get::<_, Option<String>>(9)?.unwrap_or_default(),
                image_count: r.get::<_, Option<i64>>(10)?.unwrap_or(0),
                script_count: r.get::<_, Option<i64>>(11)?.unwrap_or(0),
                content_hash: r.get::<_, Option<String>>(12)?.unwrap_or_default(),
            })
        })?;
        Ok(rows.filter_map(|r| r.ok()).collect())
    }

    /// `(total, successful, failed)` page counts.
    pub fn stats(&self) -> Result<(i64, i64, i64)> {
        let db = self.db.lock().unwrap();
        let total = db.query_row("SELECT COUNT(*) FROM pages", [], |r| r.get(0))?;
        let ok = db.query_row("SELECT COUNT(*) FROM pages WHERE status_code = 200", [], |r| r.get(0))?;
        let failed =
            db.query_row("SELECT COUNT(*) FROM pages WHERE status_code != 200 OR error IS NOT NULL", [], |r| r.get(0))?;
        Ok((total, ok, failed))
    }

    pub fn close(self) {}
}

fn scan_search(r: &rusqlite::Row) -> rusqlite::Result<SearchResult> {
    Ok(SearchResult { url: r.get(0)?, title: r.get(1)?, meta_description: r.get(2)?, score: r.get(3)? })
}

fn add_column_if_missing(db: &Connection, table: &str, column: &str, decl: &str) -> Result<()> {
    let mut stmt = db.prepare(&format!("PRAGMA table_info({table})"))?;
    let names: Vec<String> = stmt.query_map([], |r| r.get::<_, String>(1))?.collect::<rusqlite::Result<_>>()?;
    if names.iter().any(|n| n == column) {
        return Ok(());
    }
    db.execute(&format!("ALTER TABLE {table} ADD COLUMN {column} {decl}"), [])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn open(dir: &tempfile::TempDir) -> SqliteStorage {
        SqliteStorage::new(dir.path().join("crawl.db")).unwrap()
    }

    fn page(url: &str) -> PageResult {
        PageResult { url: url.into(), status_code: 200, crawled_at: Utc::now(), ..Default::default() }
    }

    #[test]
    fn new_and_save_page_roundtrip() {
        let d = tempfile::tempdir().unwrap();
        let s = open(&d);
        let now = Utc.with_ymd_and_hms(2026, 1, 2, 3, 4, 5).unwrap();
        let p = PageResult {
            url: "https://example.com".into(),
            depth: 1,
            status_code: 200,
            content_length: 1024,
            title: "Example".into(),
            link_count: 3,
            crawled_at: now,
            meta_description: "desc".into(),
            meta_keywords: "k".into(),
            image_count: 2,
            script_count: 1,
            content_hash: "abc".into(),
            ..Default::default()
        };
        s.save_page(&p).unwrap();
        let got = s.query_pages(Some(200), None).unwrap();
        assert_eq!(got, vec![p.clone()]);
        // upsert
        let mut p2 = p.clone();
        p2.title = "New".into();
        s.save_page(&p2).unwrap();
        let all = s.query_pages(None, None).unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].title, "New");
        assert!(s.query_pages(None, Some(5)).unwrap().is_empty());
        // Like the Go original, an empty error is stored as "" (not NULL), so every page counts as failed.
        assert_eq!(s.stats().unwrap(), (1, 1, 1));
    }

    #[test]
    fn frontier_pending_skips_completed() {
        let d = tempfile::tempdir().unwrap();
        let s = open(&d);
        for (i, u) in ["https://x.test/", "https://x.test/a", "https://x.test/b"].iter().enumerate() {
            s.enqueue_pending(&UrlItem::new(*u, i as i64)).unwrap();
        }
        s.enqueue_pending(&UrlItem::new("https://x.test/a", 9)).unwrap(); // ignored duplicate
        let mut home = page("https://x.test/");
        home.content_hash = "abc".into();
        s.save_page(&home).unwrap();
        s.mark_done("https://x.test/").unwrap();
        s.save_page(&page("https://x.test/b")).unwrap(); // saved but never marked done
        let pending = s.load_pending().unwrap();
        assert_eq!(pending, vec![UrlItem::new("https://x.test/a", 1)]);
        let pages = s.query_pages(Some(200), None).unwrap();
        assert_eq!(pages.iter().find(|p| p.url == "https://x.test/").unwrap().content_hash, "abc");
    }

    #[test]
    fn content_hash_migration() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("old.db");
        let c = Connection::open(&path).unwrap();
        c.execute(
            "CREATE TABLE pages (id INTEGER PRIMARY KEY AUTOINCREMENT, url TEXT UNIQUE NOT NULL, depth INTEGER NOT NULL,
             status_code INTEGER, content_length INTEGER, title TEXT, link_count INTEGER, crawled_at TIMESTAMP, error TEXT,
             meta_description TEXT, meta_keywords TEXT, image_count INTEGER, script_count INTEGER)",
            [],
        )
        .unwrap();
        drop(c);
        let s = SqliteStorage::new(&path).unwrap();
        let mut p = page("https://x.test/");
        p.content_hash = "h".into();
        s.save_page(&p).unwrap();
    }

    fn seed(d: &tempfile::TempDir) -> SqliteStorage {
        let s = open(d);
        for (u, t, md, mk) in [
            ("https://a.test/go", "Golang crawler guide", "Concurrency in Go", ""),
            ("https://a.test/rust", "Rust book", "Mentions golang once", ""),
            ("https://a.test/py", "Python tips", "", "scripting"),
        ] {
            let mut p = page(u);
            p.title = t.into();
            p.meta_description = md.into();
            p.meta_keywords = mk.into();
            s.save_page(&p).unwrap();
        }
        s
    }

    #[test]
    fn fts_enabled_and_ranks_title_first() {
        let d = tempfile::tempdir().unwrap();
        let s = seed(&d);
        assert!(s.fts_enabled(), "bundled SQLite must provide FTS5");
        let res = s.search("golang", 10).unwrap();
        assert_eq!(res.len(), 2);
        assert_eq!(res[0].url, "https://a.test/go");
        assert!(res[0].score >= res[1].score);
    }

    #[test]
    fn like_fallback_ranks_title_first() {
        let d = tempfile::tempdir().unwrap();
        let mut s = seed(&d);
        s.disable_fts();
        let res = s.search("golang", 10).unwrap();
        assert_eq!(res.len(), 2);
        assert_eq!(res[0].url, "https://a.test/go");
        assert_eq!(res[0].score, 10.0);
        assert_eq!(res[1].score, 3.0);
    }

    #[test]
    fn search_sees_incremental_updates() {
        let d = tempfile::tempdir().unwrap();
        let s = seed(&d);
        let mut p = page("https://a.test/py");
        p.title = "Python and golang interop".into();
        s.save_page(&p).unwrap();
        let res = s.search("interop", 10).unwrap();
        assert_eq!(res.len(), 1);
        assert_eq!(res[0].url, "https://a.test/py");
        assert!(s.search("tips", 10).unwrap().is_empty());
    }

    #[test]
    fn search_empty_and_syntax_safe() {
        let d = tempfile::tempdir().unwrap();
        let s = seed(&d);
        assert!(s.search("   ", 10).unwrap().is_empty());
        assert!(s.search("c++ \"AND\" title:", 10).is_ok());
    }

    #[test]
    fn search_backfills_existing_db() {
        let d = tempfile::tempdir().unwrap();
        {
            let s = open(&d);
            let mut p = page("https://b.test");
            p.title = "Backfill me".into();
            s.save_page(&p).unwrap();
        }
        let s = open(&d);
        assert_eq!(s.search("backfill", 5).unwrap().len(), 1);
    }

    #[test]
    fn meta_tags_replaced_on_recrawl() {
        let d = tempfile::tempdir().unwrap();
        let s = open(&d);
        s.save_page(&page("https://x.test/")).unwrap();
        let mut m = HashMap::new();
        m.insert("a".to_string(), "1".to_string());
        m.insert("b".to_string(), "2".to_string());
        s.save_meta_tags("https://x.test/", &m).unwrap();
        m.remove("b");
        s.save_meta_tags("https://x.test/", &m).unwrap();
        let n: i64 = s.db.lock().unwrap().query_row("SELECT COUNT(*) FROM meta_tags", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 1);
        s.save_structured_data("https://x.test/", "{}").unwrap();
        s.save_structured_data("https://x.test/", "{\"a\":1}").unwrap();
        let n: i64 = s.db.lock().unwrap().query_row("SELECT COUNT(*) FROM structured_data", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 1);
    }

    #[test]
    fn save_links_replaces_by_source() {
        let d = tempfile::tempdir().unwrap();
        let s = open(&d);
        s.save_page(&page("https://x.test/")).unwrap();
        let l = |t: &str| Link { target_url: t.into(), anchor_text: String::new() };
        s.save_links("https://x.test/", &[l("https://x.test/a"), l("https://x.test/b"), l("")]).unwrap();
        assert_eq!(s.all_links().unwrap().len(), 2);
        s.save_links("https://x.test/", &[l("https://x.test/c")]).unwrap();
        let links = s.all_links().unwrap();
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].target_url, "https://x.test/c");
    }

    #[test]
    fn completed_urls_lists_pages() {
        let d = tempfile::tempdir().unwrap();
        let s = open(&d);
        s.save_page(&page("https://x.test/")).unwrap();
        assert_eq!(s.completed_urls().unwrap(), ["https://x.test/"]);
    }
}
