# Go Go Go Scraper (Rust)

[![CI](https://github.com/BenjaminSRussell/go_go_go/actions/workflows/ci.yml/badge.svg)](https://github.com/BenjaminSRussell/go_go_go/actions/workflows/ci.yml)

A high-performance web crawler written in Rust (ported from Go; see [Rust port](#rust-port)) with advanced anti-bot evasion capabilities. Optimized for URL discovery, data extraction, and sitemap generation.

## Features

### Core Capabilities
- **Concurrent Crawling**: Configurable worker pools (default: 256 workers)
- **Smart URL Discovery**: Multiple seeding strategies (sitemap, Certificate Transparency, Common Crawl)
- **Politeness**: Per-host rate limiting with configurable delays
- **Deduplication**: Bloom filter-based URL deduplication (handles 100M+ URLs)
- **Resume Support**: Save and resume crawl state
- **Robot Exclusion**: Respects robots.txt by default
- **Sitemap Export**: Generate XML sitemaps from crawl results

### Advanced Features

**Ethical Use Warning**: These features are designed for legitimate web scraping with permission, security testing with authorization, or educational purposes. Always respect robots.txt and website terms of service.

- **TLS Fingerprinting**: Browser TLS profile names and matching header sets (as in the Go original, the TLS handshake itself is not yet impersonated)
- **Browser Header Rotation**: Rotates complete, matching browser header sets (User-Agent + 15+ additional headers) to appear as real users
- **JavaScript Rendering**: Headless Chrome integration (`headless_chrome`) for SPA/React/Vue sites
- **Intelligent Retry Logic**: Exponential backoff with per-host tracking for 429/5xx errors
- **Advanced HTML Parsing**: CSS selector-based extraction with `goquery` for structured data
- **SQLite Storage**: Queryable database storage with full-text search and analytics
- **Persona Management**: Session-based crawling with behavioral delays and fingerprint consistency

## Installation

```bash
# Clone the repository
git clone https://github.com/BenjaminSRussell/go_go_go.git
cd go_go_go

# Build, then copy the binary into bin/ (gitignored) to match the examples below
cargo build --release
mkdir -p bin && cp target/release/gogogoscraper bin/
```

Crawl dumps (`data/`, `test_crawl*`) and the compiled binary are gitignored — do not commit them.

## Usage

### Basic Crawl

```bash
./bin/gogogoscraper crawl --start-url https://example.com
```

### Advanced Crawl with Enhanced Features

```bash
# Enable all advanced features
./bin/gogogoscraper crawl \
  --start-url https://example.com \
  --workers 64 \
  --timeout 15 \
  --enable-tls-fingerprint \
  --enable-js-rendering \
  --enable-sqlite \
  --use-header-rotation \
  --max-retries 5
```

### Focused Crawl (Respectful Mode)

```bash
# Conservative settings that respect rate limits
./bin/gogogoscraper crawl \
  --start-url https://example.com \
  --workers 32 \
  --timeout 30 \
  --seeding-strategy sitemap \
  --max-retries 2
```

### Data Extraction Crawl

```bash
# Use SQLite for queryable data
./bin/gogogoscraper crawl \
  --start-url https://example.com \
  --enable-sqlite \
  --enable-js-rendering \
  --seeding-strategy sitemap
```

## Command-Line Options

### Basic Options

| Flag | Default | Description |
|------|---------|-------------|
| `--start-url` | required | Starting URL |
| `--workers` | 256 | Number of concurrent workers |
| `--timeout` | 20 | Request timeout in seconds |
| `--data-dir` | ./data | Storage location |
| `--seeding-strategy` | all | URL discovery: none/sitemap/ct/commoncrawl/all |
| `--ignore-robots` | false | Skip robots.txt (not recommended) |
| `--user-agent` | GoGoGoBot/1.0 | UA sent on every request and matched against robots.txt groups; overrides header rotation/personas |
| `--per-host-concurrency` | 2 | Max simultaneous requests to one host |
| `--max-retries` | 3 | Maximum retry attempts per URL |

### Advanced Options

| Flag | Default | Description |
|------|---------|-------------|
| `--enable-tls-fingerprint` | false | Mimic browser TLS fingerprints (bypass JA3 detection) |
| `--enable-js-rendering` | false | Render JavaScript with headless Chrome |
| `--enable-sqlite` | false | Use SQLite instead of JSONL for queryable data |
| `--use-header-rotation` | true | Rotate realistic browser headers |
| `--enable-personas` | false | Enable persona-based crawling with session persistence |
| `--enable-weighted-nav` | false | Use weighted navigation (prefer visible/important links) |

## Advanced Features Explained

### 1. TLS Fingerprinting

**Problem**: WAFs check your TLS fingerprint (JA3), not just User-Agent.

**Status**: profile names and matching headers only; real TLS handshake impersonation is not implemented (it was not wired in the Go original either).

```bash
--enable-tls-fingerprint
```

Automatically rotates between Chrome, Firefox, Safari, and Edge fingerprints.

### 2. Browser Header Rotation

**Problem**: WAFs check 15+ headers, not just User-Agent.

**Solution**: Rotates complete, matching header sets:
- User-Agent
- Accept
- Accept-Language
- Accept-Encoding
- Sec-Ch-Ua (Chromium)
- Sec-Ch-Ua-Platform
- Sec-Fetch-* headers
- And more...

```bash
--use-header-rotation=true
```

TLS profile, headers, and User-Agent always match (e.g., Chrome TLS = Chrome headers).

### 3. JavaScript Rendering

**Problem**: SPA frameworks (React, Vue, Angular) render content client-side.

**Solution**: Hybrid escalation system:
1. Fast HTTP fetch first
2. Check if JS-heavy (< 500 bytes or has `<div id="root">`)
3. Escalate to headless Chrome pool
4. Render JS and extract final HTML

```bash
--enable-js-rendering
```

**Performance**: Only renders pages that need it (~5-10% of pages).

**Operations notes** (`internal/renderer`):

| Flag | Default | Effect |
|------|---------|--------|
| `--js-max-tabs` | 4 | Hard cap on concurrent Chrome tabs; extra renders wait (up to the page timeout) for a slot |
| `--js-idle-timeout` | 60s | Chrome is shut down after this long with no renders and relaunched on demand, so long HTTP-only stretches don't hold Chrome memory |
| `--chrome-flag` | — | Extra Chrome switches, repeatable (`--chrome-flag=window-size=1280,800`) |

Chrome always runs headless with `--no-sandbox --disable-dev-shm-usage --disable-gpu`.
Each tab uses roughly 100–300 MB; size `--js-max-tabs` to available RAM. Render,
failure, launch and idle-shutdown counts are printed when the crawl closes.

### 4. SQLite Storage

**Problem**: JSONL is write-only, can't query data.

**Solution**: SQLite with full schema:
- `pages` table: URL, status, title, content length, etc.
- `links` table: Source → target relationships
- `meta_tags` table: SEO metadata
- `structured_data` table: JSON-LD data

```bash
--enable-sqlite
```

Query examples:
```sql
-- Find all 404s
SELECT url FROM pages WHERE status_code = 404;

-- Most linked pages
SELECT target_url, COUNT(*) as count FROM links
GROUP BY target_url ORDER BY count DESC LIMIT 10;

-- Pages with specific meta tag
SELECT url FROM meta_tags WHERE name = 'og:type' AND content = 'article';
```

**Full-text search** (#8). `pages_fts` is an FTS5 index over `title`,
`meta_description` and `meta_keywords`, kept in sync by triggers and backfilled
when first created. The bundled SQLite always includes FTS5; if a database ever lacks it, `search`
falls back to a weighted LIKE scan.

```bash
./bin/gogogoscraper search "pricing page" --data-dir ./data --limit 10
```

```sql
-- Ranked search directly in SQL (title weighted highest)
SELECT p.url, p.title, -bm25(pages_fts, 0.0, 10.0, 3.0, 1.0) AS score
FROM pages_fts JOIN pages p ON p.id = pages_fts.rowid
WHERE pages_fts MATCH 'pricing' ORDER BY score DESC LIMIT 10;
```

### 5. Intelligent Retry Logic

**Automatic features** (no flag needed):
- Exponential backoff: 1s → 2s → 4s → 8s
- Per-host tracking (doesn't slow down other hosts)
- Aggressive backoff for 429 (rate limit)
- Jitter (±20%) to avoid thundering herd

**Behavior**:
- 429: 2x backoff duration
- 5xx: Standard backoff
- Network errors: Retry with backoff
- 4xx (except 429): No retry

## Crawl State, Resume & Parquet Export

With `--enable-sqlite`, `data/crawl.db` is the queryable crawl state:

| Table | Contents |
|-------|----------|
| `pages` | one row per fetched URL: status, length, title, `content_hash` (SHA-256 of the body, for dedupe), `crawled_at`, error |
| `links` | link graph (`source_url`, `target_url`) |
| `frontier` | pending URLs (enqueued, not yet saved to `pages`) |

**Resume**: `gogogoscraper resume --data-dir ./data` reloads the pending frontier from `crawl.db` and skips every URL already in `pages`, so an interrupted crawl (Ctrl-C, `--max-pages`, crash) picks up where it stopped without refetching.

**Parquet export** (DuckDB / pandas / Spark):

```bash
./bin/gogogoscraper export-parquet --data-dir ./data --output pages.parquet --links links.parquet
duckdb -c "SELECT status_code, count(*) FROM 'pages.parquet' GROUP BY 1"
duckdb -c "SELECT content_hash, count(*) n FROM 'pages.parquet' GROUP BY 1 HAVING n > 1"  -- duplicate content
```

Without `crawl.db`, pages are exported from `sitemap.jsonl` (the links file needs `--enable-sqlite`).

## Polite Crawling

By default the crawler behaves as a well-mannered bot:

- **robots.txt**: fetched once per origin and cached. `Disallow` rules for our agent are honored; skipped URLs log `[robots] skip <url>: disallowed for <agent>`. A 404 or unreachable robots.txt means allow-all; a 5xx means disallow-all (RFC 9309).
- **Crawl-Delay**: honored per host. Request *start times* to the same host are spaced by at least the delay, regardless of `--workers` or `--per-host-concurrency`.
- **Per-host concurrency**: `--per-host-concurrency` (default 2) caps simultaneous requests to one host, so a large `--workers` pool spreads across hosts instead of hammering one.
- **User-Agent**: `--user-agent "MyBot/1.0 (+https://example.com/bot)"` sets the identity sent on every request. The product token before `/` (`MyBot`) is what robots.txt groups are matched against. Header rotation and personas send browser UAs and are matched against the default `GoGoGoBot` token unless `--user-agent` is set.

```bash
./bin/gogogoscraper crawl --start-url https://example.com \
  --user-agent "MyBot/1.0 (+https://example.com/bot)" \
  --use-header-rotation=false --per-host-concurrency 1 --workers 16
```

`--ignore-robots` disables both robots.txt and Crawl-Delay handling; only use it on sites you are authorized to test.

## Seeding Strategies

| Strategy | Description | Best For |
|----------|-------------|----------|
| `none` | Only start URL | Single page testing |
| `sitemap` | Discover from sitemap.xml | Fast, focused crawls |
| `ct` | Certificate Transparency logs | Subdomain discovery |
| `commoncrawl` | Query Common Crawl index | Historical URL discovery |
| `all` | Use all methods | Maximum coverage |

## Output Formats

### JSONL (Default)

Location: `./data/sitemap.jsonl`

```json
{"url":"https://example.com/","depth":0,"status_code":200,"content_length":1024,"title":"Example","link_count":5,"crawled_at":"2025-01-01T12:00:00Z"}
```

### SQLite (with `--enable-sqlite`)

Location: `./data/crawl.db`

Tables: `pages`, `links`, `meta_tags`, `structured_data`

Query with any SQLite client:
```bash
sqlite3 ./data/crawl.db "SELECT * FROM pages WHERE status_code = 200 LIMIT 10"
```

### XML Sitemap

```bash
./bin/gogogoscraper export-sitemap --data-dir ./data --output sitemap.xml
```

## Performance & Recommendations

### Network-Bound Performance

Typical: 50-200 URLs/minute (depends on page size)

**Why slow?** Network I/O is the bottleneck:
- Page download: 700-900ms (70-90%)
- Network RTT: 50-150ms (10-20%)
- Processing: < 50ms (< 5%)

### Recommended Settings

```bash
# Fast focused crawl (respects servers)
./bin/gogogoscraper crawl \
  --start-url https://example.com \
  --workers 64 \
  --timeout 10 \
  --seeding-strategy sitemap \
  --max-retries 2

# Maximum features (for authorized testing)
./bin/gogogoscraper crawl \
  --start-url https://example.com \
  --workers 32 \
  --enable-tls-fingerprint \
  --enable-js-rendering \
  --enable-personas \
  --use-header-rotation \
  --max-retries 5

# Data extraction (queryable results)
./bin/gogogoscraper crawl \
  --start-url https://example.com \
  --enable-sqlite \
  --enable-js-rendering \
  --seeding-strategy all
```

## Architecture

### Components

```
src/
├── crawler/         # Crawler engine: worker pool, frontier (Bloom), robots.txt, politeness, metrics
├── parser.rs        # HTML parsing with `scraper` (CSS selectors) + Go-compatible URL normalization
├── http/            # Header profiles, TLS profile names, retry/backoff
├── renderer/        # Headless Chrome (`headless_chrome`) with a capped tab pool
├── persona.rs       # Persona management for behavioral crawling
├── navigation.rs    # Weighted navigation strategies
├── seeding/         # URL discovery strategies
├── storage/         # JSONL and SQLite (FTS5) storage
├── export/          # sitemap(+index), Parquet, JSON/CSV
├── cli.rs           # clap CLI
└── types.rs         # Shared types
parity/              # Go-vs-Rust parity harness (see below)
scripts/e2e.sh       # end-to-end script run in CI
```

### Key Design Patterns

- **Worker Pool**: Semaphore-based concurrency control
- **Round-Robin Scheduling**: Fair host distribution
- **Bloom Filters**: Memory-efficient deduplication
- **Per-Host Backoff**: Intelligent retry without global slowdown
- **Hybrid Rendering**: Fast HTTP + selective JS rendering

## Ethical Use Guidelines

This tool includes powerful anti-bot features. Use responsibly:

**Allowed**:
- Scraping with explicit permission
- Authorized penetration testing
- Security research with consent
- Educational purposes
- Your own websites

**Not Allowed**:
- Bypassing rate limits without permission
- Ignoring robots.txt (without good reason)
- DDoS or mass targeting
- Scraping copyrighted content
- Violating terms of service

**Always**:
1. Respect `robots.txt` (use `--ignore-robots` sparingly)
2. Use reasonable worker counts (< 100 for most sites)
3. Honor rate limiting (don't disable retry backoff)
4. Identify your bot (User-Agent includes "GoGoGoBot")

## Troubleshooting

| Issue | Cause | Solution |
|-------|-------|----------|
| Slow crawling | Normal - network I/O bound | Expected behavior |
| Many timeouts | Unreachable hosts from CT logs | Use `--seeding-strategy sitemap` |
| High memory | Too many workers × large pages | Reduce `--workers` to 32-64 |
| 429 errors | Rate limited | Reduce workers, increase delays |
| Empty results | JS-rendered content | Enable `--enable-js-rendering` |

## Comparison with Rust Scraper

### Advantages

- **Native Concurrency**: Goroutines are lighter than async tasks
- **Better Tooling**: Excellent HTML parsing and HTTP libraries
- **Simpler Architecture**: Less boilerplate than Rust
- **Faster Development**: Easier to add features
- **Anti-Bot Evasion**: More advanced fingerprinting

### Trade-offs

- Slightly higher memory usage (but still efficient)

## Rust port

This project was converted from Go to Rust. The original Go sources are preserved at the git tag
`go-final`; CI builds that tag and runs it side by side with the Rust binary on identical inputs
(`parity/`, workflow `Rust` → job `parity`) and fails on any behavioural difference. Intentional
differences are listed in `PARITY.md`.

## Development

```bash
# Build
cargo build --release

# Test, lint, format
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all

# Run
cargo run --release -- crawl --start-url https://example.com
```

## License

MIT License - Use responsibly

## Contributing

Contributions welcome! Please:
1. Respect ethical guidelines
2. Add tests for new features
3. Update documentation
4. Run `cargo fmt`, `cargo clippy -- -D warnings` and `cargo test`

## Disclaimer

This tool is provided for educational and authorized testing purposes only. The authors are not responsible for misuse. Always obtain permission before scraping websites and respect robots.txt.

## Resume & bloom dedupe

On crawl completion the frontier writes `data/seen.bloom`. `resume` loads it (soft-fail + rebuild log if corrupt) so previously seen URLs are not re-enqueued.

## Prometheus metrics

Pass `--metrics-addr :9090` to expose `/metrics` during a crawl (off by default). Series: `gogogo_pages_fetched_total`, `gogogo_http_responses_total{class=}`, `gogogo_retries_total`, `gogogo_frontier_size`, `gogogo_active_workers`.

