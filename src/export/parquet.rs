//! Parquet export of pages (and the link graph) for DuckDB/pandas/Spark.
use crate::storage::{SqliteStorage, Storage};
use crate::types::PageResult;
use anyhow::{Context, Result, bail};
use arrow_array::{ArrayRef, Int32Array, Int64Array, RecordBatch, StringArray, TimestampMillisecondArray};
use arrow_schema::{DataType, Field, Schema, TimeUnit};
use parquet::arrow::ArrowWriter;
use parquet::basic::{Compression, ZstdLevel};
use parquet::file::properties::WriterProperties;
use std::fs::{self, File};
use std::path::Path;
use std::sync::Arc;

#[derive(Debug, Clone, Default)]
pub struct ParquetConfig {
    pub data_dir: String,
    pub pages_file: String,
    pub links_file: String,
}

#[derive(Debug, Clone, Default)]
pub struct ParquetStats {
    pub pages: usize,
    pub links: usize,
    pub source: String,
}

fn opt(s: &str) -> Option<&str> {
    if s.is_empty() { None } else { Some(s) }
}

pub fn pages_schema() -> Schema {
    Schema::new(vec![
        Field::new("url", DataType::Utf8, false),
        Field::new("depth", DataType::Int32, false),
        Field::new("status_code", DataType::Int32, false),
        Field::new("content_length", DataType::Int64, false),
        Field::new("content_hash", DataType::Utf8, true),
        Field::new("title", DataType::Utf8, true),
        Field::new("link_count", DataType::Int32, false),
        Field::new("crawled_at", DataType::Timestamp(TimeUnit::Millisecond, Some("UTC".into())), false),
        Field::new("error", DataType::Utf8, true),
        Field::new("meta_description", DataType::Utf8, true),
    ])
}

pub fn links_schema() -> Schema {
    Schema::new(vec![
        Field::new("from_url", DataType::Utf8, false),
        Field::new("to_url", DataType::Utf8, false),
        Field::new("anchor_text", DataType::Utf8, true),
    ])
}

fn write_batch(path: &str, schema: Schema, cols: Vec<ArrayRef>) -> Result<()> {
    if let Some(dir) = Path::new(path).parent().filter(|d| !d.as_os_str().is_empty()) {
        fs::create_dir_all(dir)?;
    }
    let schema = Arc::new(schema);
    let batch = RecordBatch::try_new(schema.clone(), cols)?;
    let props = WriterProperties::builder().set_compression(Compression::ZSTD(ZstdLevel::default())).build();
    let file = File::create(path).with_context(|| format!("write {path}"))?;
    let mut w = ArrowWriter::try_new(file, schema, Some(props)).with_context(|| format!("write {path}"))?;
    w.write(&batch)?;
    w.close().with_context(|| format!("write {path}"))?;
    Ok(())
}

fn write_pages(path: &str, rows: &[PageResult]) -> Result<()> {
    let cols: Vec<ArrayRef> = vec![
        Arc::new(StringArray::from_iter_values(rows.iter().map(|r| r.url.as_str()))),
        Arc::new(Int32Array::from_iter_values(rows.iter().map(|r| r.depth as i32))),
        Arc::new(Int32Array::from_iter_values(rows.iter().map(|r| r.status_code as i32))),
        Arc::new(Int64Array::from_iter_values(rows.iter().map(|r| r.content_length))),
        Arc::new(rows.iter().map(|r| opt(&r.content_hash)).collect::<StringArray>()),
        Arc::new(rows.iter().map(|r| opt(&r.title)).collect::<StringArray>()),
        Arc::new(Int32Array::from_iter_values(rows.iter().map(|r| r.link_count as i32))),
        Arc::new(
            TimestampMillisecondArray::from_iter_values(rows.iter().map(|r| r.crawled_at.timestamp_millis()))
                .with_timezone("UTC"),
        ),
        Arc::new(rows.iter().map(|r| opt(&r.error)).collect::<StringArray>()),
        Arc::new(rows.iter().map(|r| opt(&r.meta_description)).collect::<StringArray>()),
    ];
    write_batch(path, pages_schema(), cols)
}

pub fn export_parquet(cfg: &ParquetConfig) -> Result<ParquetStats> {
    let mut stats = ParquetStats::default();
    if cfg.pages_file.is_empty() {
        bail!("pages output file is required");
    }
    let db_path = Path::new(&cfg.data_dir).join("crawl.db");
    let (results, links);
    if db_path.exists() {
        let db = SqliteStorage::new(&db_path).with_context(|| format!("open {}", db_path.display()))?;
        results = db.query_pages(None, None).context("read pages")?;
        links = if cfg.links_file.is_empty() { Vec::new() } else { db.all_links().context("read links")? };
        stats.source = db_path.to_string_lossy().into_owned();
    } else {
        let store = Storage::new(&cfg.data_dir).context("open data dir")?;
        results = store.load_results().context("read sitemap.jsonl")?;
        if !cfg.links_file.is_empty() {
            bail!("links export needs {} (crawl with --enable-sqlite)", db_path.display());
        }
        links = Vec::new();
        stats.source = Path::new(&cfg.data_dir).join("sitemap.jsonl").to_string_lossy().into_owned();
    }
    write_pages(&cfg.pages_file, &results)?;
    stats.pages = results.len();
    if !cfg.links_file.is_empty() {
        let cols: Vec<ArrayRef> = vec![
            Arc::new(StringArray::from_iter_values(links.iter().map(|l| l.source_url.as_str()))),
            Arc::new(StringArray::from_iter_values(links.iter().map(|l| l.target_url.as_str()))),
            Arc::new(links.iter().map(|l| opt(&l.anchor_text)).collect::<StringArray>()),
        ];
        write_batch(&cfg.links_file, links_schema(), cols)?;
        stats.links = links.len();
    }
    Ok(stats)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Link;
    use arrow_array::Array;
    use chrono::{TimeZone, Utc};
    use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;

    fn read(path: &Path) -> RecordBatch {
        let f = File::open(path).unwrap();
        let mut r = ParquetRecordBatchReaderBuilder::try_new(f).unwrap().build().unwrap();
        r.next().unwrap().unwrap()
    }

    #[test]
    fn export_from_sqlite() {
        let d = tempfile::tempdir().unwrap();
        let now = Utc.with_ymd_and_hms(2026, 1, 2, 3, 4, 5).unwrap();
        {
            let db = SqliteStorage::new(d.path().join("crawl.db")).unwrap();
            db.save_page(&PageResult {
                url: "https://x.test/".into(),
                status_code: 200,
                content_length: 10,
                content_hash: "h1".into(),
                title: "Home".into(),
                link_count: 2,
                crawled_at: now,
                ..Default::default()
            })
            .unwrap();
            db.save_page(&PageResult {
                url: "https://x.test/a".into(),
                depth: 1,
                status_code: 404,
                crawled_at: now,
                error: "non-200 status: 404".into(),
                ..Default::default()
            })
            .unwrap();
            let l = |t: &str| Link { target_url: t.into(), anchor_text: String::new() };
            db.save_links("https://x.test/", &[l("https://x.test/a"), l("https://x.test/b")]).unwrap();
        }
        let pages_out = d.path().join("out/pages.parquet");
        let links_out = d.path().join("out/links.parquet");
        let stats = export_parquet(&ParquetConfig {
            data_dir: d.path().to_string_lossy().into(),
            pages_file: pages_out.to_string_lossy().into(),
            links_file: links_out.to_string_lossy().into(),
        })
        .unwrap();
        assert_eq!((stats.pages, stats.links), (2, 2));
        let b = read(&pages_out);
        assert_eq!(b.num_rows(), 2);
        let urls = b.column_by_name("url").unwrap().as_any().downcast_ref::<StringArray>().unwrap();
        let status = b.column_by_name("status_code").unwrap().as_any().downcast_ref::<Int32Array>().unwrap();
        let hash = b.column_by_name("content_hash").unwrap().as_any().downcast_ref::<StringArray>().unwrap();
        let ts = b.column_by_name("crawled_at").unwrap().as_any().downcast_ref::<TimestampMillisecondArray>().unwrap();
        let i = (0..2).find(|i| urls.value(*i) == "https://x.test/").unwrap();
        assert_eq!((status.value(i), hash.value(i), ts.value(i)), (200, "h1", now.timestamp_millis()));
        let j = 1 - i;
        assert_eq!(status.value(j), 404);
        assert!(hash.is_null(j));
        let l = read(&links_out);
        let from = l.column_by_name("from_url").unwrap().as_any().downcast_ref::<StringArray>().unwrap();
        assert_eq!((l.num_rows(), from.value(0)), (2, "https://x.test/"));
    }

    #[test]
    fn links_require_sqlite() {
        let d = tempfile::tempdir().unwrap();
        let e = export_parquet(&ParquetConfig {
            data_dir: d.path().to_string_lossy().into(),
            pages_file: d.path().join("p.parquet").to_string_lossy().into(),
            links_file: d.path().join("l.parquet").to_string_lossy().into(),
        });
        assert!(e.is_err());
    }

    #[test]
    fn jsonl_fallback_and_required_output() {
        let d = tempfile::tempdir().unwrap();
        let s = Storage::new(d.path()).unwrap();
        s.save_result(&PageResult { url: "https://x.test/".into(), status_code: 200, ..Default::default() }).unwrap();
        s.close().unwrap();
        let out = d.path().join("p.parquet");
        let st = export_parquet(&ParquetConfig {
            data_dir: d.path().to_string_lossy().into(),
            pages_file: out.to_string_lossy().into(),
            links_file: String::new(),
        })
        .unwrap();
        assert_eq!(st.pages, 1);
        assert!(st.source.ends_with("sitemap.jsonl"));
        assert!(export_parquet(&ParquetConfig::default()).is_err());
    }
}
