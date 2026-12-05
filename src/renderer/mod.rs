//! Headless-Chrome JavaScript rendering with a capped tab pool and idle shutdown.
pub mod pool;
pub use pool::{Stats, TabPool};

use anyhow::{Result, anyhow};
use headless_chrome::{Browser, LaunchOptions};
use std::ffi::OsString;
use std::sync::Arc;
use std::time::Duration;

pub const DEFAULT_MAX_TABS: usize = 4;
pub const DEFAULT_IDLE_TIMEOUT: Duration = Duration::from_secs(60);
const DEFAULT_USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

#[derive(Debug, Clone)]
pub struct Config {
    pub max_tabs: usize,
    pub idle_timeout: Duration,
    pub disable_gpu: bool,
    pub extra_flags: Vec<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            max_tabs: DEFAULT_MAX_TABS,
            idle_timeout: DEFAULT_IDLE_TIMEOUT,
            disable_gpu: true,
            extra_flags: Vec::new(),
        }
    }
}

impl Config {
    pub fn normalized(mut self) -> Self {
        if self.max_tabs == 0 {
            self.max_tabs = DEFAULT_MAX_TABS;
        }
        if self.idle_timeout.is_zero() {
            self.idle_timeout = DEFAULT_IDLE_TIMEOUT;
        }
        self
    }
}

/// A parsed `--chrome-flag`: a bare switch, `name=value`, or an explicit boolean.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FlagValue {
    Bool(bool),
    Str(String),
}

/// Parse `"--name"`, `"name=value"`, `"name=true|false"`; empty input yields `None`.
pub fn parse_chrome_flag(raw: &str) -> Option<(String, FlagValue)> {
    let raw = raw.trim().trim_start_matches('-');
    if raw.is_empty() {
        return None;
    }
    match raw.split_once('=') {
        None => Some((raw.to_string(), FlagValue::Bool(true))),
        Some((n, v)) => Some(match v.to_lowercase().as_str() {
            "true" => (n.to_string(), FlagValue::Bool(true)),
            "false" => (n.to_string(), FlagValue::Bool(false)),
            _ => (n.to_string(), FlagValue::Str(v.to_string())),
        }),
    }
}

/// Command-line switches for Chrome (`--name` or `--name=value`); false booleans are dropped.
pub fn chrome_args(cfg: &Config) -> Vec<String> {
    let mut args = vec![
        "--headless=new".to_string(),
        "--no-sandbox".into(),
        "--disable-dev-shm-usage".into(),
        format!("--user-agent={DEFAULT_USER_AGENT}"),
    ];
    if cfg.disable_gpu {
        args.push("--disable-gpu".into());
    }
    for raw in &cfg.extra_flags {
        match parse_chrome_flag(raw) {
            Some((n, FlagValue::Bool(true))) => args.push(format!("--{n}")),
            Some((n, FlagValue::Str(v))) => args.push(format!("--{n}={v}")),
            _ => {}
        }
    }
    args
}

pub struct ChromeRenderer {
    config: Config,
    pool: TabPool<Browser>,
}

impl ChromeRenderer {
    pub fn new() -> Result<Self> {
        Self::with_config(Config::default())
    }

    /// Chrome is launched lazily on the first render, so construction succeeds without Chrome.
    pub fn with_config(cfg: Config) -> Result<Self> {
        let cfg = cfg.normalized();
        let args = chrome_args(&cfg);
        let start: Box<dyn Fn() -> Result<Browser> + Send + Sync> = Box::new(move || {
            let os_args: Vec<OsString> = args.iter().map(OsString::from).collect();
            let opts = LaunchOptions::default_builder()
                .headless(false) // flags above already request headless; avoid duplicate switches
                .sandbox(false)
                .idle_browser_timeout(Duration::from_secs(3600))
                .args(os_args.iter().map(|a| a.as_os_str()).collect())
                .build()
                .map_err(|e| anyhow!("chrome launch options: {e}"))?;
            Browser::new(opts).map_err(|e| anyhow!("failed to launch Chrome: {e}"))
        });
        let pool = TabPool::new(cfg.max_tabs, cfg.idle_timeout, start);
        Ok(Self { config: cfg, pool })
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    pub fn stats(&self) -> Stats {
        self.pool.stats()
    }

    /// Render `url`, returning the outer HTML after `body` is ready plus a 2s JS settle wait.
    pub fn render(&self, url: &str, timeout: Duration) -> Result<String> {
        let lease = self.pool.acquire(timeout).map_err(|e| anyhow!("render pool: {e}"))?;
        let result = (|| -> Result<String> {
            let browser: Arc<Browser> = lease.resource();
            let tab = browser.new_tab().map_err(|e| anyhow!("failed to render page: {e}"))?;
            tab.set_default_timeout(timeout);
            let r = (|| {
                tab.navigate_to(url)?;
                tab.wait_for_element("body")?;
                std::thread::sleep(Duration::from_secs(2).min(timeout));
                tab.get_content()
            })();
            let _ = tab.close(true);
            r.map_err(|e| anyhow!("failed to render page: {e}"))
        })();
        lease.release(result.is_err());
        result
    }

    pub fn close(&self) {
        self.pool.close();
    }
}

/// Heuristic: does this HTML look like an unrendered JavaScript app shell?
pub fn should_render(html: &str) -> bool {
    if html.len() < 500 {
        return true;
    }
    const INDICATORS: [&str; 9] = [
        "<div id=\"root\"></div>",
        "<div id=\"app\"></div>",
        "<noscript>You need to enable JavaScript",
        "JavaScript is required",
        "Please enable JavaScript",
        "__NEXT_DATA__",
        "ng-app",
        "v-app",
        "data-reactroot",
    ];
    let lower = html.to_lowercase();
    INDICATORS.iter().any(|i| lower.contains(&i.to_lowercase()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_render_heuristics() {
        let static_content = format!("<html><body>{}</body></html>", "Static content with lots of text ".repeat(30));
        assert!(!should_render(&static_content));
        assert!(should_render("<html><script>console.log('test')</script></html>")); // short
        assert!(should_render("<html><div data-reactroot></div></html>"));
        let big_next = format!("<html>{}<script id=\"__NEXT_DATA__\"></script></html>", "x".repeat(600));
        assert!(should_render(&big_next));
        let big_root = format!("<html>{}<div id=\"root\"></div></html>", "x".repeat(600));
        assert!(should_render(&big_root));
    }

    #[test]
    fn parse_flags() {
        use FlagValue::*;
        assert_eq!(parse_chrome_flag("--window-size=1280,800"), Some(("window-size".into(), Str("1280,800".into()))));
        assert_eq!(parse_chrome_flag("headless"), Some(("headless".into(), Bool(true))));
        assert_eq!(parse_chrome_flag("  --disable-gpu=false "), Some(("disable-gpu".into(), Bool(false))));
        assert_eq!(parse_chrome_flag("x=TRUE"), Some(("x".into(), Bool(true))));
        assert_eq!(parse_chrome_flag("--"), None);
        assert_eq!(parse_chrome_flag(""), None);
    }

    #[test]
    fn config_normalization_and_args() {
        let c = Config { max_tabs: 0, idle_timeout: Duration::ZERO, ..Default::default() }.normalized();
        assert_eq!((c.max_tabs, c.idle_timeout), (4, Duration::from_secs(60)));
        let c = Config {
            extra_flags: vec!["disable-gpu=false".into(), "window-size=1,2".into()],
            disable_gpu: false,
            ..Default::default()
        };
        let a = chrome_args(&c);
        assert!(a.contains(&"--window-size=1,2".to_string()) && !a.iter().any(|x| x == "--disable-gpu"));
    }

    #[test]
    fn renderer_constructs_without_chrome() {
        let r = ChromeRenderer::with_config(Config { max_tabs: 2, ..Default::default() }).unwrap();
        assert_eq!(r.config().max_tabs, 2);
        assert_eq!(r.stats().browser_start, 0);
        r.close();
    }
}
