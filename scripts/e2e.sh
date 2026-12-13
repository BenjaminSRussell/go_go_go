#!/usr/bin/env bash
# End-to-end run of the real gogogoscraper binary. Usage: scripts/e2e.sh <path-to-binary>
set -euo pipefail
BIN=$(realpath "$1")
WORK=$(mktemp -d)
SITE="$WORK/site"
DATA="$WORK/data"
mkdir -p "$SITE/docs" "$SITE/blog"
PORT=18080

cat > "$SITE/index.html" <<HTML
<html><head><title>E2E Home</title></head><body>
<a href="/docs/intro.html">Intro</a> <a href="/blog/post.html?utm_source=x">Post</a> <a href="/missing.html">Gone</a>
<a href="https://external.invalid/x">external</a></body></html>
HTML
echo '<html><head><title>Intro to Rust crawling</title></head><body><a href="/">home</a><a href="/docs/deep.html">deep</a></body></html>' > "$SITE/docs/intro.html"
echo '<html><head><title>Blog post</title></head><body>post</body></html>' > "$SITE/blog/post.html"
echo '<html><head><title>Deep page</title></head><body>deep</body></html>' > "$SITE/docs/deep.html"
printf 'User-agent: *\nDisallow: /secret\n' > "$SITE/robots.txt"
cat > "$SITE/sitemap.xml" <<XML
<?xml version="1.0"?><urlset><url><loc>http://127.0.0.1:$PORT/docs/deep.html</loc></url></urlset>
XML

(cd "$SITE" && python3 -m http.server "$PORT" --bind 127.0.0.1 >/dev/null 2>&1) &
SERVER=$!
trap 'kill $SERVER 2>/dev/null || true' EXIT
for _ in $(seq 1 50); do curl -fs "http://127.0.0.1:$PORT/index.html" >/dev/null && break; sleep 0.1; done

echo "== crawl (SQLite + seeding)"
"$BIN" crawl --start-url "http://127.0.0.1:$PORT/" --data-dir "$DATA" --seeding-strategy sitemap \
  --workers 4 --max-depth 3 --enable-sqlite --per-host-concurrency 4 | tee "$WORK/crawl.out"
grep -q "Discovered: 3, Processed: 4, Errors: 1" "$WORK/crawl.out"

echo "== JSONL + SQLite contents (checked with sqlite3 and jq-free greps)"
test "$(wc -l < "$DATA/sitemap.jsonl")" -eq 5
grep -q '"title":"Intro to Rust crawling"' "$DATA/sitemap.jsonl"
grep -q '"error":"non-200 status: 404"' "$DATA/sitemap.jsonl"
test "$(sqlite3 "$DATA/crawl.db" 'SELECT COUNT(*) FROM pages')" -eq 5
test "$(sqlite3 "$DATA/crawl.db" "SELECT COUNT(*) FROM links WHERE target_url = 'http://127.0.0.1:$PORT/blog/post.html'")" -eq 1  # tracking param stripped
test "$(sqlite3 "$DATA/crawl.db" "SELECT length(content_hash) FROM pages WHERE url LIKE '%intro.html'")" -eq 64

echo "== search"
"$BIN" search --data-dir "$DATA" rust crawling | tee "$WORK/search.out"
grep -q "FTS5" "$WORK/search.out"
grep -q "Intro to Rust crawling" "$WORK/search.out"

echo "== export-sitemap (validated with xmllint)"
"$BIN" export-sitemap --data-dir "$DATA" --output "$WORK/sitemap-out.xml"
xmllint --noout "$WORK/sitemap-out.xml"
test "$(grep -c '<loc>' "$WORK/sitemap-out.xml")" -eq 4

echo "== export-parquet (validated with pyarrow)"
"$BIN" export-parquet --data-dir "$DATA" --output "$WORK/pages.parquet" --links "$WORK/links.parquet"
python3 - "$WORK" <<'PY'
import sys, pyarrow.parquet as pq
w = sys.argv[1]
pages = pq.read_table(f"{w}/pages.parquet").to_pylist()
links = pq.read_table(f"{w}/links.parquet").to_pylist()
assert len(pages) == 5, pages
assert sorted(p["status_code"] for p in pages) == [200, 200, 200, 200, 404], pages
assert any(p["title"] == "Intro to Rust crawling" for p in pages)
assert len(links) >= 4, links
print("pyarrow read", len(pages), "pages and", len(links), "links OK")
PY

echo "== resume: interrupt after 2 pages, then resume"
"$BIN" crawl --start-url "http://127.0.0.1:$PORT/" --data-dir "$WORK/resume" --seeding-strategy none --workers 1 \
  --max-depth 3 --enable-sqlite --max-pages 2 | tail -3
"$BIN" resume --data-dir "$WORK/resume" | tee "$WORK/resume.out"
grep -q "Restored frontier size" "$WORK/resume.out"
test "$(sqlite3 "$WORK/resume/crawl.db" 'SELECT COUNT(*) FROM pages')" -ge 4

echo "== robots.txt honoured"
printf 'User-agent: *\nDisallow: /docs\n' > "$SITE/robots.txt"
"$BIN" crawl --start-url "http://127.0.0.1:$PORT/" --data-dir "$WORK/robots" --seeding-strategy none --max-depth 2 | tee "$WORK/robots.out"
grep -q "blocked by robots.txt" "$WORK/robots/sitemap.jsonl"

echo "== HTTPS (rustls) against the real internet"
"$BIN" crawl --start-url https://example.com/ --data-dir "$WORK/https" --seeding-strategy none --max-depth 0 --ignore-robots | tee "$WORK/https.out"
grep -q "Processed: 1" "$WORK/https.out"
grep -q '"status_code":200' "$WORK/https/sitemap.jsonl"
grep -q 'Example Domain' "$WORK/https/sitemap.jsonl"

echo "E2E OK"
