//! HTML link/metadata extraction and Go-compatible URL normalization.
use scraper::{Html, Selector};
use std::collections::{BTreeMap, HashSet};
use url::Url;

#[derive(Debug, Default, Clone)]
pub struct ExtractedData {
    pub links: Vec<String>,
    pub title: String,
    pub meta_tags: std::collections::HashMap<String, String>,
    pub images: Vec<String>,
    pub scripts: Vec<String>,
    pub stylesheets: Vec<String>,
    pub json_data: Vec<String>,
}

fn sel(s: &str) -> Selector {
    Selector::parse(s).expect("static selector")
}

fn title_of(doc: &Html) -> String {
    doc.select(&sel("title")).next().map(|e| e.text().collect::<String>()).unwrap_or_default()
}

/// Extract de-duplicated, normalized links and the page title.
pub fn extract_links(html: &str, base_url: &str) -> (Vec<String>, String) {
    let doc = Html::parse_document(html);
    let mut links = Vec::new();
    let mut seen = HashSet::new();
    let title = title_of(&doc);
    for sel_str in ["a[href]", "link[rel='alternate'], link[rel='canonical']"] {
        for el in doc.select(&sel(sel_str)) {
            if let Some(href) = el.value().attr("href") {
                let link = normalize_url(href, base_url);
                if !link.is_empty() && seen.insert(link.clone()) {
                    links.push(link);
                }
            }
        }
    }
    (links, title)
}

pub fn extract_structured_data(html: &str, base_url: &str) -> ExtractedData {
    let doc = Html::parse_document(html);
    let mut d = ExtractedData { title: title_of(&doc), ..Default::default() };
    for el in doc.select(&sel("meta")) {
        let v = el.value();
        if let (Some(name), Some(content)) = (v.attr("name"), v.attr("content")) {
            d.meta_tags.insert(name.to_string(), content.to_string());
        }
        if let (Some(prop), Some(content)) = (v.attr("property"), v.attr("content")) {
            d.meta_tags.insert(prop.to_string(), content.to_string());
        }
    }
    let mut seen = HashSet::new();
    for el in doc.select(&sel("a[href]")) {
        let l = normalize_url(el.value().attr("href").unwrap_or(""), base_url);
        if !l.is_empty() && seen.insert(l.clone()) {
            d.links.push(l);
        }
    }
    let push = |out: &mut Vec<String>, v: Option<&str>| {
        let n = normalize_url(v.unwrap_or(""), base_url);
        if !n.is_empty() {
            out.push(n);
        }
    };
    for el in doc.select(&sel("img[src]")) {
        push(&mut d.images, el.value().attr("src"));
    }
    for el in doc.select(&sel("script[src]")) {
        push(&mut d.scripts, el.value().attr("src"));
    }
    for el in doc.select(&sel("link[rel='stylesheet']")) {
        push(&mut d.stylesheets, el.value().attr("href"));
    }
    for el in doc.select(&sel("script[type='application/ld+json']")) {
        d.json_data.push(el.text().collect::<String>());
    }
    d
}

pub fn extract_by_selector(html: &str, selector: &str) -> Result<Vec<String>, String> {
    let s = Selector::parse(selector).map_err(|e| format!("invalid selector: {e}"))?;
    let doc = Html::parse_document(html);
    Ok(doc.select(&s).map(|e| e.text().collect::<String>().trim().to_string()).collect())
}

/// `<loc>` contents of a sitemap document.
pub fn extract_sitemap_urls(xml: &str) -> Vec<String> {
    let doc = Html::parse_document(xml);
    doc.select(&sel("loc")).map(|e| e.text().collect::<String>().trim().to_string()).collect()
}

const TRACKING: [&str; 10] = [
    "utm_source",
    "utm_medium",
    "utm_campaign",
    "utm_term",
    "utm_content",
    "fbclid",
    "gclid",
    "msclkid",
    "mc_cid",
    "mc_eid",
];

/// Resolve `href` against `base_url`, drop fragments and tracking params.
/// Returns "" for non-navigable or unparseable hrefs.
pub fn normalize_url(href: &str, base_url: &str) -> String {
    if href.is_empty()
        || href.starts_with('#')
        || href.starts_with("javascript:")
        || href.starts_with("mailto:")
        || href.starts_with("tel:")
    {
        return String::new();
    }
    let Ok(base) = Url::parse(base_url) else { return String::new() };
    // Go does not trim whitespace and escapes `\ | ^` in paths; the `url` crate (WHATWG) differs.
    let mut h = href.to_string();
    if h.starts_with(' ') || h.ends_with(' ') {
        let lead = h.len() - h.trim_start_matches(' ').len();
        let trail = h.len() - h.trim_end_matches(' ').len();
        h = format!("{}{}{}", "%20".repeat(lead), h.trim_matches(' '), "%20".repeat(trail));
    }
    let h = h.replace('\\', "%5C").replace('|', "%7C").replace('^', "%5E");
    let Ok(mut resolved) = base.join(&h) else { return String::new() };
    resolved.set_fragment(None);
    let out = remove_tracking_params(resolved.as_str());
    // Go keeps an absolute URL with an empty path ("https://x.com", "https://x.com?a=1") slash-less.
    if has_empty_authority_path(href) { drop_root_slash(&out) } else { out }
}

/// Remove the root "/" directly after the authority when nothing but a query follows.
fn drop_root_slash(s: &str) -> String {
    if let Some(i) = s.find("://") {
        let rest = &s[i + 3..];
        if let Some(j) = rest.find(['/', '?', '#']) {
            let at = i + 3 + j;
            if s[at..].starts_with('/') && (s[at + 1..].is_empty() || s[at + 1..].starts_with('?')) {
                return format!("{}{}", &s[..at], &s[at + 1..]);
            }
        }
    }
    s.to_string()
}

/// True for `scheme://authority` with no path (optionally followed by ?query or #fragment).
fn has_empty_authority_path(href: &str) -> bool {
    let Some(i) = href.find("://") else { return false };
    let scheme = &href[..i];
    if scheme.is_empty() || !scheme.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c)) {
        return false;
    }
    let rest = &href[i + 3..];
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    !rest[end..].starts_with('/')
}

fn query_unescape(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'%' => {
                let h = s.get(i + 1..i + 3)?;
                out.push(u8::from_str_radix(h, 16).ok()?);
                i += 3;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    Some(String::from_utf8_lossy(&out).into_owned())
}

/// Go's `url.QueryEscape`.
fn query_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Re-encode the query like Go's `u.Query()` + `Encode()`: tracking params removed,
/// keys sorted, values percent-encoded, malformed pairs dropped.
pub fn remove_tracking_params(url_str: &str) -> String {
    let Ok(mut u) = Url::parse(url_str) else { return url_str.to_string() };
    let Some(raw) = u.query() else { return url_str.to_string() };
    let force_query = raw.is_empty();
    let mut map: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for pair in raw.split('&') {
        if pair.is_empty() || pair.contains(';') {
            continue;
        }
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        let (Some(k), Some(v)) = (query_unescape(k), query_unescape(v)) else { continue };
        map.entry(k).or_default().push(v);
    }
    for t in TRACKING {
        map.remove(t);
    }
    let enc: Vec<String> = map
        .iter()
        .flat_map(|(k, vs)| vs.iter().map(move |v| format!("{}={}", query_escape(k), query_escape(v))))
        .collect();
    if enc.is_empty() {
        if force_query {
            return u.to_string();
        }
        u.set_query(None);
    } else {
        u.set_query(Some(&enc.join("&")));
    }
    u.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_links_and_title() {
        let html = r#"<html><head><title>Test Page</title></head><body>
            <a href="https://example.com/page1">Link 1</a><a href="/page2">Link 2</a><a href="page3">Link 3</a></body></html>"#;
        let (links, title) = extract_links(html, "https://example.com");
        assert_eq!(title, "Test Page");
        assert_eq!(links, ["https://example.com/page1", "https://example.com/page2", "https://example.com/page3"]);
    }

    #[test]
    fn empty_html() {
        let (links, title) = extract_links("", "https://example.com");
        assert!(links.is_empty());
        assert_eq!(title, "");
    }

    #[test]
    fn title_only() {
        let (_, t) = extract_links("<html><head><title>My Title</title></head></html>", "https://example.com");
        assert_eq!(t, "My Title");
    }

    #[test]
    fn no_duplicates() {
        let html = r#"<a href="https://example.com/page">1</a><a href="https://example.com/page">2</a>"#;
        assert_eq!(extract_links(html, "https://example.com").0.len(), 1);
    }

    #[test]
    fn structured_data() {
        let html = r#"<html><head><title>Test</title><meta name="description" content="d"></head><body>
          <a href="https://example.com/page">Link</a><img src="/image.png"/><script src="/script.js"></script>
          <link rel="stylesheet" href="/style.css"/><script type="application/ld+json">{"a":1}</script></body></html>"#;
        let d = extract_structured_data(html, "https://example.com");
        assert_eq!(d.title, "Test");
        assert_eq!(d.meta_tags["description"], "d");
        assert_eq!(d.images, ["https://example.com/image.png"]);
        assert_eq!(d.scripts, ["https://example.com/script.js"]);
        assert_eq!(d.stylesheets, ["https://example.com/style.css"]);
        assert_eq!(d.json_data, [r#"{"a":1}"#]);
        assert_eq!(extract_structured_data("", "https://example.com").title, "");
    }

    #[test]
    fn normalize_cases() {
        let b = "https://example.com/dir/page";
        assert_eq!(normalize_url("", b), "");
        assert_eq!(normalize_url("#top", b), "");
        assert_eq!(normalize_url("javascript:void(0)", b), "");
        assert_eq!(normalize_url("mailto:a@b.c", b), "");
        assert_eq!(normalize_url("tel:123", b), "");
        assert_eq!(normalize_url("../x#frag", b), "https://example.com/x");
        assert_eq!(normalize_url("https://other.com?x=1", b), "https://other.com?x=1");
        assert_eq!(normalize_url("/a?utm_source=x&b=2&a=1&fbclid=z", b), "https://example.com/a?a=1&b=2");
        assert_eq!(normalize_url("/a?utm_source=x", b), "https://example.com/a");
        assert_eq!(normalize_url("https://other.com", b), "https://other.com");
        assert_eq!(normalize_url("/q?x=a%20b", b), "https://example.com/q?x=a+b");
    }

    #[test]
    fn sitemap_urls() {
        let xml = "<urlset><url><loc> https://a.test/1 </loc></url><url><loc>https://a.test/2</loc></url></urlset>";
        assert_eq!(extract_sitemap_urls(xml), ["https://a.test/1", "https://a.test/2"]);
    }

    #[test]
    fn by_selector() {
        assert_eq!(extract_by_selector("<p> hi </p><p>yo</p>", "p").unwrap(), ["hi", "yo"]);
    }
}
