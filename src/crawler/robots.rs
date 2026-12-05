//! Minimal RFC 9309 robots.txt parser: per-agent groups, Allow/Disallow with `*`/`$`,
//! longest-match wins (earlier rule wins ties), Crawl-delay, and status-code handling.
use std::time::Duration;

#[derive(Debug, Clone, Default)]
struct Group {
    agents: Vec<String>,
    rules: Vec<(bool, String)>, // (allow, pattern)
    crawl_delay: Option<f64>,
}

#[derive(Debug, Clone, Default)]
pub struct Robots {
    groups: Vec<Group>,
    disallow_all: bool,
}

/// The rules that apply to one agent.
#[derive(Debug, Clone, Default)]
pub struct AgentRules {
    rules: Vec<(bool, String)>,
    pub crawl_delay: Duration,
    disallow_all: bool,
}

impl Robots {
    pub fn allow_all() -> Self {
        Self::default()
    }

    /// Interpret a robots.txt fetch: 2xx parse, 4xx allow all, 5xx disallow all.
    pub fn from_status_and_bytes(status: u16, body: &[u8]) -> Self {
        match status {
            200..=299 => Self::parse(&String::from_utf8_lossy(body)),
            400..=499 => Self::allow_all(),
            _ if status >= 500 => Robots { groups: Vec::new(), disallow_all: true },
            _ => Self::allow_all(),
        }
    }

    pub fn parse(text: &str) -> Self {
        let mut groups: Vec<Group> = Vec::new();
        let mut cur: Option<Group> = None;
        let mut last_was_agent = false;
        for raw in text.trim_start_matches('\u{feff}').lines() {
            let line = raw.split('#').next().unwrap_or("").trim();
            let Some((k, v)) = line.split_once(':') else { continue };
            let (k, v) = (k.trim().to_lowercase(), v.trim());
            match k.as_str() {
                "user-agent" => {
                    if !last_was_agent {
                        if let Some(g) = cur.take() {
                            groups.push(g);
                        }
                        cur = Some(Group::default());
                    }
                    if let Some(g) = cur.as_mut() {
                        g.agents.push(v.to_lowercase());
                    }
                    last_was_agent = true;
                }
                "allow" | "disallow" => {
                    last_was_agent = false;
                    if let Some(g) = cur.as_mut()
                        && !(k == "disallow" && v.is_empty())
                    {
                        g.rules.push((k == "allow", v.to_string()));
                    }
                }
                "crawl-delay" => {
                    last_was_agent = false;
                    if let (Some(g), Ok(d)) = (cur.as_mut(), v.parse::<f64>())
                        && d >= 0.0
                        && d.is_finite()
                    {
                        g.crawl_delay = Some(d);
                    }
                }
                _ => last_was_agent = false,
            }
        }
        if let Some(g) = cur {
            groups.push(g);
        }
        Robots { groups, disallow_all: false }
    }

    /// Group whose agent token is the longest case-insensitive prefix of `agent`
    /// (matching temoto/robotstxt), falling back to `*`. `None` means no group applies (everything allowed).
    pub fn find_group(&self, agent: &str) -> Option<AgentRules> {
        if self.disallow_all {
            return Some(AgentRules { disallow_all: true, ..Default::default() });
        }
        let agent = agent.to_lowercase();
        let mut best: Option<(&Group, usize)> = None;
        for g in &self.groups {
            for a in &g.agents {
                if a != "*" && !a.is_empty() && agent.starts_with(a.as_str()) && best.is_none_or(|(_, l)| a.len() > l) {
                    best = Some((g, a.len()));
                }
            }
        }
        let g = best.map(|(g, _)| g).or_else(|| self.groups.iter().find(|g| g.agents.iter().any(|a| a == "*")))?;
        Some(AgentRules {
            rules: g.rules.clone(),
            crawl_delay: g.crawl_delay.map(Duration::from_secs_f64).unwrap_or_default(),
            disallow_all: false,
        })
    }
}

fn matches_bytes(p: &[u8], s: &[u8]) -> bool {
    match p.first() {
        None => true, // a pattern matches as a prefix
        Some(b'*') => (0..=s.len()).any(|i| matches_bytes(&p[1..], &s[i..])),
        Some(b'$') if p.len() == 1 => s.is_empty(),
        Some(c) => s.first() == Some(c) && matches_bytes(&p[1..], &s[1..]),
    }
}

fn pattern_matches(pat: &str, path: &str) -> bool {
    matches_bytes(pat.as_bytes(), path.as_bytes())
}

impl AgentRules {
    pub fn test(&self, path: &str) -> bool {
        if self.disallow_all {
            return false;
        }
        let mut best: Option<(usize, bool)> = None;
        for (allow, pat) in &self.rules {
            if pattern_matches(pat, path) {
                let len = pat.len();
                // Strictly longer wins; on a tie the earlier rule wins (as in temoto/robotstxt).
                let better = best.is_none_or(|(l, _)| len > l);
                if better {
                    best = Some((len, *allow));
                }
            }
        }
        best.is_none_or(|(_, a)| a)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TXT: &str = "User-agent: PoliteTestBot\nDisallow: /private\nCrawl-delay: 0.2\n\nUser-agent: *\nDisallow: /\n";

    #[test]
    fn specific_group_beats_wildcard() {
        let r = Robots::parse(TXT);
        let g = r.find_group("PoliteTestBot").unwrap();
        assert!(g.test("/a") && !g.test("/private") && !g.test("/private/x"));
        assert_eq!(g.crawl_delay, Duration::from_millis(200));
        let other = r.find_group("OtherBot").unwrap();
        assert!(!other.test("/a"));
    }

    #[test]
    fn no_group_means_allow() {
        assert!(Robots::parse("User-agent: x\nDisallow: /\n").find_group("y").is_none());
        assert!(Robots::allow_all().find_group("y").is_none());
    }

    #[test]
    fn status_handling() {
        assert!(Robots::from_status_and_bytes(404, b"").find_group("x").is_none());
        assert!(!Robots::from_status_and_bytes(503, b"").find_group("x").unwrap().test("/"));
        assert!(
            Robots::from_status_and_bytes(200, b"User-agent: *\nDisallow: /a\n").find_group("x").unwrap().test("/b")
        );
    }

    #[test]
    fn longest_match_and_first_rule_tiebreak() {
        let r = Robots::parse("User-agent: *\nDisallow: /a\nAllow: /a/ok\nDisallow: /t\nAllow: /t\n");
        let g = r.find_group("bot").unwrap();
        assert!(!g.test("/a/x") && g.test("/a/ok/1") && !g.test("/t"));
    }

    #[test]
    fn wildcards_and_anchors() {
        let r = Robots::parse("User-agent: *\nDisallow: /*.pdf$\nDisallow: /p*/tmp\n");
        let g = r.find_group("bot").unwrap();
        assert!(!g.test("/x/y.pdf") && g.test("/x/y.pdf?z") && !g.test("/pub/tmp") && g.test("/other"));
    }

    #[test]
    fn empty_disallow_allows_all_and_comments_ignored() {
        let g = Robots::parse("User-agent: * # all\nDisallow: # none\n").find_group("b").unwrap();
        assert!(g.test("/anything"));
    }

    #[test]
    fn grouped_agents_share_rules() {
        let r = Robots::parse("User-agent: a\nUser-agent: b\nDisallow: /x\n");
        assert!(!r.find_group("b").unwrap().test("/x"));
        assert!(!r.find_group("a").unwrap().test("/x"));
    }
}
