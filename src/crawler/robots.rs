//! Minimal RFC 9309 robots.txt parser: per-agent groups, Allow/Disallow with `*`/`$`,
//! longest-match wins (earlier rule wins ties), Crawl-delay, and status-code handling.
use std::time::Duration;

/// Largest Crawl-delay honoured, in seconds. Larger values are clamped, so a hostile file cannot
/// panic `Duration::from_secs_f64` or overflow the politeness `Instant` arithmetic.
const CRAWL_DELAY_MAX_SECS: f64 = 60.0;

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
                        g.crawl_delay = Some(d.min(CRAWL_DELAY_MAX_SECS));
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

/// Leftmost position of `needle` in `hay`; an empty needle matches at 0.
fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    hay.windows(needle.len()).position(|w| w == needle)
}

/// robots.txt pattern match: `*` matches any run, a trailing `$` anchors the end, and anything
/// else is a literal. A pattern matches as a prefix unless it is anchored.
///
/// Split on `*` and match the segments left to right, each at its leftmost position. The first
/// segment must be a prefix, and an anchored last segment must be a suffix. Iterative, with no
/// recursion, and polynomial in the lengths (O(n*m) in the worst case), so a hostile pattern
/// cannot exhaust the stack or the CPU.
fn matches_bytes(p: &[u8], s: &[u8]) -> bool {
    let (pat, anchored) = match p.strip_suffix(b"$") {
        Some(rest) => (rest, true),
        None => (p, false),
    };
    let segs: Vec<&[u8]> = pat.split(|&b| b == b'*').collect();
    let first = segs[0];
    if !s.starts_with(first) {
        return false;
    }
    if segs.len() == 1 {
        return !anchored || s.len() == first.len();
    }
    let mut pos = first.len();
    let last = segs[segs.len() - 1];
    for mid in &segs[1..segs.len() - 1] {
        match find(&s[pos..], mid) {
            Some(i) => pos += i + mid.len(),
            None => return false,
        }
    }
    if anchored { s.len() >= pos + last.len() && s.ends_with(last) } else { find(&s[pos..], last).is_some() }
}

/// The original recursive matcher, kept only to check `matches_bytes` against it.
#[cfg(test)]
fn matches_reference(p: &[u8], s: &[u8]) -> bool {
    match p.first() {
        None => true,
        Some(b'*') => (0..=s.len()).any(|i| matches_reference(&p[1..], &s[i..])),
        Some(b'$') if p.len() == 1 => s.is_empty(),
        Some(c) => s.first() == Some(c) && matches_reference(&p[1..], &s[1..]),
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
    fn matcher_agrees_with_the_reference_on_every_small_case() {
        // Exhaustive over patterns from {a, *, $, b} and paths from {a, b}, up to length 6.
        fn all(alphabet: &[u8], max: usize) -> Vec<Vec<u8>> {
            let mut out = vec![vec![]];
            let mut frontier = vec![vec![]];
            for _ in 0..max {
                let mut next = Vec::new();
                for w in &frontier {
                    for &c in alphabet {
                        let mut x = w.clone();
                        x.push(c);
                        next.push(x);
                    }
                }
                out.extend(next.iter().cloned());
                frontier = next;
            }
            out
        }
        let pats = all(b"a*$b", 6);
        let paths = all(b"ab", 6);
        for p in &pats {
            for s in &paths {
                assert_eq!(matches_bytes(p, s), matches_reference(p, s), "pattern {:?} path {:?}", p, s);
            }
        }
    }

    #[test]
    fn hostile_star_patterns_neither_recurse_nor_backtrack() {
        // A run of 200k stars recursed once per star (stack overflow) in the old matcher.
        let mut p = vec![b'*'; 200_000];
        p.push(b'x');
        assert!(!matches_bytes(&p, &[b'a'; 1000]));
        assert!(matches_bytes(&p, b"aaaxaaa"));
        // Exponential backtracking in the old matcher: this must return at once.
        let mut q = Vec::new();
        for _ in 0..40 {
            q.extend_from_slice(b"*a");
        }
        q.push(b'b');
        assert!(!matches_bytes(&q, &[b'a'; 100]));
    }

    #[test]
    fn huge_crawl_delay_is_clamped_and_nan_is_rejected() {
        let max = Duration::from_secs_f64(CRAWL_DELAY_MAX_SECS);
        let g = Robots::parse("User-agent: *\nCrawl-delay: 1e300\n").find_group("b").unwrap();
        assert_eq!(g.crawl_delay, max);
        let g = Robots::parse("User-agent: *\nCrawl-delay: 1e18\n").find_group("b").unwrap();
        assert_eq!(g.crawl_delay, max);
        let g = Robots::parse("User-agent: *\nCrawl-delay: NaN\n").find_group("b").unwrap();
        assert_eq!(g.crawl_delay, Duration::ZERO);
        let g = Robots::parse("User-agent: *\nCrawl-delay: inf\n").find_group("b").unwrap();
        assert_eq!(g.crawl_delay, Duration::ZERO);
        let g = Robots::parse("User-agent: *\nCrawl-delay: 0.2\n").find_group("b").unwrap();
        assert_eq!(g.crawl_delay, Duration::from_millis(200));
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
