# Rust Migration Plan

## Current stack

The repo is a Go web crawler (`github.com/BenjaminSRussell/go_go_go`, Go 1.24).
It has about 7,100 lines of Go across 50 files, including tests.

- CLI: cobra (`cmd/gogogoscraper`, `internal/cli`).
- Crawl engine: `internal/crawler` (`crawler.go` is about 850 lines). Worker pool, bloom-filter URL dedupe, per-host politeness, resume.
- Politeness: `politeness.go`, a per-host semaphore plus start-time spacing for robots.txt Crawl-Delay. Robots parsing uses `temoto/robotstxt`.
- Storage: `internal/storage/sqlite.go` (mattn/go-sqlite3, FTS5), and Parquet export via parquet-go.
- HTTP: `internal/http` (retry, header rotation, `refraction-networking/utls` for TLS fingerprint mimicry).
- Rendering: `internal/renderer` (chromedp, headless Chrome pool).
- Parsing: goquery (CSS selectors).
- Seeding: sitemap, Certificate Transparency, Common Crawl.
- CI: `.github/workflows/ci.yml` runs `go test ./...` and `go test -race ./internal/...`.

## What converts to Rust, and why

Rust fits the crawler's hot paths: concurrency, per-host rate limiting, dedupe, parsing and storage. Ownership and `async` make the shared state explicit, and a Rust build gives a single static binary.

| Go component | Rust target | Crate(s) | Phase |
|---|---|---|---|
| `politeness.go` (host governor, UA token) | `rust/src/lib.rs` | tokio | **1 (this branch)** |
| `frontier.go` (bloom dedupe, host queues) | frontier module | `bloomfilter` or `probabilistic-collections`, tokio | 2 |
| `parser/`, `navigation/` | parser module | `scraper` or `lol_html` | 2 |
| `storage/sqlite.go` | storage module | `rusqlite` (bundled, FTS5) | 2 |
| `export/parquet.go`, `export/sitemap.go` | export module | `parquet` or `arrow`, `quick-xml` | 3 |
| `http/` (retry, headers) | http module | `reqwest`, `backoff` or hand-rolled | 3 |
| `crawler/crawler.go` (worker pool, orchestration) | crawler binary | tokio, `futures` | 3 |
| `cli/`, `cmd/` | CLI binary | `clap` (derive) | 4 |
| `seeding/` | seeding module | `reqwest`, `quick-xml` | 4 |

## What stays, and why

- **Headless Chrome.** The browser itself stays external. `renderer/` drives Chrome through the DevTools protocol. Rust can drive it with `chromiumoxide`, but the browser binary and its process model are the same either way.
- **TLS fingerprint mimicry (`utls`).** No mature Rust equivalent exists. Options: `rquest` or BoringSSL bindings (`boring`). Until one is chosen and validated against JA3 targets, keep this feature behind a Go sidecar or leave it unported.

## Phase 1: this branch

- New crate at `rust/` (`gogogo-politeness`).
- `robots_agent_token`: the same product-token extraction as Go's `robotsAgentToken`.
- `HostGovernor`: a tokio `Semaphore` per host for concurrency, plus a `Mutex<Instant>` per host for start spacing. Go's `context` cancellation maps to dropping the future.
- Tests mirror `internal/crawler/politeness_test.go`: concurrency cap, start spacing, cancellation while a slot is held, and slot release after a cancelled wait.
- The Go code is unchanged. The change is additive.

## Build and test

```sh
cd rust
cargo test        # 6 tests: 2 unit, 4 integration
cargo clippy --all-targets
cargo fmt --check
```

The Go suite is unchanged: `go test ./...`.

## Risks

- **Behavioural drift.** The Go tests use real sleeps. Timing assertions can be flaky on loaded CI runners. The Rust tests allow a 5 ms slack and use `multi_thread` runtimes.
- **Crate maturity.** `chromiumoxide`, `parquet` and any `utls` replacement carry more risk than tokio, serde or rusqlite.
- **Dual maintenance.** Until Phase 3 lands, two implementations of the politeness logic can diverge. Add a shared fixture or conformance test before porting more logic.
- **Bloom sizing.** Go sizes the filter for 100M URLs at a 1% false-positive rate. The Rust port must match those parameters, or dedupe behaviour changes.
- **Resume compatibility.** SQLite frontier and Parquet outputs must stay readable by the Go binary during the transition.
