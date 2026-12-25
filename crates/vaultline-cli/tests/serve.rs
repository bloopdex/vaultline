//! `vaultline serve` (ADR-014, DECISIONS §7 and §12): the real binary on
//! a loopback port, driven over raw HTTP. Operations run real restic; a
//! fake restic hangs once on cue for the busy and cancel cases.

mod support;
use support::skip;

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

const PASSWORD: &str = "p\"a\\ss@w%rd: x";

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
    - name: nightly
      schedule: "0 3 * * *"
      retention: { keep_last: 3 }
      verification: { level: 1 }
  restore:
    steps:
      - restore_files: { source: uploads, target: "{restore}/uploads" }
"#;

fn restic_installed() -> bool {
    if let Some(bin) = std::env::var_os("VAULTLINE_RESTIC_BIN") {
        return PathBuf::from(bin).is_file();
    }
    Command::new("restic")
        .arg("version")
        .output()
        .is_ok_and(|o| o.status.success())
}

fn real_restic() -> PathBuf {
    if let Some(bin) = std::env::var_os("VAULTLINE_RESTIC_BIN") {
        return PathBuf::from(bin);
    }
    let name = if cfg!(windows) {
        "restic.exe"
    } else {
        "restic"
    };
    std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .map(|dir| dir.join(name))
        .find(|p| p.is_file())
        .expect("restic on PATH")
}

fn yaml_path(p: &Path) -> String {
    p.display().to_string().replace('\\', "/")
}

struct Fixture {
    dir: tempfile::TempDir,
    config: PathBuf,
}

struct Serving {
    child: Child,
    addr: String,
    token: String,
}

impl Drop for Serving {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Reply {
    status: u16,
    head: String,
    body: Value,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir_all(dir.path().join("uploads")).expect("dir");
        std::fs::write(dir.path().join("uploads").join("photo.txt"), "photo").expect("file");
        let config = dir.path().join("vaultline.yml");
        let contents = CONFIG
            .replace("{uploads}", &yaml_path(&dir.path().join("uploads")))
            .replace("{repos}", &yaml_path(&dir.path().join("repos")))
            .replace("{restore}", &yaml_path(&dir.path().join("restored")));
        std::fs::write(&config, contents).expect("config");
        Self { dir, config }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn command(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_vaultline"));
        cmd.env("VAULTLINE_TEST_PASSWORD", PASSWORD)
            .env("VAULTLINE_STATE_DIR", self.path("state"))
            .env("VAULTLINE_STOP_GRACE_SECONDS", "5");
        cmd
    }

    /// Start `serve` on a free loopback port and wait for its address.
    fn serve(&self, extra: &[&str], restic: Option<&Path>) -> Serving {
        let mut cmd = self.command();
        cmd.args(["serve", "--listen", "127.0.0.1:0", "--config"])
            .arg(&self.config)
            .args(extra)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(std::fs::File::create(self.path("serve.err")).expect("stderr"));
        if let Some(restic) = restic {
            cmd.env("VAULTLINE_RESTIC_BIN", restic);
        }
        let mut child = cmd.spawn().expect("serve starts");
        let mut lines = BufReader::new(child.stdout.take().expect("stdout")).lines();
        let addr = loop {
            let line = lines
                .next()
                .unwrap_or_else(|| {
                    panic!(
                        "serve ended early: {}",
                        std::fs::read_to_string(self.path("serve.err")).unwrap_or_default()
                    )
                })
                .expect("line");
            if let Some(rest) = line.split("listening on http://").nth(1) {
                break rest.split(' ').next().expect("addr").to_string();
            }
        };
        std::thread::spawn(move || lines.for_each(drop));
        let token = std::fs::read_to_string(self.path("state").join("api-token"))
            .expect("token file")
            .trim()
            .to_string();
        Serving { child, addr, token }
    }

    /// A fake restic that hangs on `backup` once (while `<dir>/hang`
    /// exists) and runs the real one otherwise. It writes `fake-hung`.
    fn hanging_restic(&self) -> PathBuf {
        let (hang, marker, real) = (self.path("hang"), self.path("fake-hung"), real_restic());
        std::fs::write(&hang, "").expect("hang flag");
        let (name, script) = if cfg!(windows) {
            (
                "restic.cmd",
                format!(
                    "@echo off\r\n\
                     for %%a in (%*) do (\r\n\
                     if \"%%~a\"==\"backup\" if exist \"{hang}\" goto hang\r\n\
                     )\r\n\
                     \"{real}\" %*\r\n\
                     exit /b %errorlevel%\r\n\
                     :hang\r\n\
                     del \"{hang}\"\r\n\
                     echo hung> \"{marker}\"\r\n\
                     ping -n 60 127.0.0.1 >nul\r\n\
                     exit /b 0\r\n",
                    hang = hang.display(),
                    marker = marker.display(),
                    real = real.display(),
                ),
            )
        } else {
            (
                "restic",
                format!(
                    "#!/bin/sh\n\
                     for a in \"$@\"; do\n\
                     if [ \"$a\" = backup ] && [ -f '{hang}' ]; then\n\
                     rm -f '{hang}'; echo hung > '{marker}'; exec sleep 600\n\
                     fi\n\
                     done\n\
                     exec '{real}' \"$@\"\n",
                    hang = hang.display(),
                    marker = marker.display(),
                    real = real.display(),
                ),
            )
        };
        let path = self.path(name);
        std::fs::write(&path, script).expect("fake restic");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        }
        path
    }
}

/// Send raw bytes; read the whole answer (the server closes).
fn raw(addr: &str, request: &[u8]) -> Reply {
    let mut stream = TcpStream::connect(addr).expect("connect");
    stream
        .set_read_timeout(Some(Duration::from_secs(120)))
        .expect("timeout");
    stream.write_all(request).expect("send");
    let mut bytes = Vec::new();
    let _ = stream.read_to_end(&mut bytes);
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").expect("a response head");
    let status = head
        .split(' ')
        .nth(1)
        .and_then(|s| s.parse().ok())
        .expect("status");
    Reply {
        status,
        head: head.to_string(),
        body: serde_json::from_str(body).unwrap_or(Value::Null),
    }
}

impl Serving {
    fn call(&self, method: &str, path: &str, body: Option<&Value>) -> Reply {
        let body = body.map(Value::to_string).unwrap_or_default();
        raw(
            &self.addr,
            format!(
                "{method} {path} HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {}\r\nContent-Length: {}\r\n\r\n{body}",
                self.addr,
                self.token,
                body.len()
            )
            .as_bytes(),
        )
    }

    fn get(&self, path: &str) -> Reply {
        self.call("GET", path, None)
    }

    fn start(&self, body: Value) -> String {
        let reply = self.call("POST", "/api/v1/apps/shop/operations", Some(&body));
        assert_eq!(reply.status, 202, "{}", reply.body);
        reply.body["id"].as_str().expect("id").to_string()
    }

    fn finished(&self, id: &str) -> Value {
        let deadline = Instant::now() + Duration::from_secs(180);
        loop {
            let reply = self.get(&format!("/api/v1/operations/{id}"));
            assert_eq!(reply.status, 200, "{}", reply.body);
            if reply.body["state"] == "finished" {
                return reply.body;
            }
            assert!(Instant::now() < deadline, "never finished: {}", reply.body);
            std::thread::sleep(Duration::from_millis(200));
        }
    }
}

fn no_password(replies: &[&Value]) {
    let escaped = serde_json::to_string(PASSWORD).expect("json");
    let escaped = escaped.trim_matches('"');
    for reply in replies {
        let text = reply.to_string();
        assert!(!text.contains(PASSWORD), "{text}");
        assert!(!text.contains(escaped), "{text}");
    }
}

#[test]
fn version_is_open_and_everything_else_needs_the_token() {
    let f = Fixture::new();
    let s = f.serve(&[], None);
    let version = raw(
        &s.addr,
        format!("GET /api/v1/version HTTP/1.1\r\nHost: {}\r\n\r\n", s.addr).as_bytes(),
    );
    assert_eq!(version.status, 200);
    assert_eq!(version.body["api"], 1);
    assert!(version.head.contains("Cache-Control: no-store"));
    assert!(!version.head.to_ascii_lowercase().contains("access-control"));

    let anonymous = raw(
        &s.addr,
        format!("GET /api/v1/apps HTTP/1.1\r\nHost: {}\r\n\r\n", s.addr).as_bytes(),
    );
    assert_eq!(anonymous.status, 401);
    assert!(anonymous.head.contains("WWW-Authenticate: Bearer"));
    let wrong = raw(
        &s.addr,
        format!(
            "GET /api/v1/apps HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {}\r\n\r\n",
            s.addr,
            "0".repeat(64)
        )
        .as_bytes(),
    );
    assert_eq!(wrong.status, 401);
    let apps = s.get("/api/v1/apps");
    assert_eq!(apps.status, 200, "{}", apps.body);
    assert_eq!(apps.body["apps"][0]["name"], "shop");
    assert_eq!(apps.body["config_writes"], false);

    // DNS rebinding: a page on evil.example resolving to 127.0.0.1.
    let rebound = raw(
        &s.addr,
        format!(
            "GET /api/v1/apps HTTP/1.1\r\nHost: evil.example\r\nAuthorization: Bearer {}\r\n\r\n",
            s.token
        )
        .as_bytes(),
    );
    assert_eq!(rebound.status, 421);
    let port = s.addr.rsplit(':').next().expect("port");
    let localhost = raw(
        &s.addr,
        format!(
            "GET /api/v1/apps HTTP/1.1\r\nHost: localhost:{port}\r\nAuthorization: Bearer {}\r\n\r\n",
            s.token
        )
        .as_bytes(),
    );
    assert_eq!(localhost.status, 200);

    let host = format!("Host: {}\r\n", s.addr);
    for (request, status) in [
        (
            format!(
                "POST /api/v1/apps/shop/operations HTTP/1.1\r\n{host}Transfer-Encoding: chunked\r\n\r\n0\r\n\r\n"
            ),
            501,
        ),
        (
            format!(
                "POST /api/v1/apps/shop/operations HTTP/1.1\r\n{host}Content-Length: 2000000\r\n\r\n"
            ),
            413,
        ),
        (
            format!(
                "GET /api/v1/apps HTTP/1.1\r\n{host}X-Big: {}\r\n\r\n",
                "a".repeat(20_000)
            ),
            431,
        ),
        (format!("GET /api/v1/%61pps HTTP/1.1\r\n{host}\r\n"), 400),
        ("NOT HTTP\r\n\r\n".to_string(), 400),
        (format!("GET /api/v2/version HTTP/1.1\r\n{host}\r\n"), 404),
    ] {
        let reply = raw(&s.addr, request.as_bytes());
        assert_eq!(
            reply.status,
            status,
            "{}: {}",
            request.lines().next().unwrap_or(""),
            reply.body
        );
    }
    assert_eq!(s.get("/api/v1/nothing").status, 404);
    assert_eq!(s.get("/api/v1/apps/other/status").status, 404);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(f.path("state").join("api-token"))
            .expect("token")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}

/// Security review (Phase 8): a client that trickles a request in, one
/// byte at a time inside the per-read timeout, still loses its slot when
/// the whole-request deadline passes.
#[test]
fn a_trickled_request_times_out_as_a_whole() {
    let f = Fixture::new();
    let s = f.serve(&[], None);
    let mut stream = TcpStream::connect(&s.addr).expect("connect");
    stream
        .set_read_timeout(Some(Duration::from_secs(60)))
        .expect("timeout");
    let started = Instant::now();
    let request = format!(
        "GET /api/v1/version HTTP/1.1\r\nHost: {}\r\nX-Slow: ",
        s.addr
    );
    stream.write_all(request.as_bytes()).expect("send");
    let mut answer = Vec::new();
    while started.elapsed() < Duration::from_secs(40) {
        if stream.write_all(b"a").is_err() {
            break;
        }
        std::thread::sleep(Duration::from_secs(2));
        stream.set_nonblocking(true).expect("nonblocking");
        let mut chunk = [0u8; 512];
        if let Ok(n) = stream.read(&mut chunk) {
            answer.extend_from_slice(&chunk[..n]);
            if n == 0 || !answer.is_empty() {
                break;
            }
        }
        stream.set_nonblocking(false).expect("blocking");
    }
    let answer = String::from_utf8_lossy(&answer);
    assert!(
        answer.starts_with("HTTP/1.1 408"),
        "{answer:?} after {:?}",
        started.elapsed()
    );
    assert!(
        started.elapsed() < Duration::from_secs(30),
        "{:?}",
        started.elapsed()
    );
}

/// Security review (Phase 8): credentials written inline in a git remote
/// are not returned by `GET config`, and such a file is not writable
/// through the API (its text cannot be shown exactly).
#[test]
fn inline_url_credentials_never_leave_through_the_api() {
    let f = Fixture::new();
    let original = std::fs::read_to_string(&f.config).expect("config");
    let with_remote = original.replace(
        "    files:\n",
        "    git:\n      - name: code\n        remote: \"https://deploy:ghp_SECRETTOKEN@example.com/shop.git\"\n        reference: main\n        capture: mirror\n    files:\n",
    );
    std::fs::write(&f.config, &with_remote).expect("config");
    let s = f.serve(&["--allow-config-write"], None);
    let reply = s.get("/api/v1/apps/shop/config");
    assert_eq!(reply.status, 200, "{}", reply.body);
    let body = reply.body.to_string();
    assert!(!body.contains("ghp_SECRETTOKEN"), "{body}");
    assert_eq!(reply.body["writable"], false, "{body}");
}

#[test]
fn operation_requests_are_checked_before_anything_runs() {
    let f = Fixture::new();
    let s = f.serve(&[], None);
    let target = yaml_path(&f.path("staging"));
    for body in [
        json!({ "kind": "sh", "args": ["-c", "id"] }),
        json!({ "kind": "backup", "command": "id" }),
        json!({ "kind": "verify", "snapshot": "--help" }),
        json!({ "kind": "restore", "snapshot": "latest", "target": "relative/dir" }),
        json!({ "kind": "restore", "snapshot": "latest", "target": target, "source": "a b" }),
    ] {
        let reply = s.call("POST", "/api/v1/apps/shop/operations", Some(&body));
        assert_eq!(reply.status, 400, "{body}: {}", reply.body);
    }
    let unknown = s.call(
        "POST",
        "/api/v1/apps/other/operations",
        Some(&json!({ "kind": "backup" })),
    );
    assert_eq!(unknown.status, 404);
    let list = s.get("/api/v1/operations");
    assert_eq!(list.body["operations"], json!([]), "nothing started");
}

#[test]
fn a_non_loopback_address_needs_allow_remote() {
    let f = Fixture::new();
    let out = f
        .command()
        .args(["serve", "--listen", "0.0.0.0:0", "--config"])
        .arg(&f.config)
        .output()
        .expect("runs");
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stderr).contains("--allow-remote"));
}

#[test]
fn a_backup_through_the_api_is_a_cli_backup() {
    if !restic_installed() {
        skip("restic is not installed");
        return;
    }
    let f = Fixture::new();
    let s = f.serve(&[], None);
    let id = s.start(json!({ "kind": "backup" }));
    let done = s.finished(&id);
    assert_eq!(done["outcome"], "success", "{done}");
    assert_eq!(done["exit_code"], 0);
    assert_eq!(done["result"]["schema"], "vaultline.backup-run/1");

    let history = s.get("/api/v1/apps/shop/history?limit=5");
    assert_eq!(history.status, 200, "{}", history.body);
    let ops = history.body["operations"].as_array().expect("operations");
    assert!(
        ops.iter()
            .any(|o| o["kind"] == "backup" && o["status"] == "success"),
        "{}",
        history.body
    );
    let snapshots = s.get("/api/v1/apps/shop/snapshots");
    assert_eq!(snapshots.status, 200);
    assert_eq!(snapshots.body["outcome"], "success", "{}", snapshots.body);
    let status = s.get("/api/v1/apps/shop/status?offline=1");
    assert_eq!(status.status, 200);
    assert!(
        status.body.to_string().contains("health"),
        "{}",
        status.body
    );
    let retention = s.get("/api/v1/apps/shop/retention");
    assert_eq!(retention.status, 200);
    let doctor = s.get("/api/v1/apps/shop/doctor");
    assert_eq!(doctor.status, 200, "{}", doctor.body);
    assert_eq!(
        doctor.body["schema"], "vaultline.doctor/1",
        "{}",
        doctor.body
    );
    assert!(doctor.body["checks"].is_array(), "{}", doctor.body);
    let config = s.get("/api/v1/apps/shop/config");
    assert_eq!(config.body["validation"]["valid"], true);

    let target = yaml_path(&f.path("staging"));
    let preview =
        s.start(json!({ "kind": "restore-preview", "snapshot": "latest", "target": target }));
    let preview = s.finished(&preview);
    assert_eq!(preview["outcome"], "success", "{preview}");
    assert!(
        !f.path("restored")
            .join("uploads")
            .join("photo.txt")
            .exists(),
        "a preview writes nothing"
    );
    let restore = s.start(json!({ "kind": "restore", "snapshot": "latest", "target": target }));
    let restore = s.finished(&restore);
    assert_eq!(restore["outcome"], "success", "{restore}");
    assert_eq!(
        std::fs::read_to_string(f.path("restored").join("uploads").join("photo.txt"))
            .expect("restored"),
        "photo"
    );

    // The CLI sees the same history.
    let out = f
        .command()
        .args(["history", "--json", "--config"])
        .arg(&f.config)
        .output()
        .expect("runs");
    let doc: Value = serde_json::from_slice(&out.stdout).expect("json");
    let kinds: Vec<&str> = doc["operations"]
        .as_array()
        .expect("operations")
        .iter()
        .filter_map(|o| o["kind"].as_str())
        .collect();
    assert!(
        kinds.contains(&"backup") && kinds.contains(&"restore"),
        "{kinds:?}"
    );
    let list = s.get("/api/v1/operations");
    no_password(&[
        &done,
        &history.body,
        &snapshots.body,
        &status.body,
        &retention.body,
        &config.body,
        &restore,
        &list.body,
    ]);
}

#[test]
fn a_busy_application_is_409_and_a_cancel_interrupts() {
    if !restic_installed() {
        skip("restic is not installed");
        return;
    }
    let f = Fixture::new();
    let fake = f.hanging_restic();
    let s = f.serve(&[], Some(&fake));
    let id = s.start(json!({ "kind": "backup" }));
    let deadline = Instant::now() + Duration::from_secs(60);
    while !f.path("fake-hung").exists() {
        assert!(
            Instant::now() < deadline,
            "the fake never hung: {}",
            s.get(&format!("/api/v1/operations/{id}")).body
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    let busy = s.call(
        "POST",
        "/api/v1/apps/shop/operations",
        Some(&json!({ "kind": "verify", "snapshot": "latest" })),
    );
    assert_eq!(busy.status, 409, "{}", busy.body);
    let cancel = s.call("POST", &format!("/api/v1/operations/{id}/cancel"), None);
    assert_eq!(cancel.status, 202, "{}", cancel.body);
    let done = s.finished(&id);
    assert_eq!(done["outcome"], "interrupted", "{done}");
    assert_eq!(done["cancel_requested"], true);
    if cfg!(unix) {
        // The child got SIGTERM and recorded the interruption itself.
        assert_eq!(done["exit_code"], 130, "{done}");
    }
    let again = s.call("POST", &format!("/api/v1/operations/{id}/cancel"), None);
    assert_eq!(again.status, 409);

    // The state lock is free again (released, or reclaimed from the
    // killed holder on Windows): the next backup runs.
    let next = s.start(json!({ "kind": "backup" }));
    let next = s.finished(&next);
    assert_eq!(next["outcome"], "success", "{next}");
}

#[test]
fn config_writes_are_off_by_default_then_limited() {
    let f = Fixture::new();
    let original = std::fs::read_to_string(&f.config).expect("config");
    let edited = original.replace("keep_last: 3", "keep_last: 5");
    {
        let s = f.serve(&[], None);
        let reply = s.call(
            "PUT",
            "/api/v1/apps/shop/config",
            Some(&json!({ "base": original, "text": edited })),
        );
        assert_eq!(reply.status, 403, "{}", reply.body);
        assert_eq!(
            std::fs::read_to_string(&f.config).expect("config"),
            original
        );
    }
    let s = f.serve(&["--allow-config-write"], None);
    let current = s.get("/api/v1/apps/shop/config");
    assert_eq!(current.body["writable"], true);
    let base = current.body["text"].as_str().expect("text").to_string();
    assert_eq!(base, original);

    let storage = original.replace("path: \"", "path: \"/elsewhere");
    let reply = s.call(
        "PUT",
        "/api/v1/apps/shop/config",
        Some(&json!({ "base": base, "text": storage })),
    );
    assert_eq!(reply.status, 403, "{}", reply.body);
    assert!(
        reply.body.to_string().contains("application.storage.path"),
        "{}",
        reply.body
    );

    let invalid = original.replace("keep_last: 3", "keep_last: many");
    let reply = s.call(
        "PUT",
        "/api/v1/apps/shop/config",
        Some(&json!({ "base": base, "text": invalid })),
    );
    assert_eq!(reply.status, 422, "{}", reply.body);
    let check = s.call(
        "POST",
        "/api/v1/apps/shop/config/validate",
        Some(&json!({ "text": invalid })),
    );
    assert_eq!(check.body["valid"], false, "{}", check.body);
    assert_eq!(
        std::fs::read_to_string(&f.config).expect("config"),
        original
    );

    let reply = s.call(
        "PUT",
        "/api/v1/apps/shop/config",
        Some(&json!({ "base": base, "text": edited })),
    );
    assert_eq!(reply.status, 200, "{}", reply.body);
    assert_eq!(std::fs::read_to_string(&f.config).expect("config"), edited);
    let mut backup = f.config.as_os_str().to_owned();
    backup.push(".bak");
    assert_eq!(
        std::fs::read_to_string(PathBuf::from(backup)).expect("bak"),
        original
    );

    // The base is now stale: a second edit of the old text is refused.
    let reply = s.call(
        "PUT",
        "/api/v1/apps/shop/config",
        Some(&json!({ "base": base, "text": original })),
    );
    assert_eq!(reply.status, 409, "{}", reply.body);
    assert_eq!(std::fs::read_to_string(&f.config).expect("config"), edited);
}
