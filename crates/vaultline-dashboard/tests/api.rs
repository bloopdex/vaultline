//! The dashboard server end to end: the real `vaultline-dashboard` binary
//! in front of a real `vaultline serve`, driven over raw HTTP the way a
//! browser and an attacker would. Backups and restores run real restic.

use hmac::{Hmac, KeyInit, Mac};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const RESTIC_PASSWORD: &str = "dashboard-test-repository-password";
const ADMIN_PASSWORD: &str = "tram-lantern-ochre-47";
const HOST: &str = "dash.test";

const CONFIG: &str = r#"version: 2
application:
  name: shop
  sources:
    files:
      - name: uploads
        paths: ["{uploads}"]
  storage:
    kind: local
    path: "{repos}"
    password_env: VAULTLINE_TEST_PASSWORD
  policies:
    - name: default
      retention: { keep_last: 3 }
      verification: { level: 2 }
  restore:
    steps:
      - restore_files: { source: uploads, target: "{restore}/uploads" }
"#;

fn skip(reason: &str) {
    if std::env::var_os("VAULTLINE_TEST_REQUIRE").is_some() {
        panic!("VAULTLINE_TEST_REQUIRE is set, but this test would skip: {reason}");
    }
    eprintln!("skipping: {reason}");
}

fn yaml_path(p: &Path) -> String {
    p.display().to_string().replace('\\', "/")
}

/// The `vaultline` binary of the same build (target/<profile>/).
fn vaultline_bin() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("VAULTLINE_BIN") {
        return Some(PathBuf::from(p));
    }
    let name = if cfg!(windows) {
        "vaultline.exe"
    } else {
        "vaultline"
    };
    // Beside this package's own binary, in the target directory, or (the
    // old layout) two levels above this test; Cargo's build-dir layout
    // keeps tests under target/<profile>/build/, so all three are tried.
    let mut candidates =
        vec![Path::new(env!("CARGO_BIN_EXE_vaultline-dashboard")).with_file_name(name)];
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target"));
    for profile in ["debug", "release"] {
        candidates.push(target.join(profile).join(name));
    }
    if let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|e| Some(e.parent()?.parent()?.to_path_buf()))
    {
        candidates.push(dir.join(name));
    }
    candidates.into_iter().find(|p| p.is_file())
}

fn restic_installed() -> bool {
    if let Some(bin) = std::env::var_os("VAULTLINE_RESTIC_BIN") {
        return PathBuf::from(bin).is_file();
    }
    Command::new("restic")
        .arg("version")
        .output()
        .is_ok_and(|o| o.status.success())
}

fn read_until(child: &mut Child, stdout: bool, marker: &str, log: &Path) -> String {
    let stream: Box<dyn Read + Send> = if stdout {
        Box::new(child.stdout.take().expect("stdout"))
    } else {
        Box::new(child.stderr.take().expect("stderr"))
    };
    let mut lines = BufReader::new(stream).lines();
    let mut seen = String::new();
    let found = loop {
        let Some(line) = lines.next() else {
            panic!("process ended before {marker:?}: {seen}");
        };
        let line = line.expect("line");
        seen.push_str(&line);
        seen.push('\n');
        if let Some(rest) = line.split(marker).nth(1) {
            break rest.split(' ').next().expect("addr").to_string();
        }
    };
    // Keep draining into a log file, which the secrecy test reads.
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log)
        .expect("log");
    file.write_all(seen.as_bytes()).expect("log");
    std::thread::spawn(move || {
        for line in lines.map_while(Result::ok) {
            let _ = writeln!(file, "{line}");
        }
    });
    found
}

struct Proc(Child);
impl Drop for Proc {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Stack {
    dir: tempfile::TempDir,
    vaultline: PathBuf,
    serve: Option<Proc>,
    serve_addr: String,
    dash: Option<Proc>,
    addr: String,
    token: String,
    extra: Vec<String>,
}

struct Reply {
    status: u16,
    head: String,
    body: Value,
    raw: String,
}

impl Reply {
    fn cookie(&self) -> Option<String> {
        self.head
            .lines()
            .find(|l| l.to_ascii_lowercase().starts_with("set-cookie:"))
            .map(|l| l.split_once(':').expect("header").1.trim().to_string())
    }
    fn session_cookie(&self) -> String {
        let c = self.cookie().expect("a Set-Cookie header");
        c.split(';').next().expect("pair").to_string()
    }
}

#[derive(Default, Clone)]
struct Client {
    cookie: Option<String>,
    csrf: Option<String>,
}

impl Stack {
    /// `None` when the binaries are missing (the test then skips).
    fn new(extra: &[&str]) -> Option<Stack> {
        let Some(vaultline) = vaultline_bin() else {
            skip("the vaultline binary is not built (cargo build --workspace)");
            return None;
        };
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir_all(dir.path().join("uploads")).expect("dir");
        std::fs::write(dir.path().join("uploads").join("photo.txt"), "photo").expect("file");
        let config = CONFIG
            .replace("{uploads}", &yaml_path(&dir.path().join("uploads")))
            .replace("{repos}", &yaml_path(&dir.path().join("repos")))
            .replace("{restore}", &yaml_path(&dir.path().join("restored")));
        std::fs::write(dir.path().join("vaultline.yml"), config).expect("config");
        let mut stack = Stack {
            dir,
            vaultline,
            serve: None,
            serve_addr: "127.0.0.1:0".into(),
            dash: None,
            addr: String::new(),
            token: String::new(),
            extra: extra.iter().map(|s| s.to_string()).collect(),
        };
        stack.start_serve();
        stack.start_dashboard();
        Some(stack)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn start_serve(&mut self) {
        let mut child = Command::new(&self.vaultline)
            .args(["serve", "--listen", &self.serve_addr, "--config"])
            .arg(self.path("vaultline.yml"))
            .env("VAULTLINE_TEST_PASSWORD", RESTIC_PASSWORD)
            .env("VAULTLINE_STATE_DIR", self.path("state"))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("serve starts");
        self.serve_addr = read_until(
            &mut child,
            true,
            "listening on http://",
            &self.path("serve.log"),
        );
        self.serve = Some(Proc(child));
        self.token = std::fs::read_to_string(self.path("state").join("api-token"))
            .expect("token")
            .trim()
            .to_string();
    }

    fn stop_serve(&mut self) {
        self.serve = None;
    }

    fn dashboard_cmd(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_vaultline-dashboard"));
        cmd.arg("--data-dir").arg(self.path("dash"));
        cmd
    }

    fn start_dashboard(&mut self) {
        let mut cmd = self.dashboard_cmd();
        cmd.args(["serve", "--listen", "127.0.0.1:0", "--public-host", HOST])
            .args(["--api-url", &format!("http://{}", self.serve_addr)])
            .arg("--api-token-file")
            .arg(self.path("state").join("api-token"))
            .arg("--restore-staging")
            .arg(self.path("staging"))
            .arg("--web-dir")
            .arg(self.path("web"))
            .args(&self.extra)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        std::fs::create_dir_all(self.path("web").join("assets")).expect("web");
        std::fs::write(
            self.path("web").join("index.html"),
            "<!doctype html><title>Vaultline</title>",
        )
        .expect("index");
        std::fs::write(
            self.path("web").join("assets").join("app-1.js"),
            "console.log(1)",
        )
        .expect("asset");
        let mut child = cmd.spawn().expect("dashboard starts");
        self.addr = read_until(
            &mut child,
            false,
            "listening on http://",
            &self.path("dash.log"),
        );
        self.dash = Some(Proc(child));
    }

    fn restart_dashboard(&mut self) {
        self.dash = None;
        self.start_dashboard();
    }

    fn admin(&self, args: &[&str], stdin: &str) -> std::process::Output {
        let mut child = self
            .dashboard_cmd()
            .arg("admin")
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("admin");
        child
            .stdin
            .take()
            .expect("stdin")
            .write_all(stdin.as_bytes())
            .expect("write");
        child.wait_with_output().expect("admin output")
    }

    fn create(&self, username: &str, role: &str, password: &str) {
        let out = self.admin(
            &["create", "--username", username, "--role", role],
            &format!("{password}\n"),
        );
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn raw(&self, request: &str) -> Reply {
        let mut s = TcpStream::connect(&self.addr).expect("connect");
        s.set_read_timeout(Some(Duration::from_secs(120)))
            .expect("timeout");
        s.write_all(request.as_bytes()).expect("write");
        let mut out = Vec::new();
        s.read_to_end(&mut out).expect("read");
        let text = String::from_utf8_lossy(&out).to_string();
        let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
        Reply {
            status: head
                .split_whitespace()
                .nth(1)
                .and_then(|s| s.parse().ok())
                .expect("status"),
            head: head.to_string(),
            body: serde_json::from_str(body).unwrap_or(Value::Null),
            raw: text.clone(),
        }
    }

    fn send(
        &self,
        client: &Client,
        method: &str,
        path: &str,
        body: Option<Value>,
        extra: &[(&str, &str)],
    ) -> Reply {
        let mut req = format!("{method} {path} HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\n");
        if let Some(c) = &client.cookie {
            req.push_str(&format!("Cookie: {c}\r\n"));
        }
        if let Some(t) = &client.csrf {
            req.push_str(&format!("X-CSRF-Token: {t}\r\n"));
        }
        for (k, v) in extra {
            req.push_str(&format!("{k}: {v}\r\n"));
        }
        let payload = body.map(|b| b.to_string()).unwrap_or_default();
        if !payload.is_empty() || method != "GET" {
            req.push_str(&format!(
                "Content-Type: application/json\r\nContent-Length: {}\r\n",
                payload.len()
            ));
        }
        req.push_str("\r\n");
        req.push_str(&payload);
        self.raw(&req)
    }

    fn get(&self, client: &Client, path: &str) -> Reply {
        self.send(client, "GET", path, None, &[])
    }

    fn post(&self, client: &Client, path: &str, body: Value) -> Reply {
        self.send(client, "POST", path, Some(body), &[])
    }

    fn login(&self, username: &str, password: &str) -> Client {
        let r = self.post(
            &Client::default(),
            "/api/auth/login",
            json!({"username": username, "password": password}),
        );
        assert_eq!(r.status, 200, "{}", r.raw);
        let session = &r.body["session"];
        Client {
            cookie: Some(r.session_cookie()),
            csrf: session["csrf_token"].as_str().map(String::from),
        }
    }

    fn db(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(self.path("dash").join("dashboard.db")).expect("db")
    }

    fn wait_op(&self, client: &Client, id: &str) -> Value {
        let deadline = Instant::now() + Duration::from_secs(180);
        loop {
            let r = self.get(client, &format!("/api/operations/{id}"));
            assert_eq!(r.status, 200, "{}", r.raw);
            if r.body["state"] == "finished" {
                return r.body;
            }
            assert!(Instant::now() < deadline, "operation {id} did not finish");
            std::thread::sleep(Duration::from_millis(250));
        }
    }
}

fn totp(secret_b32: &str, unix: i64) -> String {
    const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
    let (mut buf, mut bits, mut key) = (0u32, 0u32, Vec::new());
    for c in secret_b32.bytes() {
        buf = (buf << 5) | A.iter().position(|&x| x == c).expect("base32") as u32;
        bits += 5;
        if bits >= 8 {
            key.push((buf >> (bits - 8)) as u8);
            bits -= 8;
        }
    }
    let mut mac = <Hmac<sha1::Sha1> as KeyInit>::new_from_slice(&key).expect("key");
    mac.update(&((unix / 30) as u64).to_be_bytes());
    let d = mac.finalize().into_bytes();
    let o = (d[19] & 15) as usize;
    let code = (u32::from(d[o] & 0x7f) << 24)
        | (u32::from(d[o + 1]) << 16)
        | (u32::from(d[o + 2]) << 8)
        | u32::from(d[o + 3]);
    format!("{:06}", code % 1_000_000)
}

fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("time")
        .as_secs() as i64
}

#[test]
fn bootstrap_then_login_sets_a_strict_cookie_and_logout_ends_it() {
    let Some(s) = Stack::new(&[]) else { return };
    let anon = Client::default();
    assert_eq!(s.get(&anon, "/api/meta").body["setup_required"], true);
    // No default account: nobody can sign in yet.
    let r = s.post(
        &anon,
        "/api/auth/login",
        json!({"username": "admin", "password": "admin"}),
    );
    assert_eq!(r.status, 401);

    // The bootstrap refuses a weak password, then creates the administrator.
    let weak = s.admin(&["create", "--username", "amina"], "short\n");
    assert!(!weak.status.success());
    s.create("amina", "admin", ADMIN_PASSWORD);
    assert_eq!(s.get(&anon, "/api/meta").body["setup_required"], false);

    let r = s.post(
        &anon,
        "/api/auth/login",
        json!({"username": "amina", "password": ADMIN_PASSWORD}),
    );
    assert_eq!(r.status, 200, "{}", r.raw);
    let cookie = r.cookie().expect("cookie");
    for attr in [
        "__Host-vaultline_session=",
        "Path=/",
        "Secure",
        "HttpOnly",
        "SameSite=Strict",
    ] {
        assert!(cookie.contains(attr), "{cookie} lacks {attr}");
    }
    assert!(!cookie.contains("Domain"), "{cookie}");
    let session = &r.body["session"];
    assert_eq!(session["user"]["role"], "admin");
    assert!(
        session["permissions"]
            .as_array()
            .expect("perms")
            .contains(&json!("users.manage"))
    );
    let client = Client {
        cookie: Some(r.session_cookie()),
        csrf: session["csrf_token"].as_str().map(String::from),
    };
    assert_eq!(s.get(&client, "/api/session").status, 200);

    // The database keeps the session's hash, never the cookie value.
    let token = client
        .cookie
        .as_ref()
        .expect("cookie")
        .split_once('=')
        .expect("pair")
        .1
        .to_string();
    let stored: String = s
        .db()
        .query_row("SELECT token_hash FROM sessions", [], |r| r.get(0))
        .expect("row");
    assert_ne!(stored, token);
    assert_eq!(stored.len(), 64);

    let out = s.post(&client, "/api/auth/logout", json!({}));
    assert_eq!(out.status, 204);
    assert!(out.cookie().expect("cleared").contains("Max-Age=0"));
    assert_eq!(
        s.get(&client, "/api/session").status,
        401,
        "the session is gone"
    );
}

#[test]
fn wrong_credentials_get_one_generic_answer_then_a_lockout() {
    let Some(s) = Stack::new(&[]) else { return };
    s.create("amina", "admin", ADMIN_PASSWORD);
    let anon = Client::default();
    let unknown = s.post(
        &anon,
        "/api/auth/login",
        json!({"username": "nobody", "password": "whatever-password"}),
    );
    let wrong = s.post(
        &anon,
        "/api/auth/login",
        json!({"username": "amina", "password": "not-the-password"}),
    );
    assert_eq!((unknown.status, wrong.status), (401, 401));
    assert_eq!(unknown.body, wrong.body, "no username enumeration");
    assert_eq!(
        wrong.body["error"]["message"],
        "Incorrect username or password."
    );
    for _ in 0..4 {
        s.post(
            &anon,
            "/api/auth/login",
            json!({"username": "amina", "password": "not-the-password"}),
        );
    }
    // Five failures: even the right password is refused for a while, with the same answer.
    let locked = s.post(
        &anon,
        "/api/auth/login",
        json!({"username": "amina", "password": ADMIN_PASSWORD}),
    );
    assert_eq!(locked.status, 401);
    assert_eq!(locked.body, wrong.body);
    let events: i64 = s
        .db()
        .query_row(
            "SELECT COUNT(*) FROM audit WHERE event = 'login.locked'",
            [],
            |r| r.get(0),
        )
        .expect("count");
    assert!(events >= 1);
    // The host command clears it.
    assert!(
        s.admin(&["enable", "--username", "amina"], "")
            .status
            .success()
    );
    assert_eq!(
        s.post(
            &anon,
            "/api/auth/login",
            json!({"username": "amina", "password": ADMIN_PASSWORD})
        )
        .status,
        200
    );
    // An address that keeps trying is cut off.
    let mut last = 0;
    for _ in 0..25 {
        last = s
            .post(
                &anon,
                "/api/auth/login",
                json!({"username": "x", "password": "y-y-y-y-y-y-y"}),
            )
            .status;
    }
    assert_eq!(last, 429);
}

#[test]
fn csrf_origin_host_and_scheme_are_enforced() {
    let Some(s) = Stack::new(&[]) else { return };
    s.create("amina", "admin", ADMIN_PASSWORD);
    let c = s.login("amina", ADMIN_PASSWORD);
    let body = json!({"theme": "dark", "density": "compact", "default_app": null});
    let no_token = Client {
        csrf: None,
        ..c.clone()
    };
    assert_eq!(
        s.send(
            &no_token,
            "PUT",
            "/api/account/preferences",
            Some(body.clone()),
            &[]
        )
        .body["error"]["code"],
        "csrf"
    );
    let bad_token = Client {
        csrf: Some("forged".into()),
        ..c.clone()
    };
    assert_eq!(
        s.send(
            &bad_token,
            "PUT",
            "/api/account/preferences",
            Some(body.clone()),
            &[]
        )
        .status,
        403
    );
    // A valid token from another site's page is still refused.
    let cross = s.send(
        &c,
        "PUT",
        "/api/account/preferences",
        Some(body.clone()),
        &[("Origin", "https://evil.example")],
    );
    assert_eq!(cross.body["error"]["code"], "csrf");
    let cross = s.send(
        &c,
        "PUT",
        "/api/account/preferences",
        Some(body.clone()),
        &[("Sec-Fetch-Site", "cross-site")],
    );
    assert_eq!(cross.status, 403);
    let ok = s.send(
        &c,
        "PUT",
        "/api/account/preferences",
        Some(body.clone()),
        &[
            ("Origin", "https://dash.test"),
            ("Sec-Fetch-Site", "same-origin"),
        ],
    );
    assert_eq!(ok.status, 200, "{}", ok.raw);
    // A cross-site login form post is refused too.
    let r = s.send(
        &Client::default(),
        "POST",
        "/api/auth/login",
        Some(json!({"username": "amina", "password": ADMIN_PASSWORD})),
        &[("Origin", "https://evil.example")],
    );
    assert_eq!(r.status, 403);

    // Host-header attacks.
    let r = s.raw("GET /api/meta HTTP/1.1\r\nHost: evil.example\r\nConnection: close\r\n\r\n");
    assert_eq!(r.status, 421);
    // No CORS, every security header.
    let r = s.send(
        &c,
        "GET",
        "/api/session",
        None,
        &[("Origin", "https://evil.example")],
    );
    assert!(
        !r.head.to_ascii_lowercase().contains("access-control-allow"),
        "{}",
        r.head
    );
    for h in [
        "Content-Security-Policy: default-src 'self'",
        "X-Frame-Options: DENY",
        "X-Content-Type-Options: nosniff",
        "Cache-Control: no-store",
    ] {
        assert!(r.head.contains(h), "{h}: {}", r.head);
    }
}

#[test]
fn behind_a_proxy_only_https_counts_and_forwarded_addresses_are_trusted_only_from_it() {
    let Some(s) = Stack::new(&["--trusted-proxy", "127.0.0.1"]) else {
        return;
    };
    s.create("amina", "admin", ADMIN_PASSWORD);
    let login = json!({"username": "amina", "password": ADMIN_PASSWORD});
    // The proxy says the client used plain HTTP: no login, no session.
    let r = s.send(
        &Client::default(),
        "POST",
        "/api/auth/login",
        Some(login.clone()),
        &[("X-Forwarded-Proto", "http")],
    );
    assert_eq!(r.body["error"]["code"], "https-required");
    let r = s.send(
        &Client::default(),
        "POST",
        "/api/auth/login",
        Some(login.clone()),
        &[],
    );
    assert_eq!(r.status, 403, "no X-Forwarded-Proto is not HTTPS");
    let r = s.send(
        &Client::default(),
        "POST",
        "/api/auth/login",
        Some(login),
        &[
            ("X-Forwarded-Proto", "https"),
            ("X-Forwarded-For", "6.6.6.6, 203.0.113.9"),
        ],
    );
    assert_eq!(r.status, 200, "{}", r.raw);
    let ip: String = s
        .db()
        .query_row(
            "SELECT ip FROM audit WHERE event = 'login.success' ORDER BY id DESC",
            [],
            |r| r.get(0),
        )
        .expect("ip");
    assert_eq!(ip, "203.0.113.9", "the address the trusted proxy saw");
}

#[test]
fn every_protected_route_needs_a_session_and_roles_are_enforced_by_the_server() {
    let Some(s) = Stack::new(&[]) else { return };
    s.create("amina", "admin", ADMIN_PASSWORD);
    s.create("omar", "operator", "operator-password-9x");
    s.create("vera", "viewer", "viewer-password-9x");
    let anon = Client::default();
    let routes: &[(&str, &str)] = &[
        ("GET", "/api/session"),
        ("GET", "/api/system"),
        ("GET", "/api/apps"),
        ("GET", "/api/apps/shop/status"),
        ("GET", "/api/apps/shop/history"),
        ("GET", "/api/apps/shop/snapshots"),
        ("GET", "/api/apps/shop/retention"),
        ("GET", "/api/apps/shop/config"),
        ("GET", "/api/apps/shop/doctor"),
        ("POST", "/api/apps/shop/operations"),
        ("GET", "/api/operations"),
        ("POST", "/api/operations/op-1/cancel"),
        ("GET", "/api/notifications"),
        ("GET", "/api/users"),
        ("POST", "/api/users"),
        ("GET", "/api/audit"),
        ("GET", "/api/settings"),
        ("PUT", "/api/settings"),
        ("GET", "/api/sessions"),
        ("POST", "/api/auth/reauth"),
        ("POST", "/api/account/password"),
        ("GET", "/api/anything-not-mapped"),
        ("GET", "/api/v1/apps"),
    ];
    for (method, path) in routes {
        let r = s.send(&anon, method, path, Some(json!({"kind": "backup"})), &[]);
        assert_eq!(r.status, 401, "{method} {path}: {}", r.raw);
        assert!(!r.raw.contains(&s.token), "the serve token never leaves");
    }
    let admin = s.login("amina", ADMIN_PASSWORD);
    let viewer = s.login("vera", "viewer-password-9x");
    let operator = s.login("omar", "operator-password-9x");
    // Viewers: read, preview; nothing that changes anything.
    assert_eq!(
        s.post(
            &viewer,
            "/api/apps/shop/operations",
            json!({"kind": "backup"})
        )
        .status,
        403
    );
    assert_eq!(
        s.post(
            &viewer,
            "/api/apps/shop/operations",
            json!({"kind": "verify", "snapshot": "latest"})
        )
        .status,
        403
    );
    assert_eq!(
        s.post(
            &viewer,
            "/api/apps/shop/operations",
            json!({"kind": "restore", "snapshot": "latest", "confirm": "shop"})
        )
        .status,
        403
    );
    assert_eq!(
        s.post(&viewer, "/api/operations/op-1/cancel", json!({}))
            .status,
        403
    );
    assert_eq!(s.get(&viewer, "/api/apps/shop/config").status, 403);
    for path in ["/api/users", "/api/audit", "/api/settings", "/api/sessions"] {
        assert_eq!(s.get(&viewer, path).status, 403, "{path}");
        assert_eq!(s.get(&operator, path).status, 403, "{path}");
    }
    assert_eq!(
        s.post(
            &operator,
            "/api/users",
            json!({"username": "x", "role": "admin", "temporary_password": "abcdefghijklmnop"})
        )
        .status,
        403
    );
    // Escalation through the user API is refused for non-admins, and an
    // admin cannot lock the system out.
    let me = s.get(&admin, "/api/session").body["user"]["id"]
        .as_i64()
        .expect("id");
    let r = s.send(
        &admin,
        "PATCH",
        &format!("/api/users/{me}"),
        Some(json!({"role": "viewer"})),
        &[],
    );
    assert_eq!(r.status, 409, "{}", r.raw);
    let r = s.send(
        &operator,
        "PATCH",
        &format!("/api/users/{me}"),
        Some(json!({"role": "viewer"})),
        &[],
    );
    assert_eq!(r.status, 403);
    // Operators see configuration without its path; admins with it.
    let r = s.get(&operator, "/api/apps/shop/config");
    assert_eq!(r.status, 200, "{}", r.raw);
    assert!(r.body.get("path").is_none());
    assert!(
        s.get(&admin, "/api/apps/shop/config")
            .body
            .get("path")
            .is_some()
    );
    // Unknown request fields are refused rather than passed on.
    let r = s.post(
        &admin,
        "/api/apps/shop/operations",
        json!({"kind": "backup", "target": "/etc"}),
    );
    assert_eq!(r.status, 400, "{}", r.raw);
    let r = s.post(
        &admin,
        "/api/apps/..%2fetc/operations",
        json!({"kind": "backup"}),
    );
    assert_eq!(r.status, 400, "{}", r.raw);
}

#[test]
fn temporary_passwords_must_be_changed_and_changing_one_ends_other_sessions() {
    let Some(s) = Stack::new(&[]) else { return };
    s.create("amina", "admin", ADMIN_PASSWORD);
    let admin = s.login("amina", ADMIN_PASSWORD);
    let r = s.post(&admin, "/api/users", json!({"username": "omar", "display_name": "Omar", "role": "operator", "temporary_password": "first-temp-pass-42"}));
    assert_eq!(r.status, 201, "{}", r.raw);
    let omar_id = r.body["id"].as_i64().expect("id");
    let weak = s.post(
        &admin,
        "/api/users",
        json!({"username": "zed", "role": "viewer", "temporary_password": "password1234"}),
    );
    assert_eq!(weak.status, 400);

    let omar = s.login("omar", "first-temp-pass-42");
    assert_eq!(
        s.get(&omar, "/api/session").body["user"]["must_change_password"],
        true
    );
    assert_eq!(
        s.get(&omar, "/api/apps").body["error"]["code"],
        "password-change-required"
    );
    let other = s.login("omar", "first-temp-pass-42");
    let r = s.post(
        &omar,
        "/api/account/password",
        json!({"current_password": "first-temp-pass-42", "new_password": "omar"}),
    );
    assert_eq!(r.status, 400);
    let r = s.post(
        &omar,
        "/api/account/password",
        json!({"current_password": "first-temp-pass-42", "new_password": "a-better-pass-phrase"}),
    );
    assert_eq!(r.status, 204, "{}", r.raw);
    assert_eq!(s.get(&omar, "/api/apps").status, 200, "now past the gate");
    assert_eq!(
        s.get(&other, "/api/session").status,
        401,
        "the other session ended"
    );

    // Disabling ends every session; the account cannot sign in.
    let r = s.send(
        &admin,
        "PATCH",
        &format!("/api/users/{omar_id}"),
        Some(json!({"active": false})),
        &[],
    );
    assert_eq!(r.status, 200, "{}", r.raw);
    assert_eq!(s.get(&omar, "/api/session").status, 401);
    let r = s.post(
        &Client::default(),
        "/api/auth/login",
        json!({"username": "omar", "password": "a-better-pass-phrase"}),
    );
    assert_eq!(r.status, 401);
    // An admin reset forces a change again.
    s.send(
        &admin,
        "PATCH",
        &format!("/api/users/{omar_id}"),
        Some(json!({"active": true})),
        &[],
    );
    assert_eq!(
        s.post(
            &admin,
            &format!("/api/users/{omar_id}/password"),
            json!({"temporary_password": "second-temp-pass-42"})
        )
        .status,
        204
    );
    let omar = s.login("omar", "second-temp-pass-42");
    assert_eq!(
        s.get(&omar, "/api/session").body["user"]["must_change_password"],
        true
    );
}

#[test]
fn sessions_expire_when_idle_or_old_and_survive_a_restart() {
    let Some(mut s) = Stack::new(&[]) else { return };
    s.create("amina", "admin", ADMIN_PASSWORD);
    let a = s.login("amina", ADMIN_PASSWORD);
    let b = s.login("amina", ADMIN_PASSWORD);
    let c = s.login("amina", ADMIN_PASSWORD);
    s.restart_dashboard();
    assert_eq!(
        s.get(&a, "/api/session").status,
        200,
        "sessions persist across a restart"
    );
    let db = s.db();
    let ids: Vec<String> = {
        let mut stmt = db
            .prepare("SELECT id FROM sessions ORDER BY created_at")
            .expect("prep");
        stmt.query_map([], |r| r.get(0))
            .expect("q")
            .map(|r| r.expect("id"))
            .collect()
    };
    db.execute(
        "UPDATE sessions SET last_seen_at = '2000-01-01T00:00:00.000Z' WHERE id = ?1",
        [&ids[1]],
    )
    .expect("idle");
    db.execute(
        "UPDATE sessions SET expires_at = '2000-01-01T00:00:00.000Z' WHERE id = ?1",
        [&ids[2]],
    )
    .expect("old");
    let r = s.get(&b, "/api/session");
    assert_eq!(r.status, 401);
    assert!(
        r.body["error"]["message"]
            .as_str()
            .expect("msg")
            .contains("expired")
    );
    assert_eq!(s.get(&c, "/api/session").status, 401);
    // Revocation from the account page.
    let list = s.get(&a, "/api/account/sessions");
    assert_eq!(list.body["sessions"].as_array().expect("list").len(), 1);
    let d = s.login("amina", ADMIN_PASSWORD);
    let did = s.get(&d, "/api/account/sessions").body["sessions"]
        .as_array()
        .expect("l")
        .iter()
        .find(|x| x["current"] == true)
        .expect("cur")["id"]
        .as_str()
        .expect("id")
        .to_string();
    assert_eq!(
        s.send(
            &a,
            "DELETE",
            &format!("/api/account/sessions/{did}"),
            None,
            &[]
        )
        .status,
        204
    );
    assert_eq!(s.get(&d, "/api/session").status, 401);
    // A login never keeps the cookie it was given (no fixation).
    let r = s.send(
        &Client {
            cookie: a.cookie.clone(),
            csrf: None,
        },
        "POST",
        "/api/auth/login",
        Some(json!({"username": "amina", "password": ADMIN_PASSWORD})),
        &[],
    );
    assert_eq!(r.status, 200);
    assert_ne!(Some(r.session_cookie()), a.cookie);
    assert_eq!(
        s.get(&a, "/api/session").status,
        401,
        "the presented session was ended"
    );
}

#[test]
fn totp_mfa_enrolls_challenges_refuses_replays_and_takes_recovery_codes_once() {
    let Some(s) = Stack::new(&[]) else { return };
    s.create("amina", "admin", ADMIN_PASSWORD);
    let c = s.login("amina", ADMIN_PASSWORD);
    let setup = s.post(&c, "/api/account/mfa/setup", json!({}));
    assert_eq!(setup.status, 200, "{}", setup.raw);
    let secret = setup.body["secret"].as_str().expect("secret").to_string();
    assert!(
        setup.body["otpauth_uri"]
            .as_str()
            .expect("uri")
            .starts_with("otpauth://totp/Vaultline:amina%40dash.test?secret=")
    );
    assert_eq!(
        s.post(&c, "/api/account/mfa/enable", json!({"code": "000000"}))
            .status,
        400
    );
    let enabled = s.post(
        &c,
        "/api/account/mfa/enable",
        json!({"code": totp(&secret, now_unix())}),
    );
    assert_eq!(enabled.status, 200, "{}", enabled.raw);
    let codes: Vec<String> = enabled.body["recovery_codes"]
        .as_array()
        .expect("codes")
        .iter()
        .map(|c| c.as_str().expect("s").to_string())
        .collect();
    assert_eq!(codes.len(), 10);
    // Recovery codes are stored hashed.
    let stored: String = s
        .db()
        .query_row("SELECT recovery_codes FROM users", [], |r| r.get(0))
        .expect("codes");
    assert!(!stored.contains(&codes[0]));

    let anon = Client::default();
    let first = s.post(
        &anon,
        "/api/auth/login",
        json!({"username": "amina", "password": ADMIN_PASSWORD}),
    );
    assert_eq!(first.body["mfa_required"], true);
    let pending = Client {
        cookie: Some(first.session_cookie()),
        csrf: None,
    };
    assert_eq!(
        s.get(&pending, "/api/session").status,
        401,
        "a pending login is not a session"
    );
    assert_eq!(
        s.post(&pending, "/api/auth/mfa", json!({"code": "123456"}))
            .status,
        401
    );
    // The code used to enable is already spent: wait for the next step.
    let mut code = totp(&secret, now_unix());
    if s.post(&pending, "/api/auth/mfa", json!({"code": code}))
        .status
        != 200
    {
        std::thread::sleep(Duration::from_secs((30 - now_unix() % 30 + 1) as u64));
        code = totp(&secret, now_unix());
        let done = s.post(&pending, "/api/auth/mfa", json!({"code": code}));
        assert_eq!(done.status, 200, "{}", done.raw);
    }
    // The same code cannot sign in twice.
    let again = s.post(
        &anon,
        "/api/auth/login",
        json!({"username": "amina", "password": ADMIN_PASSWORD}),
    );
    let pending = Client {
        cookie: Some(again.session_cookie()),
        csrf: None,
    };
    assert_eq!(
        s.post(&pending, "/api/auth/mfa", json!({"code": code}))
            .status,
        401,
        "replay refused"
    );
    let rec = s.post(
        &pending,
        "/api/auth/mfa",
        json!({"code": codes[3].to_uppercase()}),
    );
    assert_eq!(rec.status, 200, "{}", rec.raw);
    let again = s.post(
        &anon,
        "/api/auth/login",
        json!({"username": "amina", "password": ADMIN_PASSWORD}),
    );
    let pending = Client {
        cookie: Some(again.session_cookie()),
        csrf: None,
    };
    assert_eq!(
        s.post(&pending, "/api/auth/mfa", json!({"code": codes[3]}))
            .status,
        401,
        "a recovery code works once"
    );
    // The host command recovers a lost device.
    assert!(
        s.admin(&["reset-mfa", "--username", "amina"], "")
            .status
            .success()
    );
    assert!(
        s.post(
            &anon,
            "/api/auth/login",
            json!({"username": "amina", "password": ADMIN_PASSWORD})
        )
        .body
        .get("session")
        .is_some()
    );
    // With MFA required for administrators, one without it can only enroll.
    let c = s.login("amina", ADMIN_PASSWORD);
    let settings = json!({"session_idle_minutes": 30, "session_max_hours": 12, "operator_can_restore": true, "admin_can_overwrite": false, "require_mfa_for_admins": true});
    assert_eq!(
        s.send(&c, "PUT", "/api/settings", Some(settings), &[])
            .status,
        200
    );
    assert_eq!(
        s.get(&c, "/api/session").body["mfa_enrollment_required"],
        true
    );
    let r = s.get(&c, "/api/apps");
    assert_eq!(r.status, 403, "{}", r.raw);
    assert_eq!(r.body["error"]["code"], "mfa-enrollment-required");
    let r = s.post(&c, "/api/account/mfa/setup", json!({}));
    assert_eq!(r.status, 200, "enrollment stays open: {}", r.raw);
}

#[test]
fn backups_verifications_and_restores_run_through_the_dashboard_with_the_restore_gates() {
    if !restic_installed() {
        skip("restic is not installed");
        return;
    }
    let Some(mut s) = Stack::new(&[]) else { return };
    s.create("amina", "admin", ADMIN_PASSWORD);
    s.create("omar", "operator", "operator-password-9x");
    s.create("vera", "viewer", "viewer-password-9x");
    let admin = s.login("amina", ADMIN_PASSWORD);
    let operator = s.login("omar", "operator-password-9x");
    let viewer = s.login("vera", "viewer-password-9x");

    let system = s.get(&viewer, "/api/system");
    assert_eq!(system.body["backend"]["compatible"], true, "{}", system.raw);
    assert_eq!(s.get(&viewer, "/api/apps").body["apps"][0]["name"], "shop");

    let op = s.post(
        &operator,
        "/api/apps/shop/operations",
        json!({"kind": "backup"}),
    );
    assert_eq!(op.status, 202, "{}", op.raw);
    assert!(
        op.body.get("args").is_none(),
        "non-admins do not see the child's argv"
    );
    assert_eq!(op.body["started_by"], "omar");
    let done = s.wait_op(&operator, op.body["id"].as_str().expect("id"));
    assert_eq!(done["outcome"], "success", "{done}");
    assert_eq!(done["started_by"], "omar");
    let v = s.post(
        &operator,
        "/api/apps/shop/operations",
        json!({"kind": "verify", "snapshot": "latest"}),
    );
    assert_eq!(
        s.wait_op(&operator, v.body["id"].as_str().expect("id"))["outcome"],
        "success"
    );

    let history = s.get(&viewer, "/api/apps/shop/history?limit=10");
    assert!(
        history.body["operations"]
            .as_array()
            .expect("ops")
            .iter()
            .any(|o| o["kind"] == "backup" && o["status"] == "success")
    );
    assert_eq!(
        s.get(&viewer, "/api/apps/shop/snapshots").body["snapshots"]
            .as_array()
            .expect("snaps")
            .len(),
        1
    );
    assert_eq!(s.get(&viewer, "/api/apps/shop/status").status, 200);
    assert_eq!(s.get(&viewer, "/api/apps/shop/retention").status, 200);
    let doctor = s.get(&viewer, "/api/apps/shop/doctor");
    assert_eq!(
        doctor.body["schema"], "vaultline.doctor/1",
        "{}",
        doctor.raw
    );

    // Viewers may preview; the preview writes nothing.
    let p = s.post(
        &viewer,
        "/api/apps/shop/operations",
        json!({"kind": "restore-preview", "snapshot": "latest"}),
    );
    assert_eq!(p.status, 202, "{}", p.raw);
    let p = s.wait_op(&viewer, p.body["id"].as_str().expect("id"));
    assert_eq!(p["result"]["files"]["create"], 1, "{p}");
    assert!(
        !s.path("restored")
            .join("uploads")
            .join("photo.txt")
            .exists()
    );

    // A real restore: confirmation, then fresh re-authentication.
    let req = json!({"kind": "restore", "snapshot": "latest"});
    assert_eq!(
        s.post(&operator, "/api/apps/shop/operations", req.clone())
            .status,
        400,
        "no confirmation"
    );
    let mut confirmed = req.clone();
    confirmed["confirm"] = json!("shop");
    let r = s.post(&operator, "/api/apps/shop/operations", confirmed.clone());
    assert_eq!(r.body["error"]["code"], "reauth-required");
    assert_eq!(
        s.post(
            &operator,
            "/api/auth/reauth",
            json!({"password": "wrong-password-x"})
        )
        .status,
        401
    );
    assert_eq!(
        s.post(
            &operator,
            "/api/auth/reauth",
            json!({"password": "operator-password-9x"})
        )
        .status,
        200
    );
    // Overwriting needs an administrator and the setting.
    let mut overwrite = confirmed.clone();
    overwrite["overwrite"] = json!("always");
    assert_eq!(
        s.post(&operator, "/api/apps/shop/operations", overwrite.clone())
            .status,
        403
    );
    let r = s.post(&operator, "/api/apps/shop/operations", confirmed.clone());
    assert_eq!(r.status, 202, "{}", r.raw);
    let r = s.wait_op(&operator, r.body["id"].as_str().expect("id"));
    assert_eq!(r["outcome"], "success", "{r}");
    assert_eq!(
        std::fs::read_to_string(s.path("restored").join("uploads").join("photo.txt"))
            .expect("restored"),
        "photo"
    );
    // A second restore conflicts: nothing is overwritten silently.
    let again = s.post(&operator, "/api/apps/shop/operations", confirmed.clone());
    let again = s.wait_op(&operator, again.body["id"].as_str().expect("id"));
    assert_ne!(again["outcome"], "success", "{again}");
    // The admin, after enabling overwrites, may replace it.
    std::fs::write(
        s.path("restored").join("uploads").join("photo.txt"),
        "changed",
    )
    .expect("change");
    assert_eq!(
        s.post(&admin, "/api/apps/shop/operations", overwrite.clone())
            .status,
        403,
        "the setting is off by default"
    );
    let settings = json!({"session_idle_minutes": 30, "session_max_hours": 12, "operator_can_restore": true, "admin_can_overwrite": true, "require_mfa_for_admins": false});
    assert_eq!(
        s.send(&admin, "PUT", "/api/settings", Some(settings), &[])
            .status,
        200
    );
    assert_eq!(
        s.post(
            &admin,
            "/api/auth/reauth",
            json!({"password": ADMIN_PASSWORD})
        )
        .status,
        200
    );
    let r = s.post(&admin, "/api/apps/shop/operations", overwrite);
    assert_eq!(r.status, 202, "{}", r.raw);
    assert!(r.body.get("args").is_some(), "admins see the argv");
    assert_eq!(
        s.wait_op(&admin, r.body["id"].as_str().expect("id"))["outcome"],
        "success"
    );
    assert_eq!(
        std::fs::read_to_string(s.path("restored").join("uploads").join("photo.txt"))
            .expect("restored"),
        "photo"
    );

    // Every start is in the audit log with its user.
    let audit = s.get(&admin, "/api/audit?event=operation");
    let starts: Vec<&Value> = audit.body["events"]
        .as_array()
        .expect("events")
        .iter()
        .filter(|e| e["event"] == "operation.start")
        .collect();
    assert!(
        starts
            .iter()
            .any(|e| e["username"] == "omar" && e["detail"]["kind"] == "restore")
    );

    // Notifications are derived from health and failed runs.
    assert_eq!(s.get(&viewer, "/api/notifications").status, 200);

    // The backend goes away and comes back.
    s.stop_serve();
    let r = s.get(&viewer, "/api/apps/shop/status");
    assert_eq!(r.status, 502);
    assert_eq!(r.body["error"]["code"], "backend-unavailable");
    std::thread::sleep(Duration::from_secs(1));
    s.start_serve();
    let deadline = Instant::now() + Duration::from_secs(40);
    while s.get(&viewer, "/api/apps/shop/status").status != 200 {
        assert!(Instant::now() < deadline, "the dashboard did not reconnect");
        std::thread::sleep(Duration::from_millis(500));
    }
}

#[test]
fn no_secret_reaches_responses_logs_or_the_audit_trail() {
    let Some(s) = Stack::new(&[]) else { return };
    s.create("amina", "admin", ADMIN_PASSWORD);
    let c = s.login("amina", ADMIN_PASSWORD);
    let cookie_value = c
        .cookie
        .clone()
        .expect("cookie")
        .split_once('=')
        .expect("pair")
        .1
        .to_string();
    let mut seen = String::new();
    for path in [
        "/api/session",
        "/api/system",
        "/api/users",
        "/api/audit",
        "/api/settings",
        "/api/account/sessions",
        "/api/sessions",
        "/api/apps/shop/config",
    ] {
        seen.push_str(&s.get(&c, path).raw);
    }
    s.post(
        &Client::default(),
        "/api/auth/login",
        json!({"username": "amina", "password": "a-wrong-password-attempt"}),
    );
    s.post(
        &c,
        "/api/account/password",
        json!({"current_password": ADMIN_PASSWORD, "new_password": "second-strong-pass-77"}),
    );
    std::thread::sleep(Duration::from_millis(300));
    let log = std::fs::read_to_string(s.path("dash.log")).expect("log");
    let db = std::fs::read(s.path("dash").join("dashboard.db")).expect("db");
    let wal = std::fs::read(s.path("dash").join("dashboard.db-wal")).unwrap_or_default();
    let stored = format!(
        "{}{}",
        String::from_utf8_lossy(&db),
        String::from_utf8_lossy(&wal)
    );
    for secret in [
        ADMIN_PASSWORD,
        "a-wrong-password-attempt",
        "second-strong-pass-77",
        &s.token,
        &cookie_value,
        RESTIC_PASSWORD,
    ] {
        assert!(!seen.contains(secret), "a response holds a secret");
        assert!(!log.contains(secret), "the log holds a secret");
        assert!(
            !stored.contains(secret),
            "the database holds a secret in clear"
        );
    }
    assert!(
        stored.contains("$argon2id$v=19$m=19456,t=2,p=1$"),
        "passwords are Argon2id hashes"
    );
}

#[test]
fn the_web_app_is_served_with_its_routes_and_nothing_else() {
    let Some(s) = Stack::new(&[]) else { return };
    let anon = Client::default();
    let index = s.get(&anon, "/");
    assert_eq!(index.status, 200);
    assert!(index.raw.contains("<title>Vaultline</title>"));
    assert!(index.head.contains("Cache-Control: no-cache"));
    assert!(
        s.get(&anon, "/restore/shop")
            .raw
            .contains("<title>Vaultline</title>"),
        "app routes get the page"
    );
    let asset = s.get(&anon, "/assets/app-1.js");
    assert!(asset.head.contains("text/javascript") && asset.head.contains("immutable"));
    assert_eq!(s.get(&anon, "/assets/missing.js").status, 404);
    assert_eq!(s.get(&anon, "/../vaultline.yml").status, 404);
    assert_eq!(s.send(&anon, "POST", "/", Some(json!({})), &[]).status, 405);
}

#[test]
fn the_database_checks_backs_up_and_lists_from_the_host() {
    let Some(s) = Stack::new(&[]) else { return };
    s.create("amina", "admin", ADMIN_PASSWORD);
    let check = s.admin(&["check"], "");
    assert!(check.status.success());
    assert!(String::from_utf8_lossy(&check.stdout).contains("integrity ok"));
    let copy = s.path("dash-backup.db");
    assert!(
        s.admin(&["backup", copy.to_str().expect("utf8")], "")
            .status
            .success()
    );
    assert!(
        !s.admin(&["backup", copy.to_str().expect("utf8")], "")
            .status
            .success(),
        "never overwrites"
    );
    let list = s.admin(&["list"], "");
    assert!(String::from_utf8_lossy(&list.stdout).contains("amina"));
    let restored = rusqlite::Connection::open(&copy).expect("copy");
    let n: i64 = restored
        .query_row("SELECT COUNT(*) FROM users", [], |r| r.get(0))
        .expect("users");
    assert_eq!(n, 1);
    // Disabling the last administrator is refused.
    assert!(
        !s.admin(&["disable", "--username", "amina"], "")
            .status
            .success()
    );
}
