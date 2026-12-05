//! Rotating browser header profiles.
use std::collections::HashMap;

/// A coherent set of browser request headers. Empty strings are omitted when applied.
#[derive(Debug, Clone, Copy)]
pub struct BrowserProfile {
    pub user_agent: &'static str,
    pub accept_language: &'static str,
    pub accept_encoding: &'static str,
    pub accept: &'static str,
    pub sec_ch_ua: &'static str,
    pub sec_ch_ua_platform: &'static str,
    pub sec_ch_ua_mobile: &'static str,
    pub sec_fetch_site: &'static str,
    pub sec_fetch_mode: &'static str,
    pub sec_fetch_dest: &'static str,
    pub upgrade_insecure: &'static str,
    pub cache_control: &'static str,
    pub pragma: &'static str,
}

impl BrowserProfile {
    pub const EMPTY: BrowserProfile = BrowserProfile {
        user_agent: "",
        accept_language: "",
        accept_encoding: "",
        accept: "",
        sec_ch_ua: "",
        sec_ch_ua_platform: "",
        sec_ch_ua_mobile: "",
        sec_fetch_site: "",
        sec_fetch_mode: "",
        sec_fetch_dest: "",
        upgrade_insecure: "",
        cache_control: "",
        pragma: "",
    };

    /// Headers (name, value) this profile sets, skipping empty ones.
    pub fn headers(&self) -> Vec<(&'static str, &'static str)> {
        [
            ("User-Agent", self.user_agent),
            ("Accept", self.accept),
            ("Accept-Language", self.accept_language),
            ("Accept-Encoding", self.accept_encoding),
            ("Sec-Ch-Ua", self.sec_ch_ua),
            ("Sec-Ch-Ua-Platform", self.sec_ch_ua_platform),
            ("Sec-Ch-Ua-Mobile", self.sec_ch_ua_mobile),
            ("Sec-Fetch-Site", self.sec_fetch_site),
            ("Sec-Fetch-Mode", self.sec_fetch_mode),
            ("Sec-Fetch-Dest", self.sec_fetch_dest),
            ("Upgrade-Insecure-Requests", self.upgrade_insecure),
            ("Cache-Control", self.cache_control),
            ("Pragma", self.pragma),
        ]
        .into_iter()
        .filter(|(_, v)| !v.is_empty())
        .collect()
    }
}

pub static BROWSER_PROFILES: [BrowserProfile; 9] = [
    BrowserProfile {
        user_agent: "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36",
        accept_language: "en-US,en;q=0.9",
        accept_encoding: "gzip, deflate, br",
        accept: "text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,image/webp,image/apng,*/*;q=0.8",
        sec_ch_ua: r#""Google Chrome";v="131", "Chromium";v="131", "Not_A Brand";v="24""#,
        sec_ch_ua_platform: r#""Windows""#,
        sec_ch_ua_mobile: "?0",
        sec_fetch_site: "none",
        sec_fetch_mode: "navigate",
        sec_fetch_dest: "document",
        upgrade_insecure: "1",
        cache_control: "max-age=0",
        ..BrowserProfile::EMPTY
    },
    BrowserProfile {
        user_agent: "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36",
        accept_language: "en-US,en;q=0.9",
        accept_encoding: "gzip, deflate, br",
        accept: "text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,image/webp,image/apng,*/*;q=0.8",
        sec_ch_ua: r#""Google Chrome";v="131", "Chromium";v="131", "Not_A Brand";v="24""#,
        sec_ch_ua_platform: r#""macOS""#,
        sec_ch_ua_mobile: "?0",
        sec_fetch_site: "none",
        sec_fetch_mode: "navigate",
        sec_fetch_dest: "document",
        upgrade_insecure: "1",
        ..BrowserProfile::EMPTY
    },
    BrowserProfile {
        user_agent: "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:134.0) Gecko/20100101 Firefox/134.0",
        accept_language: "en-US,en;q=0.5",
        accept_encoding: "gzip, deflate, br",
        accept: "text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,image/webp,*/*;q=0.8",
        sec_fetch_site: "none",
        sec_fetch_mode: "navigate",
        sec_fetch_dest: "document",
        upgrade_insecure: "1",
        cache_control: "max-age=0",
        ..BrowserProfile::EMPTY
    },
    BrowserProfile {
        user_agent: "Mozilla/5.0 (Macintosh; Intel Mac OS X 10.15; rv:134.0) Gecko/20100101 Firefox/134.0",
        accept_language: "en-US,en;q=0.5",
        accept_encoding: "gzip, deflate, br",
        accept: "text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,image/webp,*/*;q=0.8",
        sec_fetch_site: "none",
        sec_fetch_mode: "navigate",
        sec_fetch_dest: "document",
        upgrade_insecure: "1",
        ..BrowserProfile::EMPTY
    },
    BrowserProfile {
        user_agent: "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.2 Safari/605.1.15",
        accept_language: "en-US,en;q=0.9",
        accept_encoding: "gzip, deflate, br",
        accept: "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
        sec_fetch_site: "none",
        sec_fetch_mode: "navigate",
        sec_fetch_dest: "document",
        ..BrowserProfile::EMPTY
    },
    BrowserProfile {
        user_agent: "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36 Edg/131.0.0.0",
        accept_language: "en-US,en;q=0.9",
        accept_encoding: "gzip, deflate, br",
        accept: "text/html,application/xhtml+xml,application/xml;q=0.9,image/webp,image/apng,*/*;q=0.8",
        sec_ch_ua: r#""Microsoft Edge";v="131", "Chromium";v="131", "Not_A Brand";v="24""#,
        sec_ch_ua_platform: r#""Windows""#,
        sec_ch_ua_mobile: "?0",
        sec_fetch_site: "none",
        sec_fetch_mode: "navigate",
        sec_fetch_dest: "document",
        upgrade_insecure: "1",
        ..BrowserProfile::EMPTY
    },
    BrowserProfile {
        user_agent: "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36",
        accept_language: "en-US,en;q=0.9",
        accept_encoding: "gzip, deflate, br",
        accept: "text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,image/webp,image/apng,*/*;q=0.8",
        sec_ch_ua: r#""Google Chrome";v="131", "Chromium";v="131", "Not_A Brand";v="24""#,
        sec_ch_ua_platform: r#""Linux""#,
        sec_ch_ua_mobile: "?0",
        sec_fetch_site: "none",
        sec_fetch_mode: "navigate",
        sec_fetch_dest: "document",
        upgrade_insecure: "1",
        ..BrowserProfile::EMPTY
    },
    BrowserProfile {
        user_agent: "Mozilla/5.0 (Linux; Android 10; K) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Mobile Safari/537.36",
        accept_language: "en-US,en;q=0.9",
        accept_encoding: "gzip, deflate, br",
        accept: "text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,image/webp,image/apng,*/*;q=0.8",
        sec_ch_ua: r#""Google Chrome";v="131", "Chromium";v="131", "Not_A Brand";v="24""#,
        sec_ch_ua_platform: r#""Android""#,
        sec_ch_ua_mobile: "?1",
        sec_fetch_site: "none",
        sec_fetch_mode: "navigate",
        sec_fetch_dest: "document",
        upgrade_insecure: "1",
        ..BrowserProfile::EMPTY
    },
    BrowserProfile {
        user_agent: "Mozilla/5.0 (iPhone; CPU iPhone OS 18_2 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.2 Mobile/15E148 Safari/604.1",
        accept_language: "en-US,en;q=0.9",
        accept_encoding: "gzip, deflate, br",
        accept: "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
        sec_fetch_site: "none",
        sec_fetch_mode: "navigate",
        sec_fetch_dest: "document",
        ..BrowserProfile::EMPTY
    },
];

#[derive(Debug, Default)]
pub struct HeaderRotator;

impl HeaderRotator {
    pub fn new() -> Self {
        Self
    }

    pub fn random_profile(&self) -> BrowserProfile {
        BROWSER_PROFILES[(rand::random::<f64>() * BROWSER_PROFILES.len() as f64) as usize % BROWSER_PROFILES.len()]
    }

    /// Pick a random profile and return the headers to send (30 percent of the time with `DNT: 1`).
    pub fn headers(&self) -> HashMap<String, String> {
        let p = self.random_profile();
        let mut h: HashMap<String, String> =
            p.headers().into_iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        if rand::random::<f32>() < 0.3 {
            h.insert("DNT".into(), "1".into());
        }
        h
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotator_produces_user_agent() {
        let hr = HeaderRotator::new();
        for _ in 0..50 {
            let h = hr.headers();
            assert!(h.contains_key("User-Agent") && h.contains_key("Accept"));
        }
    }

    #[test]
    fn profiles_are_complete() {
        assert_eq!(BROWSER_PROFILES.len(), 9);
        assert!(BROWSER_PROFILES.iter().all(|p| !p.user_agent.is_empty() && !p.accept.is_empty()));
    }
}
