//! Weighted link navigation: score links by DOM position and anchor text.
use scraper::{ElementRef, Html, Selector};

#[derive(Debug, Clone, Default)]
pub struct Position {
    pub is_above_fold: bool,
    pub in_nav: bool,
    pub in_footer: bool,
    pub in_main: bool,
    pub depth: usize,
}

#[derive(Debug, Clone, Default)]
pub struct Link {
    pub url: String,
    pub anchor_text: String,
    pub weight: f64,
    pub position: Position,
    pub in_navigation: bool,
    pub is_visible: bool,
}

#[derive(Debug, Default)]
pub struct WeightedNavigator;

impl WeightedNavigator {
    pub fn new() -> Self {
        Self
    }

    pub fn extract_weighted_links(&self, html: &str, _base_url: &str) -> Vec<Link> {
        let doc = Html::parse_document(html);
        let a = Selector::parse("a[href]").unwrap();
        let mut out = Vec::new();
        for el in doc.select(&a) {
            let href = el.value().attr("href").unwrap_or("");
            if href.is_empty() {
                continue;
            }
            let position = analyze_position(&el);
            let weight = calculate_weight(&el, &position);
            out.push(Link {
                url: href.to_string(),
                anchor_text: text_of(&el).trim().to_string(),
                weight,
                in_navigation: position.in_nav,
                is_visible: is_visible(&el),
                position,
            });
        }
        out
    }

    pub fn filter_visible_links(&self, links: &[Link]) -> Vec<Link> {
        links.iter().filter(|l| l.is_visible && l.weight > 0.1).cloned().collect()
    }

    /// Weighted random pick; `click_bias` flattens (low) or sharpens the distribution.
    pub fn select_weighted_link<'a>(&self, links: &'a [Link], click_bias: f64) -> Option<&'a Link> {
        if links.is_empty() {
            return None;
        }
        let adj: Vec<f64> = links.iter().map(|l| l.weight.powf(1.0 / click_bias)).collect();
        let total: f64 = adj.iter().sum();
        if total == 0.0 {
            return Some(&links[0]);
        }
        let r = rand::random::<f64>();
        let mut cum = 0.0;
        for (i, w) in adj.iter().enumerate() {
            cum += w / total;
            if r <= cum {
                return Some(&links[i]);
            }
        }
        links.last()
    }

    pub fn get_top_links(&self, links: &[Link], n: usize) -> Vec<Link> {
        if links.len() <= n {
            return links.to_vec();
        }
        let mut v = links.to_vec();
        v.sort_by(|a, b| b.weight.partial_cmp(&a.weight).unwrap_or(std::cmp::Ordering::Equal));
        v.truncate(n);
        v
    }
}

fn text_of(el: &ElementRef) -> String {
    el.text().collect()
}

fn analyze_position(el: &ElementRef) -> Position {
    let mut p = Position::default();
    let mut depth = 0;
    for anc in el.ancestors().filter_map(ElementRef::wrap) {
        depth += 1;
        let tag = anc.value().name();
        let class = anc.value().attr("class").unwrap_or("").to_lowercase();
        let id = anc.value().attr("id").unwrap_or("").to_lowercase();
        if tag == "nav" || class.contains("nav") || id.contains("nav") {
            p.in_nav = true;
        }
        if tag == "footer" || class.contains("footer") || id.contains("footer") {
            p.in_footer = true;
        }
        if tag == "main" || tag == "article" || class.contains("main") || class.contains("content") {
            p.in_main = true;
        }
    }
    p.depth = depth;
    p.is_above_fold = depth < 10;
    p
}

fn calculate_weight(el: &ElementRef, pos: &Position) -> f64 {
    let mut w: f64 = 0.5;
    if pos.in_nav {
        w += 0.3;
    }
    if pos.in_main {
        w += 0.2;
    }
    if pos.in_footer {
        w -= 0.3;
    }
    if pos.is_above_fold {
        w += 0.2;
    }
    let class = el.value().attr("class").unwrap_or("").to_lowercase();
    if class.contains("button") || class.contains("btn") || class.contains("cta") {
        w += 0.2;
    }
    if has_img(el) {
        w += 0.1;
    }
    let text = text_of(el);
    let text = text.trim();
    if text.len() > 3 && text.len() < 100 {
        w += 0.1;
    }
    let lower = text.to_lowercase();
    if ["home", "about", "contact", "products"].iter().any(|k| lower.contains(k)) {
        w += 0.15;
    }
    w.clamp(0.0, 1.0)
}

fn has_img(el: &ElementRef) -> bool {
    el.descendants().filter_map(ElementRef::wrap).any(|d| d.value().name() == "img")
}

fn is_visible(el: &ElementRef) -> bool {
    if let Some(style) = el.value().attr("style")
        && style.to_lowercase().contains("display:none")
    {
        return false;
    }
    if let Some(class) = el.value().attr("class")
        && class.to_lowercase().contains("hidden")
    {
        return false;
    }
    !text_of(el).trim().is_empty() || has_img(el)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_and_scores() {
        let wn = WeightedNavigator::new();
        let html = r#"<html><body><a href="/page1">Important Link</a><a href="/page2">Normal Link</a>
            <a href="/page3" style="display:none">Hidden Link</a></body></html>"#;
        let links = wn.extract_weighted_links(html, "https://example.com");
        assert_eq!(links.len(), 3);
        assert!(!links[2].is_visible);
        assert!(links.iter().all(|l| (0.0..=1.0).contains(&l.weight)));
        assert!(wn.extract_weighted_links("", "https://example.com").is_empty());
    }

    #[test]
    fn filters_visible() {
        let wn = WeightedNavigator::new();
        let l = |u: &str, w, v| Link { url: u.into(), weight: w, is_visible: v, ..Default::default() };
        let vis =
            wn.filter_visible_links(&[l("a", 0.9, true), l("b", 0.5, false), l("c", 0.8, true), l("d", 0.05, true)]);
        assert_eq!(vis.len(), 2);
        assert!(vis.iter().all(|l| l.is_visible));
    }

    #[test]
    fn nav_links_weigh_more_and_footer_less() {
        let wn = WeightedNavigator::new();
        let html = r#"<nav><a href="/a">Home</a></nav><footer><a href="/b">Misc stuff</a></footer>"#;
        let l = wn.extract_weighted_links(html, "");
        assert!(l[0].in_navigation && l[0].weight > l[1].weight);
    }

    #[test]
    fn select_and_top() {
        let wn = WeightedNavigator::new();
        assert!(wn.select_weighted_link(&[], 1.0).is_none());
        let links = vec![
            Link { url: "a".into(), weight: 0.2, ..Default::default() },
            Link { url: "b".into(), weight: 0.9, ..Default::default() },
        ];
        assert!(wn.select_weighted_link(&links, 0.8).is_some());
        assert_eq!(wn.get_top_links(&links, 1)[0].url, "b");
    }
}
