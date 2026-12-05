# Go → Rust parity

The Go implementation is preserved at git tag `go-final` (commit 4078b55). The `parity` CI job builds that tag
(`-tags sqlite_fts5`) and the Rust binary, runs 18 scenarios against the same local fixture server, and fails the build
on any difference. Run it yourself:

```
cargo build --release
cargo run -p parity --release -- --go <go-binary> --rust target/release/gogogoscraper --table [--chrome]
```

## Scenarios

| # | Scenario | What is compared |
|---|---|---|
| 1 | flag-surface | every subcommand's flags and defaults (`--help`) |
| 2 | cli-errors | error exit codes and messages |
| 3 | crawl-jsonl | summary line, `sitemap.jsonl` rows, fetched paths, `config.json` keys |
| 4 | crawl-sqlite | pages/links/frontier tables, `search` (FTS5) output |
| 5 | url-normalize | link extraction + normalization on a corpus of odd hrefs |
| 6 | scope-limits | `--crawl-external-links`, `--max-depth 0`, `--max-pages 1` |
| 7 | robots | Disallow, Crawl-delay, custom `--user-agent` |
| 8 | seed-sitemap | sitemap, nested sitemap and robots `Sitemap:` seeding |
| 9 | weighted-nav | `--enable-weighted-nav` link selection |
| 10 | personas-headers | `--enable-personas`, header rotation |
| 11 | exports | `export-sitemap` (byte-identical XML), `export-parquet` (schema + rows) |
| 12 | parquet-sqlite | `export-parquet --links` from a real SQLite crawl |
| 13 | resume | interrupt then `resume`, every URL fetched once |
| 14 | resume-go-to-rust | Go-written data dir resumed by Rust |
| 15 | resume-rust-to-go | Rust-written data dir resumed by Go (bloom file excluded, see below) |
| 16 | metrics | Prometheus metric names/HELP/TYPE |
| 17 | retry-5xx | retry count and error row on persistent 503 |
| 18 | js-render | links created by JavaScript (headless Chrome, `--chrome`) |

## Intentional differences

- **Go deadlock fixed.** In Go, `RecordFailure` deadlocked when a host was unreachable under `--crawl-external-links`
  (a lock was re-taken). Rust does not hang. The parity scenario therefore uses a reachable second host name
  (`localhost` vs `127.0.0.1`).
- **Bloom filter file format.** `seen.bloom` is a Rust-specific format. Go cannot read it (Go panics), so the
  rust→go resume scenario deletes it first; the frontier in SQLite is what resume relies on.
- **FTS5 always on.** Go needs `-tags sqlite_fts5`; Rust always bundles it.
- **Brotli.** Rust decodes brotli responses; Go (without the header it advertised) did not.

## NOT verified

- Behaviour against live third-party sites beyond the `example.com` HTTPS smoke test in `scripts/e2e.sh`.
- macOS runtime beyond `cargo test` (no crawl parity run on macOS).
