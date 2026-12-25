//! The bounded HTTP/1.1 request-head parser behind `vaultline serve`
//! (ADR-014). Bytes in, a request head or a refusal out: no I/O, so it is
//! unit-tested, mutation-tested and fuzzed (`fuzz/fuzz_targets/http_request.rs`).
//!
//! It accepts only what the API needs. The target is used as sent
//! (percent-encoding is refused, not decoded). A body is framed by
//! `Content-Length` only; any `Transfer-Encoding` is refused, so a proxy
//! and this server can never disagree on where a request ends.

/// The largest request head read.
pub const HEAD_LIMIT: usize = 16 * 1024;
/// The largest request body read.
pub const BODY_LIMIT: usize = 1024 * 1024;

/// A parsed request head.
#[derive(Debug, PartialEq, Eq)]
pub struct Head {
    pub method: String,
    /// The path part of the target, as sent.
    pub path: String,
    /// `k=v` pairs of the query, in order; a bare `k` has an empty value.
    pub query: Vec<(String, String)>,
    /// Header names in lower case, values trimmed.
    pub headers: Vec<(String, String)>,
    pub content_length: usize,
}

impl Head {
    /// The first header with this (lower-case) name.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }

    /// The first query value with this name.
    pub fn query(&self, name: &str) -> Option<&str> {
        self.query
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }
}

/// Why a request was refused: the HTTP status to answer with.
#[derive(Debug, PartialEq, Eq)]
pub struct Refusal {
    pub status: u16,
    pub message: String,
}

impl Refusal {
    pub fn new(status: u16, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }
}

/// Where the head ends: the index just past the first `\r\n\r\n`.
pub fn head_end(bytes: &[u8]) -> Option<usize> {
    bytes
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|i| i + 4)
}

fn bad(message: &str) -> Refusal {
    Refusal::new(400, message)
}

fn is_token_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b"!#$&'*+-.^_`|~".contains(&b)
}

/// Parse a request head (the bytes up to and including `\r\n\r\n`).
pub fn parse_head(head: &[u8]) -> Result<Head, Refusal> {
    if head.len() > HEAD_LIMIT {
        return Err(Refusal::new(431, "the request head is over 16 KiB"));
    }
    // Visible ASCII, space, tab and CRLF only: no obs-text, no NUL.
    if head
        .iter()
        .any(|&b| !(b == b'\r' || b == b'\n' || b == b'\t' || (b' '..=b'~').contains(&b)))
    {
        return Err(bad(
            "the request head holds a byte that is not printable ASCII",
        ));
    }
    let text = std::str::from_utf8(head).map_err(|_| bad("the request head is not ASCII"))?;
    let text = text
        .strip_suffix("\r\n\r\n")
        .ok_or_else(|| bad("the request head does not end with an empty line"))?;
    let mut lines = text.split("\r\n");
    if text
        .split("\r\n")
        .any(|l| l.contains('\n') || l.contains('\r'))
    {
        return Err(bad("lines must end with CRLF"));
    }

    let request_line = lines.next().unwrap_or_default();
    let mut parts = request_line.split(' ');
    let (Some(method), Some(target), Some(version), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(bad("the request line is not METHOD TARGET VERSION"));
    };
    if method.is_empty() || method.len() > 16 || !method.bytes().all(|b| b.is_ascii_uppercase()) {
        return Err(bad("the method is not a plain upper-case word"));
    }
    if version != "HTTP/1.1" && version != "HTTP/1.0" {
        return Err(Refusal::new(505, "only HTTP/1.1 and HTTP/1.0 are served"));
    }
    if !target.starts_with('/') {
        return Err(bad("the target must be a path starting with /"));
    }
    if target.contains('%') || target.contains('#') || target.contains('\t') {
        return Err(bad(
            "the target must not be percent-encoded or hold a fragment",
        ));
    }
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let query = query
        .split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| {
            let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
            (k.to_string(), v.to_string())
        })
        .collect();

    let mut headers = Vec::new();
    for line in lines {
        if line.starts_with(' ') || line.starts_with('\t') {
            return Err(bad("folded header lines are not accepted"));
        }
        let (name, value) = line
            .split_once(':')
            .ok_or_else(|| bad("a header line has no colon"))?;
        if name.is_empty() || !name.bytes().all(is_token_char) {
            return Err(bad("a header name is empty or holds an invalid character"));
        }
        headers.push((
            name.to_ascii_lowercase(),
            value.trim_matches([' ', '\t']).to_string(),
        ));
    }

    if headers.iter().any(|(n, _)| n == "transfer-encoding") {
        return Err(Refusal::new(
            501,
            "Transfer-Encoding is not accepted: send Content-Length",
        ));
    }
    let count = |name: &str| headers.iter().filter(|(n, _)| n == name).count();
    if count("host") != 1 {
        return Err(bad("exactly one Host header is required"));
    }
    let content_length = match count("content-length") {
        0 => 0,
        1 => {
            let value = headers
                .iter()
                .find(|(n, _)| n == "content-length")
                .map(|(_, v)| v.as_str())
                .unwrap_or_default();
            if value.is_empty() || value.len() > 10 || !value.bytes().all(|b| b.is_ascii_digit()) {
                return Err(bad("Content-Length is not a number"));
            }
            let length: usize = value
                .parse()
                .map_err(|_| bad("Content-Length is not a number"))?;
            if length > BODY_LIMIT {
                return Err(Refusal::new(413, "the request body is over 1 MiB"));
            }
            length
        }
        _ => return Err(bad("more than one Content-Length header")),
    };

    Ok(Head {
        method: method.to_string(),
        path: path.to_string(),
        query,
        headers,
        content_length,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Result<Head, Refusal> {
        parse_head(text.as_bytes())
    }

    fn status(text: &str) -> u16 {
        parse(text).expect_err("refused").status
    }

    #[test]
    fn a_plain_request_parses() {
        let head = parse(
            "POST /api/v1/apps/shop/operations?limit=5&offline HTTP/1.1\r\nHost: 127.0.0.1:8737\r\nAuthorization:  Bearer abc \r\nContent-Length: 12\r\n\r\n",
        )
        .expect("parses");
        assert_eq!(head.method, "POST");
        assert_eq!(head.path, "/api/v1/apps/shop/operations");
        assert_eq!(head.query("limit"), Some("5"));
        assert_eq!(head.query("offline"), Some(""));
        assert_eq!(head.header("authorization"), Some("Bearer abc"));
        assert_eq!(head.header("host"), Some("127.0.0.1:8737"));
        assert_eq!(head.content_length, 12);
    }

    #[test]
    fn framing_ambiguities_are_refused() {
        let base = "GET / HTTP/1.1\r\nHost: h\r\n";
        assert_eq!(
            status(&format!("{base}Transfer-Encoding: chunked\r\n\r\n")),
            501
        );
        assert_eq!(
            status(&format!(
                "{base}Content-Length: 1\r\nContent-Length: 1\r\n\r\n"
            )),
            400
        );
        assert_eq!(status(&format!("{base}Content-Length: +1\r\n\r\n")), 400);
        assert_eq!(status(&format!("{base}Content-Length: 1 1\r\n\r\n")), 400);
        assert_eq!(
            status(&format!("{base}Content-Length: 1048577\r\n\r\n")),
            413
        );
        assert_eq!(
            parse(&format!("{base}Content-Length: 1048576\r\n\r\n"))
                .expect("at the limit")
                .content_length,
            BODY_LIMIT
        );
    }

    #[test]
    fn malformed_heads_are_refused() {
        for text in [
            "GET / HTTP/1.1\r\n\r\n",                           // no Host
            "GET / HTTP/1.1\r\nHost: a\r\nHost: b\r\n\r\n",     // two Hosts
            "GET  / HTTP/1.1\r\nHost: h\r\n\r\n",               // double space
            "get / HTTP/1.1\r\nHost: h\r\n\r\n",                // lower-case method
            "GET api HTTP/1.1\r\nHost: h\r\n\r\n",              // not a path
            "GET /a%2e HTTP/1.1\r\nHost: h\r\n\r\n",            // percent-encoded
            "GET / HTTP/1.1\r\nHost: h\r\n folded\r\n\r\n",     // obs-fold
            "GET / HTTP/1.1\r\nHost h\r\n\r\n",                 // no colon
            "GET / HTTP/1.1\r\nBad Name: x\r\nHost: h\r\n\r\n", // space in name
            "GET / HTTP/1.1\nHost: h\r\n\r\n",                  // bare LF
            "GET / HTTP/1.1\r\nHost: h\u{1}\r\n\r\n",           // control byte
            "GET / HTTP/1.1\r\nHost: h\r\n",                    // no empty line
        ] {
            assert_eq!(status(text), 400, "{text:?}");
        }
        assert_eq!(status("GET / HTTP/2\r\nHost: h\r\n\r\n"), 505);
        let long = format!(
            "GET / HTTP/1.1\r\nHost: h\r\nX: {}\r\n\r\n",
            "a".repeat(HEAD_LIMIT)
        );
        assert_eq!(status(&long), 431);
    }

    #[test]
    fn head_end_finds_the_empty_line() {
        assert_eq!(head_end(b"GET / HTTP/1.1\r\nHost: h\r\n\r\nbody"), Some(27));
        assert_eq!(head_end(b"GET / HTTP/1.1\r\nHost: h\r\n"), None);
    }

    /// The stable-rust mutation round (as for the config parser): random
    /// edits of valid heads never panic, and anything accepted is within
    /// the limits.
    #[test]
    fn mutated_heads_never_panic() {
        let seeds: [&[u8]; 3] = [
            b"GET /api/v1/version HTTP/1.1\r\nHost: 127.0.0.1:8737\r\n\r\n",
            b"POST /api/v1/apps/x/operations?a=b HTTP/1.1\r\nHost: h\r\nContent-Length: 10\r\nAuthorization: Bearer t\r\n\r\n",
            b"PUT /api/v1/apps/x/config HTTP/1.0\r\nhost: h\r\ncontent-length: 0\r\n\r\n",
        ];
        let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        for round in 0..2000 {
            let mut bytes = seeds[round % seeds.len()].to_vec();
            for _ in 0..(next() % 6 + 1) {
                let at = (next() as usize) % bytes.len().max(1);
                match next() % 4 {
                    0 => bytes[at] = next() as u8,
                    1 => bytes.insert(at, next() as u8),
                    2 if bytes.len() > 1 => {
                        bytes.remove(at);
                    }
                    _ => bytes.insert(at, b"\r\n:% ?=&"[(next() % 8) as usize]),
                }
            }
            if let Ok(head) = parse_head(&bytes) {
                assert!(head.content_length <= BODY_LIMIT);
                assert!(head.path.starts_with('/'));
            }
            if let Some(end) = head_end(&bytes) {
                let _ = parse_head(&bytes[..end]);
            }
        }
    }
}
