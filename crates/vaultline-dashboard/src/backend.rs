//! The client for `vaultline serve`. The token stays here: it is never
//! part of a response to the browser (ADR-015 decision 1).

use serde_json::Value;
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// The `serve` API major this dashboard speaks.
pub const API_MAJOR: u64 = 1;

pub struct Backend {
    /// `host:port`, also sent as the `Host` header.
    authority: String,
    token: String,
    version: Mutex<Option<(Instant, Result<Version, String>)>>,
}

#[derive(Clone, Debug)]
pub struct Version {
    pub api: u64,
    pub vaultline: String,
}

impl Version {
    pub fn compatible(&self) -> bool {
        self.api == API_MAJOR
    }
    /// `GET /apps/<app>/doctor` arrived in 3.1.0.
    pub fn has_doctor(&self) -> bool {
        let mut parts = self
            .vaultline
            .split(['.', '-'])
            .map(|p| p.parse::<u64>().unwrap_or(0));
        let (major, minor) = (parts.next().unwrap_or(0), parts.next().unwrap_or(0));
        (major, minor) >= (3, 1)
    }
}

pub struct Reply {
    pub status: u16,
    pub body: Value,
}

impl Backend {
    /// `url` is `http://host:port` (no path, no TLS: `serve` has none and
    /// sits on a private network).
    pub fn new(url: &str, token: String) -> Result<Backend, String> {
        let authority = url
            .strip_prefix("http://")
            .ok_or("--api-url must start with http://")?
            .trim_end_matches('/');
        if authority.is_empty() || authority.contains('/') || !authority.contains(':') {
            return Err("--api-url is http://host:port".into());
        }
        let token = token.trim().to_string();
        if token.len() < 32 || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("the API token file does not hold a vaultline serve token".into());
        }
        Ok(Backend {
            authority: authority.to_string(),
            token,
            version: Mutex::new(None),
        })
    }

    /// The server's version, cached for 30 seconds.
    pub fn version(&self) -> Result<Version, String> {
        let mut cached = self.version.lock().expect("version cache");
        if let Some((at, v)) = cached.as_ref()
            && at.elapsed() < Duration::from_secs(30)
        {
            return v.clone();
        }
        let fresh = self
            .call("GET", "version", None, Duration::from_secs(10))
            .and_then(|r| {
                if r.status != 200 {
                    return Err(format!(
                        "vaultline serve answered {} to GET /version",
                        r.status
                    ));
                }
                Ok(Version {
                    api: r.body["api"]
                        .as_u64()
                        .ok_or("no `api` in the version document")?,
                    vaultline: r.body["vaultline"]
                        .as_str()
                        .unwrap_or("unknown")
                        .to_string(),
                })
            });
        *cached = Some((Instant::now(), fresh.clone()));
        fresh
    }

    /// One request to `/api/v1/<path>`. Reads can run a child for up to
    /// 5 minutes on the server side, so the timeout is generous.
    pub fn call(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        timeout: Duration,
    ) -> Result<Reply, String> {
        let unreachable =
            |e: std::io::Error| format!("cannot reach vaultline serve at {}: {e}", self.authority);
        let addr = self
            .authority
            .to_socket_addrs()
            .map_err(unreachable)?
            .next()
            .ok_or_else(|| format!("{} resolves to nothing", self.authority))?;
        let mut stream =
            TcpStream::connect_timeout(&addr, Duration::from_secs(5)).map_err(unreachable)?;
        stream
            .set_read_timeout(Some(timeout))
            .map_err(unreachable)?;
        stream
            .set_write_timeout(Some(Duration::from_secs(10)))
            .map_err(unreachable)?;
        let payload = body.map(|b| b.to_string()).unwrap_or_default();
        let mut request = format!(
            "{method} /api/v1/{path} HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {}\r\nConnection: close\r\n",
            self.authority, self.token
        );
        if body.is_some() {
            request.push_str(&format!(
                "Content-Type: application/json\r\nContent-Length: {}\r\n",
                payload.len()
            ));
        }
        request.push_str("\r\n");
        request.push_str(&payload);
        stream.write_all(request.as_bytes()).map_err(unreachable)?;
        let mut raw = Vec::new();
        stream
            .take(64 * 1024 * 1024)
            .read_to_end(&mut raw)
            .map_err(|e| format!("vaultline serve did not answer in time: {e}"))?;
        parse_reply(&raw)
    }
}

fn parse_reply(raw: &[u8]) -> Result<Reply, String> {
    let end = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or("vaultline serve sent an incomplete response")?;
    let head = std::str::from_utf8(&raw[..end]).map_err(|_| "a non-UTF-8 response head")?;
    let status: u16 = head
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .ok_or("a response without a status")?;
    let body = &raw[end + 4..];
    let body = if body.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(body)
            .map_err(|e| format!("vaultline serve sent invalid JSON: {e}"))?
    };
    Ok(Reply { status, body })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_and_tokens_are_checked() {
        let token = "ab".repeat(32);
        assert!(Backend::new("http://127.0.0.1:8737", token.clone()).is_ok());
        assert!(Backend::new("https://127.0.0.1:8737", token.clone()).is_err());
        assert!(Backend::new("http://127.0.0.1:8737/api", token.clone()).is_err());
        assert!(Backend::new("http://127.0.0.1", token).is_err());
        assert!(Backend::new("http://127.0.0.1:8737", "short".into()).is_err());
    }

    #[test]
    fn replies_parse() {
        let r =
            parse_reply(b"HTTP/1.1 409 Conflict\r\nContent-Length: 2\r\n\r\n{}").expect("parse");
        assert_eq!(r.status, 409);
        assert!(parse_reply(b"HTTP/1.1 200 OK\r\n").is_err());
        assert!(parse_reply(b"HTTP/1.1 200 OK\r\n\r\nnot json").is_err());
    }

    #[test]
    fn doctor_needs_3_1() {
        let v = |s: &str| Version {
            api: 1,
            vaultline: s.into(),
        };
        assert!(!v("3.0.1").has_doctor());
        assert!(v("3.1.0").has_doctor());
        assert!(v("4.0.0").has_doctor());
        assert!(v("3.10.2-rc1").has_doctor());
    }

    #[test]
    fn only_api_major_1_is_compatible() {
        let v = |api: u64| Version {
            api,
            vaultline: "3.1.0".into(),
        };
        assert!(v(1).compatible());
        assert!(!v(0).compatible());
        assert!(!v(2).compatible());
    }
}
