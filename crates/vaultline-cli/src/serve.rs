//! `vaultline serve`: the local JSON API behind the dashboard (ADR-014,
//! DECISIONS §7 and §12).
//!
//! - It listens on loopback by default; any other address needs
//!   `--allow-remote`. TLS is a reverse proxy's job.
//! - Every request but `GET /api/v1/version` needs the bearer token from
//!   `<state_dir>/api-token`. The `Host` header must be one this server
//!   answers for (DNS rebinding). No cookies, no CORS headers.
//! - Every read and every operation runs this same binary as a child with
//!   a fixed argv and `--json`, so the CLI's validation, locks, history,
//!   redaction and exit codes apply unchanged. No endpoint takes a command
//!   or a shell string. The server itself never writes history.
//! - Config writes are off unless `--allow-config-write`, and then only
//!   retention, schedule and verification may change ([`edit`]).

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{Value, json};
use vaultline_core::config::{self, parse_str, read_config_file, validate};
use vaultline_core::edit;
use vaultline_core::error::{Category, ErrorKind, Result, VaultlineError};
use vaultline_core::http::{self, Head, Refusal};

use crate::process::{self, Cmd};

/// The API's major version, in every path (`/api/v1/…`).
pub const API_MAJOR: u32 = 1;
const MAX_CONNECTIONS: usize = 16;
const IO_TIMEOUT: Duration = Duration::from_secs(10);
/// The whole request (head and body) must arrive within this.
const REQUEST_DEADLINE: Duration = Duration::from_secs(15);
/// A read (status, history, snapshots, retention) that takes longer fails.
const READ_LIMIT: Duration = Duration::from_secs(300);
/// Finished operations kept in memory; history keeps them all.
const KEPT_OPERATIONS: usize = 100;

#[derive(clap::Args)]
pub struct ServeArgs {
    /// A configuration to serve; repeat it for several applications.
    #[arg(long = "config", default_value = "vaultline.yml")]
    pub configs: Vec<PathBuf>,

    /// The address to listen on.
    #[arg(long, default_value = "127.0.0.1:8737")]
    pub listen: SocketAddr,

    /// Allow an address that is not loopback. The API is plain HTTP:
    /// put a TLS reverse proxy in front of it.
    #[arg(long)]
    pub allow_remote: bool,

    /// Another Host header value to answer for (a reverse proxy's or a
    /// container host's name, with its port); repeatable.
    #[arg(long = "public-host")]
    pub public_hosts: Vec<String>,

    /// Print the API token.
    #[arg(long)]
    pub show_token: bool,

    /// Allow `PUT /api/v1/apps/<app>/config`, limited to retention,
    /// schedule and verification changes.
    #[arg(long)]
    pub allow_config_write: bool,
}

struct App {
    name: String,
    config: PathBuf,
}

struct End {
    elapsed: Duration,
    exit_code: Option<i32>,
    result: Option<Value>,
    error: Option<String>,
}

struct Operation {
    id: String,
    app: String,
    kind: &'static str,
    args: Vec<String>,
    started_at: chrono::DateTime<chrono::Utc>,
    started: Instant,
    cancel: Arc<AtomicBool>,
    end: Option<End>,
}

impl Operation {
    fn to_json(&self) -> Value {
        let cancel_requested = self.cancel.load(Ordering::SeqCst);
        let (state, elapsed) = match &self.end {
            None if cancel_requested => ("cancelling", self.started.elapsed()),
            None => ("running", self.started.elapsed()),
            Some(end) => ("finished", end.elapsed),
        };
        let outcome = self.end.as_ref().map(|end| {
            end.result
                .as_ref()
                .and_then(|r| r.get("outcome"))
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| {
                    if cancel_requested {
                        "interrupted".to_string()
                    } else {
                        "failed".to_string()
                    }
                })
        });
        json!({
            "id": self.id,
            "app": self.app,
            "kind": self.kind,
            "args": self.args,
            "started_at": self.started_at.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            "elapsed_seconds": elapsed.as_secs(),
            "state": state,
            "cancel_requested": cancel_requested,
            "outcome": outcome,
            "exit_code": self.end.as_ref().and_then(|e| e.exit_code),
            "error": self.end.as_ref().and_then(|e| e.error.clone()),
            "result": self.end.as_ref().and_then(|e| e.result.clone()),
        })
    }
}

#[derive(Default)]
struct Operations {
    next: u64,
    list: Vec<Operation>,
}

struct Server {
    apps: Vec<App>,
    token: String,
    hosts: Vec<String>,
    allow_config_write: bool,
    exe: PathBuf,
    operations: Mutex<Operations>,
    connections: AtomicUsize,
}

struct Response {
    status: u16,
    body: Value,
    headers: Vec<(&'static str, String)>,
}

impl Response {
    fn ok(body: Value) -> Self {
        Self::with(200, body)
    }

    fn with(status: u16, body: Value) -> Self {
        Self {
            status,
            body,
            headers: Vec::new(),
        }
    }

    fn error(status: u16, message: impl Into<String>) -> Self {
        Self::with(
            status,
            json!({ "error": { "status": status, "message": message.into() } }),
        )
    }

    fn bytes(&self) -> Vec<u8> {
        let body = self.body.to_string();
        let mut head = format!(
            "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n",
            self.status,
            reason(self.status),
            body.len()
        );
        for (name, value) in &self.headers {
            head.push_str(&format!("{name}: {value}\r\n"));
        }
        head.push_str("\r\n");
        let mut bytes = head.into_bytes();
        bytes.extend_from_slice(body.as_bytes());
        bytes
    }
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        202 => "Accepted",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        408 => "Request Timeout",
        409 => "Conflict",
        413 => "Content Too Large",
        421 => "Misdirected Request",
        422 => "Unprocessable Content",
        431 => "Request Header Fields Too Large",
        501 => "Not Implemented",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        505 => "HTTP Version Not Supported",
        _ => "Internal Server Error",
    }
}

fn usage(message: impl Into<String>) -> VaultlineError {
    VaultlineError::new(ErrorKind::Usage, message)
}

/// Equal in time independent of where the bytes differ.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// 32 bytes from the operating system's random source.
fn random_bytes() -> Result<[u8; 32]> {
    let mut bytes = [0u8; 32];
    #[cfg(unix)]
    {
        std::fs::File::open("/dev/urandom")
            .and_then(|mut f| f.read_exact(&mut bytes))
            .map_err(|e| {
                VaultlineError::with_source(ErrorKind::Io, "cannot read /dev/urandom", e)
            })?;
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Security::Cryptography::{
            BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom,
        };
        // SAFETY: the buffer is valid for its length; no algorithm handle
        // is needed with the system-preferred flag.
        let status = unsafe {
            BCryptGenRandom(
                std::ptr::null_mut(),
                bytes.as_mut_ptr(),
                bytes.len() as u32,
                BCRYPT_USE_SYSTEM_PREFERRED_RNG,
            )
        };
        if status != 0 {
            return Err(VaultlineError::new(
                ErrorKind::Io,
                format!("the system random source failed (NTSTATUS {status:#x})"),
            ));
        }
    }
    Ok(bytes)
}

/// Read the token, or create it (owner-only on unix). Returns the token
/// and whether it was created.
fn load_token(path: &Path) -> Result<(String, bool)> {
    let io =
        |what: String| move |e: std::io::Error| VaultlineError::with_source(ErrorKind::Io, what, e);
    match std::fs::read_to_string(path) {
        Ok(text) => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                let meta = std::fs::symlink_metadata(path)
                    .map_err(io(format!("cannot stat {}", path.display())))?;
                // SAFETY: geteuid has no preconditions and cannot fail.
                let me = unsafe { libc::geteuid() };
                if !meta.file_type().is_file() || meta.uid() != me {
                    return Err(VaultlineError::categorized(
                        ErrorKind::Config,
                        Category::Credentials,
                        format!(
                            "{} must be a regular file owned by the user running vaultline (uid {me}); delete it to make a new token",
                            path.display()
                        ),
                    ));
                }
                if meta.mode() & 0o077 != 0 {
                    return Err(VaultlineError::categorized(
                        ErrorKind::Config,
                        Category::Credentials,
                        format!(
                            "{} is open to group or others: run `chmod 600` on it",
                            path.display()
                        ),
                    ));
                }
            }
            let token = text.trim_end_matches(['\n', '\r']);
            if token.len() != 64 || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(VaultlineError::categorized(
                    ErrorKind::Config,
                    Category::Credentials,
                    format!(
                        "{} does not hold a token (64 hex characters); delete it to make a new one",
                        path.display()
                    ),
                ));
            }
            Ok((token.to_ascii_lowercase(), false))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if let Some(dir) = path.parent() {
                vaultline_core::state::create_owner_only_dir(dir)
                    .map_err(io(format!("cannot create {}", dir.display())))?;
            }
            let token: String = random_bytes()?.iter().map(|b| format!("{b:02x}")).collect();
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
            let mut file = options
                .open(path)
                .map_err(io(format!("cannot create {}", path.display())))?;
            file.write_all(format!("{token}\n").as_bytes())
                .and_then(|()| file.sync_all())
                .map_err(io(format!("cannot write {}", path.display())))?;
            Ok((token, true))
        }
        Err(e) => Err(io(format!("cannot read {}", path.display()))(e)),
    }
}

/// The Host header values this server answers for.
fn allowed_hosts(addr: SocketAddr, public: &[String]) -> Vec<String> {
    let port = addr.port();
    let mut hosts = vec![match addr {
        SocketAddr::V4(a) => format!("{}:{port}", a.ip()),
        SocketAddr::V6(a) => format!("[{}]:{port}", a.ip()),
    }];
    if addr.ip().is_loopback() {
        hosts.push(format!("localhost:{port}"));
    }
    hosts.extend(public.iter().map(|h| h.to_ascii_lowercase()));
    hosts
}

pub fn run_serve(args: ServeArgs) -> Result<()> {
    if !args.listen.ip().is_loopback() && !args.allow_remote {
        return Err(usage(format!(
            "{} is not a loopback address: pass --allow-remote to listen on it (and put a TLS reverse proxy in front)",
            args.listen
        )));
    }
    let mut apps: Vec<App> = Vec::new();
    for path in &args.configs {
        let path = std::path::absolute(path).map_err(|e| {
            VaultlineError::with_source(
                ErrorKind::Io,
                format!("cannot resolve {}", path.display()),
                e,
            )
        })?;
        let app = config::load(&path)?;
        if apps.iter().any(|a| a.name == app.name) {
            return Err(usage(format!(
                "two configurations name the application {}",
                app.name
            )));
        }
        apps.push(App {
            name: app.name,
            config: path,
        });
    }
    let token_path = crate::backup::state_dir()?.join("api-token");
    let (token, created) = load_token(&token_path)?;
    let listener = TcpListener::bind(args.listen).map_err(|e| {
        VaultlineError::with_source(
            ErrorKind::Operational,
            format!("cannot listen on {}", args.listen),
            e,
        )
    })?;
    let addr = listener.local_addr().map_err(|e| {
        VaultlineError::with_source(ErrorKind::Operational, "cannot read the listen address", e)
    })?;
    let exe = std::env::current_exe().map_err(|e| {
        VaultlineError::with_source(ErrorKind::Io, "cannot find the vaultline binary", e)
    })?;
    let server = Arc::new(Server {
        hosts: allowed_hosts(addr, &args.public_hosts),
        apps,
        token,
        allow_config_write: args.allow_config_write,
        exe,
        operations: Mutex::new(Operations::default()),
        connections: AtomicUsize::new(0),
    });

    if args.allow_remote && !addr.ip().is_loopback() {
        eprintln!(
            "warning: listening on {addr} without TLS; anyone who can reach it and holds the token can run backups and restores as this user"
        );
    }
    println!("vaultline serve: listening on http://{addr} (API v{API_MAJOR})");
    println!(
        "applications: {}",
        server
            .apps
            .iter()
            .map(|a| a.name.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    );
    if args.show_token {
        println!("token: {}", server.token);
    } else {
        println!(
            "token: in {}{} (--show-token prints it)",
            token_path.display(),
            if created { ", just created" } else { "" }
        );
    }
    println!(
        "config writes: {}",
        if server.allow_config_write {
            "on (retention, schedule and verification only)"
        } else {
            "off"
        }
    );
    tracing::info!(%addr, apps = server.apps.len(), "serving");

    listener.set_nonblocking(true).map_err(|e| {
        VaultlineError::with_source(ErrorKind::Operational, "cannot configure the listener", e)
    })?;
    while !process::interrupted() {
        match listener.accept() {
            Ok((stream, _)) => {
                if server.connections.fetch_add(1, Ordering::SeqCst) >= MAX_CONNECTIONS {
                    server.connections.fetch_sub(1, Ordering::SeqCst);
                    let mut stream = stream;
                    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
                    let _ = stream.write_all(
                        &Response::error(503, "too many connections; try again").bytes(),
                    );
                    continue;
                }
                let server = Arc::clone(&server);
                std::thread::spawn(move || {
                    handle(&server, stream);
                    server.connections.fetch_sub(1, Ordering::SeqCst);
                });
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(e) => {
                tracing::warn!(error = %e, "accept failed");
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }
    // The children were sent SIGTERM by their Cmd: wait for their results.
    while server.running() > 0 {
        std::thread::sleep(Duration::from_millis(100));
    }
    Err(process::interrupted_error("serve"))
}

fn handle(server: &Arc<Server>, mut stream: TcpStream) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
    let (response, line) = match read_request(&mut stream) {
        Ok((head, body)) => {
            let line = format!("{} {}", head.method, head.path);
            (server.respond(&head, &body), line)
        }
        Err(refusal) => (
            Response::error(refusal.status, refusal.message),
            "(unparsed)".to_string(),
        ),
    };
    tracing::info!(request = %line, status = response.status, "api request");
    let _ = stream.write_all(&response.bytes());
    let _ = stream.flush();
}

fn read_request(stream: &mut TcpStream) -> std::result::Result<(Head, Vec<u8>), Refusal> {
    let failed = |e: std::io::Error| match e.kind() {
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut => {
            Refusal::new(408, "the request did not arrive in time")
        }
        _ => Refusal::new(400, "the connection failed while reading"),
    };
    // Each read waits at most what is left of the request's deadline, so
    // a client that trickles bytes cannot hold a connection slot.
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

/// A name the API passes on: a policy, a source or a history kind.
fn plain_name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value.as_bytes()[0].is_ascii_alphanumeric()
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

fn snapshot_id(value: &str) -> bool {
    value == "latest"
        || (value.len() <= 128
            && value
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_alphanumeric)
            && value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)))
}

/// An operation request: `POST /api/v1/apps/<app>/operations`.
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct OperationRequest {
    kind: String,
    snapshot: Option<String>,
    policy: Option<String>,
    target: Option<String>,
    overwrite: Option<String>,
    source: Option<String>,
    #[serde(default)]
    include: Vec<String>,
    #[serde(default)]
    verify: bool,
    #[serde(default)]
    yes: bool,
}

/// The fixed argv for an operation, after the config flag. Every value is
/// checked here and passed as `--flag=value`; the snapshot follows `--`.
fn operation_args(
    request: &OperationRequest,
) -> std::result::Result<(&'static str, Vec<String>), String> {
    let restore_fields = request.target.is_some()
        || request.overwrite.is_some()
        || request.source.is_some()
        || !request.include.is_empty()
        || request.verify
        || request.yes;
    let mut args: Vec<String> = Vec::new();
    let kind: &'static str = match request.kind.as_str() {
        "backup" => {
            if request.snapshot.is_some() || restore_fields {
                return Err("a backup takes only `policy`".into());
            }
            args.extend(["backup".into(), "run".into()]);
            "backup"
        }
        "verify" => {
            if restore_fields {
                return Err("a verify takes only `snapshot` and `policy`".into());
            }
            args.extend(["backup".into(), "verify".into()]);
            "verify"
        }
        "restore-preview" | "restore" => {
            let preview = request.kind == "restore-preview";
            args.push("restore".into());
            let target = request
                .target
                .as_deref()
                .ok_or("a restore needs `target`, an absolute path")?;
            if !Path::new(target).is_absolute() || target.len() > 4096 || target.contains('\0') {
                return Err("`target` must be an absolute path".into());
            }
            args.push(format!("--target={target}"));
            if preview {
                if request.yes {
                    return Err("a preview takes no `yes`".into());
                }
                args.push("--preview".into());
            } else if request.yes {
                args.push("--yes".into());
            }
            if let Some(overwrite) = &request.overwrite {
                if !["never", "if-newer", "always"].contains(&overwrite.as_str()) {
                    return Err("`overwrite` is never, if-newer or always".into());
                }
                args.push(format!("--overwrite={overwrite}"));
            }
            if let Some(source) = &request.source {
                if !plain_name(source) {
                    return Err("`source` is not a source name".into());
                }
                args.push(format!("--source={source}"));
            }
            for include in &request.include {
                if include.is_empty() || include.len() > 4096 || include.contains('\0') {
                    return Err("an `include` entry is empty or too long".into());
                }
                args.push(format!("--include={include}"));
            }
            if request.verify {
                args.push("--verify".into());
            }
            if preview {
                "restore-preview"
            } else {
                "restore"
            }
        }
        other => {
            return Err(format!(
                "unknown operation kind {other:?}: backup, verify, restore-preview or restore"
            ));
        }
    };
    args.push("--json".into());
    if let Some(policy) = &request.policy {
        if !plain_name(policy) {
            return Err("`policy` is not a policy name".into());
        }
        args.push(format!("--policy={policy}"));
    }
    match (kind, &request.snapshot) {
        ("backup", _) => {}
        (_, Some(snapshot)) if snapshot_id(snapshot) => {
            args.extend(["--".into(), snapshot.clone()]);
        }
        (_, Some(_)) => return Err("`snapshot` is not a snapshot id or `latest`".into()),
        (_, None) => return Err("this operation needs `snapshot` (an id or `latest`)".into()),
    }
    Ok((kind, args))
}

/// The validation result of a configuration text, as the API reports it.
fn validation(text: &str) -> Value {
    match parse_str(text) {
        Err(e) => json!({
            "valid": false,
            "errors": [{ "path": "", "message": e.to_string() }],
            "warnings": [],
        }),
        Ok(parsed) => {
            let outcome = validate(parsed);
            json!({
                "valid": outcome.is_valid(),
                "version": outcome.version,
                "errors": outcome.errors.iter()
                    .map(|e| json!({ "path": e.path, "message": e.message }))
                    .collect::<Vec<_>>(),
                "warnings": outcome.warnings.iter().map(|w| w.message.clone()).collect::<Vec<_>>(),
            })
        }
    }
}

/// Replace the file: the old text to `<file>.bak` (rolling), the new one
/// through a synced temporary file renamed over it, permissions kept.
fn write_config(path: &Path, text: &str) -> std::io::Result<PathBuf> {
    let mut backup = path.as_os_str().to_owned();
    backup.push(".bak");
    let backup = PathBuf::from(backup);
    std::fs::copy(path, &backup)?;
    let dir = path.parent().unwrap_or(Path::new("."));
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    temp.write_all(text.as_bytes())?;
    temp.as_file().sync_all()?;
    if let Ok(meta) = std::fs::metadata(path) {
        let _ = std::fs::set_permissions(temp.path(), meta.permissions());
    }
    temp.persist(path).map_err(|e| e.error)?;
    Ok(backup)
}

impl Server {
    fn running(&self) -> usize {
        let ops = self.operations.lock().expect("operations lock");
        ops.list.iter().filter(|o| o.end.is_none()).count()
    }

    fn app(&self, name: &str) -> Option<&App> {
        self.apps.iter().find(|a| a.name == name)
    }

    fn child(&self) -> Cmd {
        let mut cmd = Cmd::new(&self.exe);
        cmd.vaultline_child();
        cmd
    }

    fn respond(self: &Arc<Self>, head: &Head, body: &[u8]) -> Response {
        let host = head.header("host").unwrap_or_default().to_ascii_lowercase();
        if !self.hosts.contains(&host) {
            return Response::error(
                421,
                "this server does not answer for that Host header (start serve with --public-host to add it)",
            );
        }
        let Some(rest) = head.path.strip_prefix("/api/v1/") else {
            return Response::error(404, "the API is under /api/v1/");
        };
        let segments: Vec<&str> = rest.split('/').collect();
        let method = head.method.as_str();
        if (method, segments.as_slice()) == ("GET", ["version"].as_slice()) {
            return Response::ok(json!({
                "api": API_MAJOR,
                "vaultline": env!("CARGO_PKG_VERSION"),
            }));
        }
        let presented = head
            .header("authorization")
            .and_then(|v| v.strip_prefix("Bearer "))
            .unwrap_or_default()
            .to_ascii_lowercase();
        if !same(presented.as_bytes(), self.token.as_bytes()) {
            let mut response = Response::error(
                401,
                "a valid `Authorization: Bearer <token>` header is required",
            );
            response
                .headers
                .push(("WWW-Authenticate", "Bearer".to_string()));
            return response;
        }
        match (method, segments.as_slice()) {
            ("GET", ["apps"]) => Response::ok(json!({
                "apps": self.apps.iter()
                    .map(|a| json!({ "name": a.name, "config": a.config.display().to_string() }))
                    .collect::<Vec<_>>(),
                "config_writes": self.allow_config_write,
            })),
            ("GET", ["operations"]) => {
                let ops = self.operations.lock().expect("operations lock");
                Response::ok(json!({
                    "operations": ops.list.iter().rev().map(Operation::to_json).collect::<Vec<_>>(),
                }))
            }
            ("GET", ["operations", id]) => {
                let ops = self.operations.lock().expect("operations lock");
                match ops.list.iter().find(|o| o.id == *id) {
                    Some(op) => Response::ok(op.to_json()),
                    None => Response::error(404, "no such operation"),
                }
            }
            ("POST", ["operations", id, "cancel"]) => self.cancel(id),
            ("GET" | "POST" | "PUT", ["apps", name, tail @ ..]) => {
                let Some(app) = self.app(name) else {
                    return Response::error(404, "no such application");
                };
                self.app_route(method, app, tail, head, body)
            }
            _ => Response::error(404, format!("no endpoint {method} {}", head.path)),
        }
    }

    fn app_route(
        self: &Arc<Self>,
        method: &str,
        app: &App,
        tail: &[&str],
        head: &Head,
        body: &[u8],
    ) -> Response {
        let config = format!("--config={}", app.config.display());
        match (method, tail) {
            ("GET", ["status"]) => {
                let mut args = vec!["status".to_string(), config, "--json".into()];
                if matches!(head.query("offline"), Some("" | "1" | "true")) {
                    args.push("--offline".into());
                }
                self.read(&args)
            }
            ("GET", ["history"]) => {
                let mut args = vec!["history".to_string(), config, "--json".into()];
                if let Some(limit) = head.query("limit") {
                    match limit.parse::<usize>() {
                        Ok(n)
                            if (1..=1000).contains(&n)
                                && limit.bytes().all(|b| b.is_ascii_digit()) =>
                        {
                            args.push(format!("--limit={n}"));
                        }
                        _ => return Response::error(400, "`limit` is a number from 1 to 1000"),
                    }
                }
                if let Some(kind) = head.query("kind") {
                    if !plain_name(kind) {
                        return Response::error(400, "`kind` is not an operation kind");
                    }
                    args.push(format!("--kind={kind}"));
                }
                self.read(&args)
            }
            ("GET", ["snapshots"]) => {
                self.read(&["backup".into(), "list".into(), config, "--json".into()])
            }
            ("GET", ["retention"]) => {
                self.read(&["backup".into(), "prune".into(), config, "--json".into()])
            }
            ("GET", ["doctor"]) => self.read(&["doctor".into(), config, "--json".into()]),
            ("GET", ["config"]) => match read_config_file(&app.config) {
                Ok(text) => {
                    // Credentials written inline in a URL never leave. Such
                    // a file cannot be edited here: its exact text is not
                    // shown, so no `base` can match it.
                    let shown = crate::backup::redact_url_credentials(&text);
                    let report = validation(&text).to_string();
                    let report: Value =
                        serde_json::from_str(&crate::backup::redact_url_credentials(&report))
                            .unwrap_or(Value::Null);
                    Response::ok(json!({
                        "app": app.name,
                        "path": app.config.display().to_string(),
                        "validation": report,
                        "writable": self.allow_config_write && shown == text,
                        "text": shown,
                    }))
                }
                Err(e) => Response::error(500, e.to_string()),
            },
            ("POST", ["config", "validate"]) => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Candidate {
                    text: String,
                }
                match serde_json::from_slice::<Candidate>(body) {
                    Ok(c) => Response::ok(validation(&c.text)),
                    Err(e) => Response::error(400, format!("the body is not {{\"text\": …}}: {e}")),
                }
            }
            ("PUT", ["config"]) => self.write_config(app, body),
            ("POST", ["operations"]) => match serde_json::from_slice::<OperationRequest>(body) {
                Err(e) => {
                    Response::error(400, format!("the body is not an operation request: {e}"))
                }
                Ok(request) => match operation_args(&request) {
                    Err(message) => Response::error(400, message),
                    Ok((kind, mut args)) => {
                        // `--config` right after the subcommand words.
                        let at = args
                            .iter()
                            .position(|a| a.starts_with("--"))
                            .unwrap_or(args.len());
                        args.insert(at, config);
                        self.start(app, kind, args)
                    }
                },
            },
            _ => Response::error(404, format!("no endpoint {method} {}", head.path)),
        }
    }

    /// A read: run the child to its end and return its JSON document.
    fn read(&self, args: &[String]) -> Response {
        let output = self
            .child()
            .args(args)
            .timeout(Some(READ_LIMIT))
            .output_or(|e| {
                VaultlineError::with_source(ErrorKind::Operational, "cannot start vaultline", e)
            });
        match output {
            Ok(out) => match serde_json::from_slice::<Value>(&out.stdout) {
                Ok(doc) => Response::ok(doc),
                Err(_) => Response::error(
                    502,
                    format!(
                        "vaultline printed no JSON document (exit {:?})",
                        out.status.code()
                    ),
                ),
            },
            Err(e) => Response::error(502, e.to_string()),
        }
    }

    fn start(self: &Arc<Self>, app: &App, kind: &'static str, args: Vec<String>) -> Response {
        let mut ops = self.operations.lock().expect("operations lock");
        if let Some(busy) = ops
            .list
            .iter()
            .find(|o| o.app == app.name && o.end.is_none())
        {
            return Response::error(
                409,
                format!(
                    "{} is already running {} for {}",
                    busy.id, busy.kind, app.name
                ),
            );
        }
        ops.next += 1;
        let id = format!("op-{}", ops.next);
        let cancel = Arc::new(AtomicBool::new(false));
        let op = Operation {
            id: id.clone(),
            app: app.name.clone(),
            kind,
            args: args.clone(),
            started_at: chrono::Utc::now(),
            started: Instant::now(),
            cancel: Arc::clone(&cancel),
            end: None,
        };
        let snapshot = op.to_json();
        ops.list.push(op);
        let finished = ops.list.iter().filter(|o| o.end.is_some()).count();
        if finished > KEPT_OPERATIONS {
            let mut excess = finished - KEPT_OPERATIONS;
            ops.list.retain(|o| {
                let gone = excess > 0 && o.end.is_some();
                if gone {
                    excess -= 1;
                }
                !gone
            });
        }
        drop(ops);

        let server = Arc::clone(self);
        std::thread::spawn(move || {
            let started = Instant::now();
            let output = server.child().args(&args).cancel_on(cancel).output_or(|e| {
                VaultlineError::with_source(ErrorKind::Operational, "cannot start vaultline", e)
            });
            let end = match output {
                Ok(out) => End {
                    elapsed: started.elapsed(),
                    exit_code: out.status.code(),
                    result: serde_json::from_slice(&out.stdout).ok(),
                    error: None,
                },
                Err(e) => End {
                    elapsed: started.elapsed(),
                    exit_code: Some(e.exit_code()),
                    result: None,
                    error: Some(e.to_string()),
                },
            };
            let mut ops = server.operations.lock().expect("operations lock");
            if let Some(op) = ops.list.iter_mut().find(|o| o.id == id) {
                tracing::info!(operation = %op.id, kind = op.kind, exit_code = ?end.exit_code, "operation finished");
                op.end = Some(end);
            }
        });
        Response::with(202, snapshot)
    }

    fn cancel(&self, id: &str) -> Response {
        let ops = self.operations.lock().expect("operations lock");
        match ops.list.iter().find(|o| o.id == id) {
            None => Response::error(404, "no such operation"),
            Some(op) if op.end.is_some() => Response::error(409, "the operation has finished"),
            Some(op) => {
                op.cancel.store(true, Ordering::SeqCst);
                Response::with(202, op.to_json())
            }
        }
    }

    fn write_config(&self, app: &App, body: &[u8]) -> Response {
        if !self.allow_config_write {
            return Response::error(
                403,
                "config writes are off; start serve with --allow-config-write to edit retention, schedule and verification",
            );
        }
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Write {
            base: String,
            text: String,
        }
        let request: Write = match serde_json::from_slice(body) {
            Ok(r) => r,
            Err(e) => {
                return Response::error(
                    400,
                    format!("the body is not {{\"base\": …, \"text\": …}}: {e}"),
                );
            }
        };
        let current = match read_config_file(&app.config) {
            Ok(text) => text,
            Err(e) => return Response::error(500, e.to_string()),
        };
        if current != request.base {
            return Response::error(
                409,
                "the file changed since it was read; reload it and edit again",
            );
        }
        let report = validation(&request.text);
        if report["valid"] != json!(true) {
            let mut response = Response::error(
                422,
                "the new configuration is not valid; nothing was written",
            );
            response.body["validation"] = report;
            return response;
        }
        match edit::first_disallowed_change(&current, &request.text) {
            Err(e) => Response::error(422, e.to_string()),
            Ok(Some(path)) => Response::error(
                403,
                format!(
                    "{path} cannot be changed through the API (only retention, schedule and verification level and schedule); edit the file on the host"
                ),
            ),
            Ok(None) => match write_config(&app.config, &request.text) {
                Ok(backup) => {
                    tracing::info!(app = %app.name, "configuration written through the API");
                    Response::ok(json!({
                        "written": true,
                        "backup": backup.display().to_string(),
                        "validation": report,
                    }))
                }
                Err(e) => {
                    Response::error(500, format!("cannot write {}: {e}", app.config.display()))
                }
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(json: Value) -> OperationRequest {
        serde_json::from_value(json).expect("request")
    }

    #[test]
    fn operations_map_to_fixed_argv() {
        let (kind, args) =
            operation_args(&request(json!({ "kind": "backup", "policy": "nightly" }))).expect("ok");
        assert_eq!(kind, "backup");
        assert_eq!(args, ["backup", "run", "--json", "--policy=nightly"]);

        let (_, args) = operation_args(&request(json!({ "kind": "verify", "snapshot": "latest" })))
            .expect("ok");
        assert_eq!(args, ["backup", "verify", "--json", "--", "latest"]);

        let target = if cfg!(windows) {
            "C:\\restore"
        } else {
            "/restore"
        };
        let (kind, args) = operation_args(&request(json!({
            "kind": "restore", "snapshot": "shop-1-ab", "target": target,
            "overwrite": "if-newer", "source": "uploads", "include": ["a/b"], "yes": true,
        })))
        .expect("ok");
        assert_eq!(kind, "restore");
        assert_eq!(
            args,
            [
                "restore".to_string(),
                format!("--target={target}"),
                "--yes".into(),
                "--overwrite=if-newer".into(),
                "--source=uploads".into(),
                "--include=a/b".into(),
                "--json".into(),
                "--".into(),
                "shop-1-ab".into(),
            ]
        );
    }

    #[test]
    fn hostile_parameters_are_refused() {
        let target = if cfg!(windows) {
            "C:\\restore"
        } else {
            "/restore"
        };
        for body in [
            json!({ "kind": "sh" }),
            json!({ "kind": "backup", "policy": "--help" }),
            json!({ "kind": "backup", "snapshot": "latest" }),
            json!({ "kind": "backup", "target": target }),
            json!({ "kind": "verify" }),
            json!({ "kind": "verify", "snapshot": "-x" }),
            json!({ "kind": "verify", "snapshot": "a b" }),
            json!({ "kind": "restore", "snapshot": "latest" }),
            json!({ "kind": "restore", "snapshot": "latest", "target": "relative" }),
            json!({ "kind": "restore", "snapshot": "latest", "target": target, "overwrite": "all" }),
            json!({ "kind": "restore", "snapshot": "latest", "target": target, "source": "../x" }),
            json!({ "kind": "restore-preview", "snapshot": "latest", "target": target, "yes": true }),
        ] {
            assert!(operation_args(&request(body.clone())).is_err(), "{body}");
        }
        assert!(
            serde_json::from_value::<OperationRequest>(
                json!({ "kind": "backup", "command": "id" })
            )
            .is_err()
        );
    }

    #[test]
    fn hosts_are_the_listen_address_and_named_extras() {
        let loopback: SocketAddr = "127.0.0.1:8737".parse().expect("addr");
        assert_eq!(
            allowed_hosts(loopback, &["Backup.Example:443".into()]),
            ["127.0.0.1:8737", "localhost:8737", "backup.example:443"]
        );
        let any: SocketAddr = "0.0.0.0:9000".parse().expect("addr");
        assert_eq!(allowed_hosts(any, &[]), ["0.0.0.0:9000"]);
        let v6: SocketAddr = "[::1]:1".parse().expect("addr");
        assert_eq!(allowed_hosts(v6, &[]), ["[::1]:1", "localhost:1"]);
    }

    #[test]
    fn tokens_compare_whole() {
        assert!(same(b"abcd", b"abcd"));
        assert!(!same(b"abcd", b"abce"));
        assert!(!same(b"abcd", b"abc"));
        assert!(!same(b"", b"a"));
    }

    #[test]
    fn a_token_is_created_once_and_reused() {
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("state").join("api-token");
        let (first, created) = load_token(&path).expect("created");
        assert!(created);
        assert_eq!(first.len(), 64);
        let (second, created) = load_token(&path).expect("read");
        assert!(!created);
        assert_eq!(first, second);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).expect("meta").permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).expect("chmod");
            assert!(
                load_token(&path)
                    .expect_err("open")
                    .to_string()
                    .contains("chmod 600")
            );
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).expect("chmod");
        }
        std::fs::write(&path, "short\n").expect("write");
        assert!(load_token(&path).is_err());
        #[cfg(unix)]
        {
            // A link someone else planted is refused, even to a good token.
            let elsewhere = dir.path().join("planted");
            std::fs::write(&elsewhere, format!("{}\n", "a".repeat(64))).expect("write");
            std::fs::remove_file(&path).expect("rm");
            std::os::unix::fs::symlink(&elsewhere, &path).expect("symlink");
            let err = load_token(&path).expect_err("a symlink is refused");
            assert!(err.to_string().contains("regular file"), "{err}");
        }
        let (a, b) = (
            random_bytes().expect("random"),
            random_bytes().expect("random"),
        );
        assert_ne!(a, b);
    }
}
