//! Deterministic local fixture website shared by both implementations.
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

pub struct Fixture {
    pub port: u16,
    robots: Arc<AtomicBool>,
    hits: Arc<Mutex<Vec<(String, String)>>>,
}

pub const NORM_HREFS: &[&str] = &[
    "/a b",
    "/a%20b",
    "/ü",
    "/a?b=1&a=2",
    "/a?a=1&a=0",
    "/a?x=%zz",
    "/a?x=1;y=2",
    "/a?",
    "/a?utm_source=1",
    "/a?utm_source=1&k=v",
    "?q=1",
    "x/../y",
    "./z",
    "../up",
    "//other.test/p",
    "HTTP://127.0.0.1:{P}/UPPER",
    "/a#frag",
    "/p|q",
    "/{x}",
    "/a\\b",
    "http://127.0.0.1:{P}",
    "http://127.0.0.1:{P}?x=1",
    "http://[::1]:9/v6",
    "/a/./b/../c",
    "/%7Euser",
    "/a+b",
    "/a?q=a+b",
    "/a?q=a%2Bb",
    "/a?q=%E2%82%AC",
    "/?",
    "/a//b",
    "  /spaced  ",
    "http://user:pw@127.0.0.1:{P}/u",
    "/a?gclid=1&fbclid=2",
    "/Path/CaSe?Key=Val",
    "/a?b=&c",
    "/a?=v",
    "/a?&&b=1&&",
    "/é?ü=ö",
];

fn page(body: &str) -> String {
    format!("<html><head><title>T</title></head><body>{body}</body></html>")
}

fn handle(path: &str, port: u16, robots: bool) -> (u16, String, Vec<(&'static str, String)>) {
    let host = format!("http://127.0.0.1:{port}");
    let ok = |b: String| (200u16, b, vec![]);
    match path {
        "/robots.txt" => {
            if robots {
                ok(format!("User-agent: ParityBot\nDisallow: /private\nCrawl-delay: 0.1\n\nUser-agent: *\nDisallow: /\n\nSitemap: {host}/sitemap-listed.xml\n"))
            } else {
                (404, "not found".into(), vec![])
            }
        }
        "/" => ok(format!(
            "<html><head><title>Home &amp; Co</title><link rel=\"canonical\" href=\"/canon\"><link rel=\"alternate\" href=\"/alt\"><link rel=\"stylesheet\" href=\"/style.css\"></head><body>\
             <nav><a href=\"/a\">About us</a></nav><a href=\"/b?utm_source=x&z=1&a=2#frag\">B</a><a href=\"/dir/c\">C</a><a href=\"/a\">dup</a>\
             <a href=\"mailto:x@y.z\">m</a><a href=\"javascript:void(0)\">j</a><a href=\"#top\">t</a><a href=\"http://localhost:{port}/ext\">ext</a>\
             <a href=\"/private\">p</a><a href=\"/missing\">gone</a><a href=\"/redirect\">r</a><a href=\"{host}/abs\">abs</a>\
             <footer><a href=\"/footer-link\" class=\"hidden\">hf</a><a href=\"/footer2\">Footer page</a></footer></body></html>"
        )),
        "/a" => ok(page("<a href=\"/deep1\">deep</a><a href=\"/\">home</a>")),
        "/b" => ok(page("<p>leaf b</p>")),
        "/dir/c" => ok(page("<a href=\"../a\">up</a><a href=\"d\">d</a><a href=\"/dir/c?x=1&utm_campaign=z\">self</a>")),
        "/dir/d" => ok(page("<p>leaf d</p>")),
        "/deep1" => ok(page("<a href=\"/deep2\">2</a>")),
        "/deep2" => ok(page("<a href=\"/deep3\">3</a>")),
        "/deep3" => ok(page("<p>bottom</p>")),
        "/abs" | "/ext" | "/canon" | "/alt" | "/footer-link" | "/footer2" | "/s1" | "/s2" | "/s3" | "/private" | "/pair2" => ok(page(&format!("<p>leaf {path}</p>"))),
        "/r/" => ok("<html><head><title>resume home</title></head><body><a href=\"/r/a\">a</a><a href=\"/r/b\">b</a><a href=\"/r/c\">c</a></body></html>".into()),
        "/r/a" | "/r/b" | "/r/c" => ok(page(&format!("<p>leaf {path}</p>"))),
        "/pair" => ok(page("<a href=\"/pair2\">next</a>")),
        "/redirect" => (301, String::new(), vec![("Location", "/a".to_string())]),
        "/slow" => {
            thread::sleep(Duration::from_millis(1500));
            ok(page("<p>slow</p>"))
        }
        "/flaky" => (503, "try later".into(), vec![]),
        "/js" => ok("<html><body><script>var a=document.createElement('a');a.href='/js-found';a.textContent='found';document.body.appendChild(a);</script></body></html>".into()),
        "/js-found" => ok(page("<p>js found</p>")),
        "/sitemap.xml" => ok(format!("<?xml version=\"1.0\"?><urlset><url><loc>{host}/s1</loc></url><url><loc>{host}/sub-sitemap.xml</loc></url></urlset>")),
        "/sub-sitemap.xml" => ok(format!("<urlset><url><loc>{host}/s2</loc></url></urlset>")),
        "/sitemap-listed.xml" => ok(format!("<urlset><url><loc>{host}/s3</loc></url></urlset>")),
        "/norm" => {
            let links: String = NORM_HREFS.iter().map(|h| format!("<a href=\"{}\">x</a>", h.replace("{P}", &port.to_string()))).collect();
            ok(page(&links))
        }
        _ => (404, "not found".into(), vec![]),
    }
}

impl Fixture {
    pub fn start() -> Self {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let port = server.server_addr().to_ip().unwrap().port();
        let robots = Arc::new(AtomicBool::new(false));
        let hits = Arc::new(Mutex::new(Vec::new()));
        let (r2, h2) = (robots.clone(), hits.clone());
        thread::spawn(move || {
            for req in server.incoming_requests() {
                let (r3, h3) = (r2.clone(), h2.clone());
                thread::spawn(move || {
                    let path = req.url().to_string();
                    let ua = req
                        .headers()
                        .iter()
                        .find(|h| h.field.equiv("User-Agent"))
                        .map(|h| h.value.to_string())
                        .unwrap_or_default();
                    if path != "/robots.txt" {
                        h3.lock().unwrap().push((path.clone(), ua));
                    }
                    let (code, body, extra) = handle(&path, port, r3.load(Ordering::SeqCst));
                    let mut resp = tiny_http::Response::from_string(body).with_status_code(code);
                    resp.add_header(
                        tiny_http::Header::from_bytes(&b"Content-Type"[..], &b"text/html; charset=utf-8"[..]).unwrap(),
                    );
                    for (k, v) in extra {
                        resp.add_header(tiny_http::Header::from_bytes(k.as_bytes(), v.as_bytes()).unwrap());
                    }
                    let _ = req.respond(resp);
                });
            }
        });
        Self { port, robots, hits }
    }

    pub fn set_robots(&self, on: bool) {
        self.robots.store(on, Ordering::SeqCst);
    }
    pub fn clear_hits(&self) {
        self.hits.lock().unwrap().clear();
    }
    /// Paths requested since the last `clear_hits` (robots.txt excluded), in arrival order.
    pub fn hit_paths(&self) -> Vec<String> {
        self.hits.lock().unwrap().iter().map(|(p, _)| p.clone()).collect()
    }
    pub fn user_agents(&self) -> Vec<String> {
        self.hits.lock().unwrap().iter().map(|(_, u)| u.clone()).collect()
    }
}
