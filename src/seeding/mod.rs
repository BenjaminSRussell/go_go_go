//! URL seeding strategies: sitemap, certificate transparency, Common Crawl.
use crate::parser;
use anyhow::{Context, Result, bail};
use reqwest::blocking::Client;
use std::collections::HashSet;
use url::Url;

fn domain_of(start_url: &str) -> Result<(Url, String)> {
    let u = Url::parse(start_url).with_context(|| "invalid start URL")?;
    let domain = u.host_str().unwrap_or("").to_string();
    Ok((u, domain))
}

fn origin(u: &Url) -> String {
    let host = u.host_str().unwrap_or("");
    match u.port() {
        Some(p) => format!("{}://{}:{}", u.scheme(), host, p),
        None => format!("{}://{}", u.scheme(), host),
    }
}

pub fn discover_from_sitemap(start_url: &str, client: &Client) -> Result<Vec<String>> {
    let (u, _) = domain_of(start_url)?;
    let o = origin(&u);
    let mut all = Vec::new();
    let mut visited = HashSet::new();
    for path in ["sitemap.xml", "sitemap_index.xml", "sitemap-index.xml"] {
        if let Ok(urls) = fetch_sitemap(&format!("{o}/{path}"), client, &mut visited) {
            all.extend(urls);
        }
    }
    if let Ok(resp) = client.get(format!("{o}/robots.txt")).send() {
        let body = resp.text().unwrap_or_default();
        for line in body.split('\n') {
            if line.len() >= 8
                && line[..8].eq_ignore_ascii_case("sitemap:")
                && let Ok(urls) = fetch_sitemap(line[8..].trim(), client, &mut visited)
            {
                all.extend(urls);
            }
        }
    }
    Ok(all)
}

fn fetch_sitemap(sitemap_url: &str, client: &Client, visited: &mut HashSet<String>) -> Result<Vec<String>> {
    if !visited.insert(sitemap_url.to_string()) {
        return Ok(Vec::new());
    }
    let resp = client.get(sitemap_url).send()?;
    if resp.status().as_u16() != 200 {
        bail!("sitemap returned status {}", resp.status().as_u16());
    }
    let body = resp.text()?;
    let mut all = Vec::new();
    for u in parser::extract_sitemap_urls(&body) {
        if u.ends_with(".xml") || u.contains("sitemap") {
            all.extend(fetch_sitemap(&u, client, visited).unwrap_or_default());
        } else {
            all.push(u);
        }
    }
    Ok(all)
}

pub fn discover_from_certificate_transparency(start_url: &str, client: &Client) -> Result<Vec<String>> {
    discover_ct_at(start_url, client, |d| format!("https://crt.sh/?q=%.{d}&output=json"))
}

pub fn discover_ct_at(start_url: &str, client: &Client, endpoint: impl Fn(&str) -> String) -> Result<Vec<String>> {
    let (u, domain) = domain_of(start_url)?;
    let resp = client.get(endpoint(&domain)).send().map_err(|e| anyhow::anyhow!("failed to query CT logs: {e}"))?;
    if resp.status().as_u16() != 200 {
        bail!("CT query returned status {}", resp.status().as_u16());
    }
    let body = resp.text().context("failed to read CT response")?;
    let certs: Vec<serde_json::Value> =
        serde_json::from_str(&body).map_err(|e| anyhow::anyhow!("failed to parse CT response: {e}"))?;
    let mut subs = Vec::new();
    let mut seen = HashSet::new();
    for c in certs {
        let nv = c.get("name_value").and_then(|v| v.as_str()).unwrap_or("");
        for name in nv.split('\n') {
            let name = name.trim();
            let name = name.strip_prefix("*.").unwrap_or(name);
            if name.ends_with(&domain) && seen.insert(name.to_string()) {
                subs.push(name.to_string());
            }
        }
    }
    let scheme = if u.scheme().is_empty() { "https" } else { u.scheme() };
    Ok(subs.into_iter().map(|s| format!("{scheme}://{s}")).collect())
}

pub fn discover_from_common_crawl(start_url: &str, client: &Client) -> Result<Vec<String>> {
    discover_cc_at(start_url, client, |d| {
        format!("https://index.commoncrawl.org/CC-MAIN-2024-10-index?url={d}&output=json&limit=1000")
    })
}

pub fn discover_cc_at(start_url: &str, client: &Client, endpoint: impl Fn(&str) -> String) -> Result<Vec<String>> {
    let (_, domain) = domain_of(start_url)?;
    let resp =
        client.get(endpoint(&domain)).send().map_err(|e| anyhow::anyhow!("failed to query Common Crawl: {e}"))?;
    if resp.status().as_u16() != 200 {
        bail!("Common Crawl query returned status {}", resp.status().as_u16());
    }
    let body = resp.text().context("failed to read Common Crawl response")?;
    let mut urls = Vec::new();
    let mut seen = HashSet::new();
    for line in body.split('\n').filter(|l| !l.is_empty()) {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else { continue };
        if let Some(u) = v.get("url").and_then(|u| u.as_str())
            && !u.is_empty()
            && seen.insert(u.to_string())
        {
            urls.push(u.to_string());
        }
    }
    Ok(urls)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    fn serve(status: u16, body: &'static str, path_log: bool) -> (String, thread::JoinHandle<()>) {
        let _ = path_log;
        let srv = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let url = format!("http://{}", srv.server_addr().to_ip().unwrap());
        let h = thread::spawn(move || {
            if let Ok(req) = srv.recv() {
                let _ = req.respond(tiny_http::Response::from_string(body).with_status_code(status));
            }
        });
        (url, h)
    }

    #[test]
    fn ct_seeder_ok() {
        let (url, h) =
            serve(200, r#"[{"name_value":"a.example.com\nb.example.com"},{"name_value":"*.cdn.example.com"}]"#, false);
        let urls = discover_ct_at("https://example.com", &Client::new(), |_| url.clone()).unwrap();
        h.join().unwrap();
        assert_eq!(urls, ["https://a.example.com", "https://b.example.com", "https://cdn.example.com"]);
    }

    #[test]
    fn ct_seeder_status_error() {
        let (url, h) = serve(500, "", false);
        let e = discover_ct_at("https://example.com", &Client::new(), |_| url.clone()).unwrap_err();
        h.join().unwrap();
        assert!(e.to_string().contains("status 500"), "{e}");
    }

    #[test]
    fn ct_seeder_malformed_json() {
        let (url, h) = serve(200, "not-json", false);
        let e = discover_ct_at("https://example.com", &Client::new(), |_| url.clone()).unwrap_err();
        h.join().unwrap();
        assert!(e.to_string().contains("parse CT response"), "{e}");
    }

    #[test]
    fn common_crawl_ok_and_dedup() {
        let (url, h) = serve(
            200,
            "{\"url\":\"https://example.com/a\"}\n{\"url\":\"https://example.com/b\"}\n{\"url\":\"https://example.com/a\"}\nbad\n",
            false,
        );
        let urls = discover_cc_at("https://example.com", &Client::new(), |_| url.clone()).unwrap();
        h.join().unwrap();
        assert_eq!(urls, ["https://example.com/a", "https://example.com/b"]);
    }

    #[test]
    fn common_crawl_status_error() {
        let (url, h) = serve(503, "", false);
        let e = discover_cc_at("https://example.com", &Client::new(), |_| url.clone()).unwrap_err();
        h.join().unwrap();
        assert!(e.to_string().contains("status 503"), "{e}");
    }

    #[test]
    fn invalid_start_url() {
        assert!(discover_from_certificate_transparency("::bad", &Client::new()).is_err());
    }

    #[test]
    fn sitemap_discovery_follows_nested_and_robots() {
        let srv = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let base = format!("http://{}", srv.server_addr().to_ip().unwrap());
        let b2 = base.clone();
        let h = thread::spawn(move || {
            for _ in 0..5 {
                let req = srv.recv().unwrap();
                let path = req.url().to_string();
                let (code, body) = match path.as_str() {
                    "/sitemap.xml" => (
                        200,
                        format!(
                            "<urlset><url><loc>{b2}/p1</loc></url><url><loc>{b2}/sub-sitemap.xml</loc></url></urlset>"
                        ),
                    ),
                    "/sub-sitemap.xml" => (200, format!("<urlset><url><loc>{b2}/p2</loc></url></urlset>")),
                    "/robots.txt" => (200, "User-agent: *\nAllow: /\n".to_string()),
                    _ => (404, String::new()),
                };
                let _ = req.respond(tiny_http::Response::from_string(body).with_status_code(code));
            }
        });
        let urls = discover_from_sitemap(&format!("{base}/"), &Client::new()).unwrap();
        h.join().unwrap();
        assert_eq!(urls, [format!("{base}/p1"), format!("{base}/p2")]);
    }
}
