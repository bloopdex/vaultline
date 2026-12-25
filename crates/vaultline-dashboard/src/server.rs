//! HTTP: connections, requests, responses, static files, security headers
//! and proxy trust (ADR-015 decision 11). The request parser is
//! `vaultline-core::http`, the bounded, fuzzed one `vaultline serve` uses.

use serde_json::{Value, json};
use std::io::{Read, Write};
use std::net::{IpAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use vaultline_core::http::{self, Head, Refusal};

const IO_TIMEOUT: Duration = Duration::from_secs(30);
const REQUEST_DEADLINE: Duration = Duration::from_secs(30);
const MAX_CONNECTIONS: usize = 64;
/// API bodies are small JSON documents.
const API_BODY_LIMIT: usize = 64 * 1024;

pub const CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' data:; \
font-src 'self'; connect-src 'self'; object-src 'none'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'";

/// Replaced in `index.html` by the page's style nonce.
const NONCE_PLACEHOLDER: &str = "__CSP_NONCE__";

/// An address or a network in CIDR notation.
#[derive(Clone, Debug)]
pub struct Net {
    addr: IpAddr,
    prefix: u8,
}

impl Net {
    pub fn parse(text: &str) -> Result<Net, String> {
        let (a, p) = text.split_once('/').unwrap_or((text, ""));
        let addr: IpAddr = a
            .parse()
            .map_err(|_| format!("{text:?} is not an address or CIDR network"))?;
        let max = if addr.is_ipv4() { 32 } else { 128 };
        let prefix = if p.is_empty() {
            max
        } else {
            p.parse::<u8>()
                .ok()
                .filter(|p| *p <= max)
                .ok_or_else(|| format!("{text:?}: bad prefix"))?
        };
        Ok(Net { addr, prefix })
    }

    pub fn contains(&self, ip: IpAddr) -> bool {
        let ip = match ip {
            IpAddr::V6(v6) => v6.to_ipv4_mapped().map(IpAddr::V4).unwrap_or(ip),
            v4 => v4,
        };
        match (self.addr, ip) {
            (IpAddr::V4(n), IpAddr::V4(i)) => {
                let mask = if self.prefix == 0 {
                    0
                } else {
                    u32::MAX << (32 - self.prefix)
                };
                u32::from(n) & mask == u32::from(i) & mask
            }
            (IpAddr::V6(n), IpAddr::V6(i)) => {
                let mask = if self.prefix == 0 {
                    0
                } else {
                    u128::MAX << (128 - self.prefix)
                };
                u128::from(n) & mask == u128::from(i) & mask
            }
            _ => false,
        }
    }
}

pub struct Config {
    pub public_hosts: Vec<String>,
    pub trusted_proxies: Vec<Net>,
    pub web_dir: Option<PathBuf>,
}

pub struct Request {
    pub head: Head,
    pub body: Vec<u8>,
    /// The client: the peer, or from `X-Forwarded-For` when the peer is a
    /// trusted proxy.
    pub client_ip: IpAddr,
    /// HTTPS end to end: a trusted proxy said `X-Forwarded-Proto: https`.
    /// A loopback peer without a proxy also counts (development).
    pub secure: bool,
}

impl Request {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.head.header(name)
    }

    pub fn cookie(&self, name: &str) -> Option<&str> {
        self.head
            .headers
            .iter()
            .filter(|(k, _)| k.eq_ignore_ascii_case("cookie"))
            .flat_map(|(_, v)| v.split(';'))
            .filter_map(|pair| pair.trim().split_once('='))
            .find(|(k, _)| *k == name)
            .map(|(_, v)| v)
    }

    pub fn json(&self) -> Result<Value, Response> {
        if self.body.len() > API_BODY_LIMIT {
            return Err(Response::error(
                413,
                "invalid",
                "The request body is too large.",
            ));
        }
        serde_json::from_slice(&self.body)
            .map_err(|_| Response::error(400, "invalid", "The request body is not JSON."))
    }
}

pub struct Response {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Response {
    pub fn json(status: u16, value: &Value) -> Response {
        Response {
            status,
            headers: vec![
                ("Content-Type".into(), "application/json".into()),
                ("Cache-Control".into(), "no-store".into()),
            ],
            body: value.to_string().into_bytes(),
        }
    }
    pub fn ok(value: Value) -> Response {
        Response::json(200, &value)
    }
    pub fn no_content() -> Response {
        Response {
            status: 204,
            headers: vec![("Cache-Control".into(), "no-store".into())],
            body: vec![],
        }
    }
    pub fn error(status: u16, code: &str, message: &str) -> Response {
        Response::json(
            status,
            &json!({"error": {"code": code, "message": message}}),
        )
    }
    pub fn with_header(mut self, name: &str, value: String) -> Response {
        self.headers.push((name.into(), value));
        self
    }

    fn bytes(&self, head_only: bool) -> Vec<u8> {
        let reason = match self.status {
            200 => "OK",
            201 => "Created",
            204 => "No Content",
            304 => "Not Modified",
            400 => "Bad Request",
            401 => "Unauthorized",
            403 => "Forbidden",
            404 => "Not Found",
            405 => "Method Not Allowed",
            408 => "Request Timeout",
            409 => "Conflict",
            413 => "Content Too Large",
            421 => "Misdirected Request",
            429 => "Too Many Requests",
            431 => "Request Header Fields Too Large",
            501 => "Not Implemented",
            502 => "Bad Gateway",
            503 => "Service Unavailable",
            _ => "Response",
        };
        let mut out = format!("HTTP/1.1 {} {reason}\r\n", self.status);
        for (k, v) in &self.headers {
            out.push_str(&format!("{k}: {v}\r\n"));
        }
        // The page itself carries a CSP with its own style nonce.
        if !self
            .headers
            .iter()
            .any(|(k, _)| k == "Content-Security-Policy")
        {
            out.push_str(&format!("Content-Security-Policy: {CSP}\r\n"));
        }
        for (k, v) in [
            ("X-Content-Type-Options", "nosniff"),
            ("X-Frame-Options", "DENY"),
            ("Referrer-Policy", "no-referrer"),
            ("Cross-Origin-Opener-Policy", "same-origin"),
            ("Cross-Origin-Resource-Policy", "same-origin"),
            (
                "Permissions-Policy",
                "camera=(), microphone=(), geolocation=(), payment=(), usb=()",
            ),
        ] {
            out.push_str(&format!("{k}: {v}\r\n"));
        }
        out.push_str(&format!(
            "Content-Length: {}\r\nConnection: close\r\n\r\n",
            self.body.len()
        ));
        let mut bytes = out.into_bytes();
        if !head_only {
            bytes.extend_from_slice(&self.body);
        }
        bytes
    }
}

/// Who the client is, and whether the request came over HTTPS.
pub fn client_and_scheme(config: &Config, peer: IpAddr, head: &Head) -> (IpAddr, bool) {
    let from_proxy = config.trusted_proxies.iter().any(|n| n.contains(peer));
    if !from_proxy {
        return (peer, peer.is_loopback());
    }
    // The rightmost address that is not a trusted proxy.
    let forwarded: Vec<IpAddr> = head
        .headers
        .iter()
        .filter(|(k, _)| k.eq_ignore_ascii_case("x-forwarded-for"))
        .flat_map(|(_, v)| v.split(','))
        .filter_map(|s| s.trim().parse().ok())
        .collect();
    let client = forwarded
        .iter()
        .rev()
        .find(|ip| !config.trusted_proxies.iter().any(|n| n.contains(**ip)))
        .copied()
        .unwrap_or(peer);
    let https = head.header("x-forwarded-proto").is_some_and(|p| {
        p.split(',')
            .next_back()
            .is_some_and(|last| last.trim().eq_ignore_ascii_case("https"))
    });
    (client, https)
}

pub fn host_allowed(config: &Config, head: &Head) -> bool {
    let host = head.header("host").unwrap_or_default().to_ascii_lowercase();
    config.public_hosts.contains(&host)
}

pub trait Handler: Send + Sync + 'static {
    fn api(&self, request: &Request) -> Response;
    fn config(&self) -> &Config;
}

pub fn run<H: Handler>(listener: TcpListener, handler: Arc<H>) -> ! {
    let connections = Arc::new(AtomicUsize::new(0));
    loop {
        match listener.accept() {
            Ok((mut stream, peer)) => {
                if connections.fetch_add(1, Ordering::SeqCst) >= MAX_CONNECTIONS {
                    connections.fetch_sub(1, Ordering::SeqCst);
                    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
                    let _ = stream.write_all(
                        &Response::error(503, "busy", "Too many connections.").bytes(false),
                    );
                    continue;
                }
                let handler = Arc::clone(&handler);
                let connections = Arc::clone(&connections);
                std::thread::spawn(move || {
                    handle(&*handler, stream, peer.ip());
                    connections.fetch_sub(1, Ordering::SeqCst);
                });
            }
            Err(e) => {
                tracing::warn!(error = %e, "accept failed");
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }
}

fn handle<H: Handler>(handler: &H, mut stream: TcpStream, peer: IpAddr) {
    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
    let started = Instant::now();
    let (response, line, head_only, client) = match read_request(&mut stream) {
        Ok((head, body)) => {
            let line = format!("{} {}", head.method, head.path);
            let head_only = head.method == "HEAD";
            let config = handler.config();
            let (client_ip, secure) = client_and_scheme(config, peer, &head);
            let response = if !host_allowed(config, &head) {
                Response::error(
                    421,
                    "misdirected",
                    "This server does not answer for that host name.",
                )
            } else {
                let request = Request {
                    head,
                    body,
                    client_ip,
                    secure,
                };
                route(handler, &request)
            };
            (response, line, head_only, client_ip)
        }
        Err(refusal) => (
            Response::error(refusal.status, "invalid", &refusal.message),
            "(unparsed)".into(),
            false,
            peer,
        ),
    };
    // Never the query string, a header or a body: no secret reaches the log.
    tracing::info!(
        request = %line, status = response.status, client = %client,
        ms = started.elapsed().as_millis() as u64, "request"
    );
    let _ = stream.write_all(&response.bytes(head_only));
    let _ = stream.flush();
}

fn route<H: Handler>(handler: &H, request: &Request) -> Response {
    let path = request.head.path.as_str();
    if path == "/api" || path.starts_with("/api/") {
        return handler.api(request);
    }
    if path == "/healthz" {
        return Response::ok(json!({"ok": true}));
    }
    if !matches!(request.head.method.as_str(), "GET" | "HEAD") {
        return Response::error(405, "method", "Only GET and HEAD are served outside /api/.");
    }
    match &handler.config().web_dir {
        Some(dir) => static_file(dir, path),
        None => Response::error(404, "not-found", "No web files are configured (--web-dir)."),
    }
}

fn content_type(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" | "map" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "txt" => "text/plain; charset=utf-8",
        "webmanifest" => "application/manifest+json",
        _ => "application/octet-stream",
    }
}

/// A file under `dir`, or `index.html` for an application route. Only
/// plain path segments: no `..`, no hidden files, nothing outside `dir`.
pub fn static_file(dir: &Path, url_path: &str) -> Response {
    let relative = url_path.trim_start_matches('/');
    let segments: Vec<&str> = relative.split('/').filter(|s| !s.is_empty()).collect();
    if segments
        .iter()
        .any(|s| s.starts_with('.') || s.contains('\\') || s.contains(':'))
    {
        return Response::error(404, "not-found", "Not found.");
    }
    let mut file = dir.to_path_buf();
    for s in &segments {
        file.push(s);
    }
    let is_asset_like = segments.last().is_some_and(|s| s.contains('.'));
    let (file, index) = if segments.is_empty() || (!is_asset_like && !file.is_file()) {
        (dir.join("index.html"), true)
    } else {
        (file, false)
    };
    let canonical_root = match dir.canonicalize() {
        Ok(p) => p,
        Err(_) => return Response::error(404, "not-found", "Not found."),
    };
    let Ok(canonical) = file.canonicalize() else {
        return Response::error(404, "not-found", "Not found.");
    };
    if !canonical.starts_with(&canonical_root) || !canonical.is_file() {
        return Response::error(404, "not-found", "Not found.");
    }
    let mut body = Vec::new();
    if std::fs::File::open(&canonical)
        .and_then(|mut f| f.read_to_end(&mut body))
        .is_err()
    {
        return Response::error(404, "not-found", "Not found.");
    }
    let mut headers = vec![(
        "Content-Type".to_string(),
        content_type(&canonical).to_string(),
    )];
    if canonical.file_name().is_some_and(|n| n == "index.html") {
        // A fresh nonce per page for the <style> elements the UI library
        // injects (dialog scroll lock); inline styles stay refused otherwise.
        let nonce = crate::crypto::token();
        body = String::from_utf8_lossy(&body)
            .replace(NONCE_PLACEHOLDER, &nonce)
            .into_bytes();
        headers.push((
            "Content-Security-Policy".into(),
            CSP.replace(
                "style-src 'self'",
                &format!("style-src 'self' 'nonce-{nonce}'"),
            ),
        ));
    }
    let cache = if index {
        "no-cache"
    } else if segments.first() == Some(&"assets") {
        "public, max-age=31536000, immutable"
    } else {
        "public, max-age=3600"
    };
    headers.push(("Cache-Control".into(), cache.into()));
    Response {
        status: 200,
        headers,
        body,
    }
}

fn read_request(stream: &mut TcpStream) -> Result<(Head, Vec<u8>), Refusal> {
    let failed = |e: std::io::Error| match e.kind() {
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut => {
            Refusal::new(408, "the request did not arrive in time")
        }
        _ => Refusal::new(400, "the connection failed while reading"),
    };
    let deadline = Instant::now() + REQUEST_DEADLINE;
    let read = |stream: &mut TcpStream, chunk: &mut [u8]| {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(Refusal::new(408, "the request did not arrive in time"));
        }
        let _ = stream.set_read_timeout(Some(left.min(IO_TIMEOUT)));
        stream.read(chunk).map_err(failed)
    };
    let mut buf = Vec::with_capacity(2048);
    let mut chunk = [0u8; 4096];
    let end = loop {
        if let Some(end) = http::head_end(&buf) {
            break end;
        }
        if buf.len() > http::HEAD_LIMIT {
            return Err(Refusal::new(431, "the request head is over 16 KiB"));
        }
        let n = read(stream, &mut chunk)?;
        if n == 0 {
            return Err(Refusal::new(
                400,
                "the connection closed inside the request head",
            ));
        }
        buf.extend_from_slice(&chunk[..n]);
    };
    let head = http::parse_head(&buf[..end])?;
    if head.content_length > API_BODY_LIMIT {
        return Err(Refusal::new(413, "the request body is over 64 KiB"));
    }
    let mut body = buf[end..].to_vec();
    while body.len() < head.content_length {
        let n = read(stream, &mut chunk)?;
        if n == 0 {
            return Err(Refusal::new(
                400,
                "the connection closed inside the request body",
            ));
        }
        body.extend_from_slice(&chunk[..n]);
    }
    body.truncate(head.content_length);
    Ok((head, body))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn head(text: &str) -> Head {
        http::parse_head(text.as_bytes()).expect("head")
    }

    #[test]
    fn networks() {
        let n = Net::parse("172.18.0.0/16").expect("net");
        assert!(n.contains("172.18.4.5".parse().expect("ip")));
        assert!(!n.contains("172.19.0.1".parse().expect("ip")));
        assert!(n.contains("::ffff:172.18.0.3".parse().expect("ip")));
        assert!(
            Net::parse("10.0.0.1")
                .expect("host")
                .contains("10.0.0.1".parse().expect("ip"))
        );
        assert!(Net::parse("10.0.0.0/33").is_err());
        assert!(Net::parse("nonsense").is_err());
    }

    #[test]
    fn forwarded_headers_count_only_from_trusted_proxies() {
        let config = Config {
            public_hosts: vec!["vault.example".into()],
            trusted_proxies: vec![Net::parse("172.18.0.0/16").expect("net")],
            web_dir: None,
        };
        let h = head(
            "GET / HTTP/1.1\r\nHost: vault.example\r\nX-Forwarded-For: 6.6.6.6, 203.0.113.9\r\nX-Forwarded-Proto: https\r\n\r\n",
        );
        // From the proxy: the rightmost untrusted address, and HTTPS.
        let (ip, secure) = client_and_scheme(&config, "172.18.0.3".parse().expect("ip"), &h);
        assert_eq!(ip.to_string(), "203.0.113.9");
        assert!(secure);
        // From anywhere else: the headers are ignored.
        let (ip, secure) = client_and_scheme(&config, "198.51.100.7".parse().expect("ip"), &h);
        assert_eq!(ip.to_string(), "198.51.100.7");
        assert!(!secure, "a forged X-Forwarded-Proto is not HTTPS");
        // Loopback without a proxy is development: secure.
        let (_, secure) = client_and_scheme(
            &config,
            "127.0.0.1".parse().expect("ip"),
            &head("GET / HTTP/1.1\r\nHost: x\r\n\r\n"),
        );
        assert!(secure);
        let plain =
            head("GET / HTTP/1.1\r\nHost: vault.example\r\nX-Forwarded-Proto: http\r\n\r\n");
        assert!(!client_and_scheme(&config, "172.18.0.3".parse().expect("ip"), &plain).1);
    }

    #[test]
    fn host_header_must_be_listed() {
        let config = Config {
            public_hosts: vec!["vault.example".into()],
            trusted_proxies: vec![],
            web_dir: None,
        };
        assert!(host_allowed(
            &config,
            &head("GET / HTTP/1.1\r\nHost: VAULT.example\r\n\r\n")
        ));
        assert!(!host_allowed(
            &config,
            &head("GET / HTTP/1.1\r\nHost: evil.example\r\n\r\n")
        ));
    }

    #[test]
    fn the_page_gets_a_fresh_style_nonce_in_its_body_and_its_csp() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("index.html"),
            r#"<meta name="csp-nonce" content="__CSP_NONCE__">"#,
        )
        .expect("index");
        let nonce_of = |r: &Response| {
            let body = String::from_utf8(r.body.clone()).expect("utf8");
            let n = body
                .split("content=\"")
                .nth(1)
                .and_then(|s| s.split('"').next())
                .expect("nonce")
                .to_string();
            let csp = r
                .headers
                .iter()
                .find(|(k, _)| k == "Content-Security-Policy")
                .map(|(_, v)| v.clone())
                .expect("csp");
            assert!(
                csp.contains(&format!("style-src 'self' 'nonce-{n}';")),
                "{csp}"
            );
            assert!(!csp.contains("unsafe-inline"));
            n
        };
        let a = nonce_of(&static_file(dir.path(), "/"));
        let b = nonce_of(&static_file(dir.path(), "/restore"));
        assert_eq!(a.len(), 43);
        assert_ne!(a, b, "a nonce is never reused");
        // One CSP header on the wire, the page's own.
        let wire = String::from_utf8(static_file(dir.path(), "/").bytes(false)).expect("utf8");
        assert_eq!(wire.matches("Content-Security-Policy:").count(), 1);
    }

    #[test]
    fn static_files_stay_inside_the_web_directory() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("index.html"), "<html>").expect("index");
        std::fs::create_dir(dir.path().join("assets")).expect("assets");
        std::fs::write(dir.path().join("assets").join("app-1.js"), "js").expect("js");
        std::fs::write(dir.path().join(".secret"), "no").expect("hidden");
        let outside = tempfile::tempdir().expect("outside");
        std::fs::write(outside.path().join("passwd"), "root").expect("outside file");

        let r = static_file(dir.path(), "/assets/app-1.js");
        assert_eq!((r.status, r.body.as_slice()), (200, b"js".as_slice()));
        assert!(
            r.headers
                .iter()
                .any(|(k, v)| k == "Cache-Control" && v.contains("immutable"))
        );
        assert_eq!(static_file(dir.path(), "/").body, b"<html>");
        assert_eq!(
            static_file(dir.path(), "/restore/new").body,
            b"<html>",
            "app routes get index.html"
        );
        assert_eq!(static_file(dir.path(), "/missing.js").status, 404);
        assert_eq!(static_file(dir.path(), "/.secret").status, 404);
        assert_eq!(static_file(dir.path(), "/../passwd").status, 404);
        assert_eq!(static_file(dir.path(), "/assets/../../passwd").status, 404);
        let escape = format!(
            "/{}",
            outside
                .path()
                .join("passwd")
                .display()
                .to_string()
                .replace('\\', "/")
        );
        assert_ne!(static_file(dir.path(), &escape).body, b"root");
    }

    #[test]
    fn every_response_carries_the_security_headers() {
        let bytes = String::from_utf8(Response::ok(json!({})).bytes(false)).expect("utf8");
        for h in [
            "Content-Security-Policy: default-src 'self'",
            "X-Frame-Options: DENY",
            "X-Content-Type-Options: nosniff",
            "Referrer-Policy: no-referrer",
        ] {
            assert!(bytes.contains(h), "{h}");
        }
        assert!(!bytes.contains("Access-Control-Allow-Origin"), "no CORS");
    }

    #[test]
    fn cookies_parse() {
        let h = head(
            "GET / HTTP/1.1\r\nHost: x\r\nCookie: a=1; __Host-vaultline_session=abc; b=2\r\n\r\n",
        );
        let r = Request {
            head: h,
            body: vec![],
            client_ip: "127.0.0.1".parse().expect("ip"),
            secure: true,
        };
        assert_eq!(r.cookie("__Host-vaultline_session"), Some("abc"));
        assert_eq!(r.cookie("c"), None);
    }
}
