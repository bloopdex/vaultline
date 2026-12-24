//! FTP/FTPS and SFTP storage against real loopback servers (ADR-011).
//!
//! The servers are `rclone serve ftp` and `rclone serve sftp` on
//! 127.0.0.1: deterministic, no Docker, no public servers. The engine side is
//! the real chain — vaultline → restic → rclone (ftp) or the native OpenSSH
//! client (sftp). Gated: the suite skips (with a note) unless restic and
//! rclone are present (`VAULTLINE_RESTIC_BIN` / `VAULTLINE_RCLONE_BIN` or
//! PATH); the sftp tests also need the OpenSSH client; the FTPS tests need
//! the openssl CLI to mint a throwaway certificate.
//!
//! Every failure test asserts the same two things beyond the error itself:
//! no snapshot is recorded, and no secret appears in the output.

mod support;
use support::skip;

use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const FTP_USER: &str = "vaultline-backup";
const FTP_PASSWORD: &str = "ftp-Pa55-word-UNIQUE-7731";
const REPO_PASSWORD: &str = "repo-Pa55-word-UNIQUE-4410";

// ---------------------------------------------------------------------------
// Gates and tools
// ---------------------------------------------------------------------------

fn tool(env: &str, name: &str, version_arg: &str) -> Option<PathBuf> {
    if let Some(bin) = std::env::var_os(env) {
        let path = PathBuf::from(bin);
        return path.is_file().then_some(path);
    }
    let output = Command::new(name).arg(version_arg).output().ok()?;
    output.status.success().then(|| PathBuf::from(name))
}

fn restic_bin() -> Option<PathBuf> {
    tool("VAULTLINE_RESTIC_BIN", "restic", "version")
}

fn rclone_bin() -> Option<PathBuf> {
    tool("VAULTLINE_RCLONE_BIN", "rclone", "version")
}

/// The OpenSSH tool for this platform (Windows ships it under System32).
fn ssh_tool(name: &str) -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(r"C:\Windows\System32\OpenSSH").join(format!("{name}.exe"))
    } else {
        PathBuf::from(name)
    }
}

fn ssh_available() -> bool {
    Command::new(ssh_tool("ssh-keygen"))
        .arg("-?")
        .output()
        .is_ok()
}

fn openssl_available() -> bool {
    Command::new("openssl")
        .arg("version")
        .output()
        .is_ok_and(|o| o.status.success())
}

/// restic + rclone, or a skip note.
fn gate() -> Option<(PathBuf, PathBuf)> {
    match (restic_bin(), rclone_bin()) {
        (Some(restic), Some(rclone)) => Some((restic, rclone)),
        _ => {
            skip(
                "restic and rclone are required (VAULTLINE_RESTIC_BIN / VAULTLINE_RCLONE_BIN or PATH)",
            );
            None
        }
    }
}

fn yaml_path(p: &Path) -> String {
    p.display().to_string().replace('\\', "/")
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .expect("bind")
        .local_addr()
        .expect("addr")
        .port()
}

// ---------------------------------------------------------------------------
// Servers
// ---------------------------------------------------------------------------

/// A loopback rclone server, killed on drop.
struct Server {
    child: Child,
    port: u16,
}

impl Server {
    fn start(rclone: &Path, protocol: &str, root: &Path, port: u16, extra: &[String]) -> Server {
        std::fs::create_dir_all(root).expect("server root");
        let child = Command::new(rclone)
            .args(["serve", protocol])
            .arg(root)
            .arg("--addr")
            .arg(format!("127.0.0.1:{port}"))
            .args(extra)
            // The server must not read the developer's rclone.conf either.
            .env("RCLONE_CONFIG", "")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("rclone serve starts");
        let server = Server { child, port };
        let deadline = Instant::now() + Duration::from_secs(30);
        while TcpStream::connect(("127.0.0.1", port)).is_err() {
            assert!(
                Instant::now() < deadline,
                "rclone serve {protocol} never listened"
            );
            std::thread::sleep(Duration::from_millis(100));
        }
        server
    }

    fn ftp(rclone: &Path, root: &Path, extra: &[&str]) -> Server {
        let mut args: Vec<String> = ["--user", FTP_USER, "--pass", FTP_PASSWORD]
            .map(String::from)
            .to_vec();
        args.extend(extra.iter().map(|s| s.to_string()));
        Server::start(rclone, "ftp", root, free_port(), &args)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// A TCP server that accepts connections and never says a word — the
/// stalled-server / blackhole stand-in.
fn silent_server() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    std::thread::spawn(move || {
        let mut held = Vec::new();
        for stream in listener.incoming().flatten() {
            held.push(stream);
        }
    });
    port
}

// ---------------------------------------------------------------------------
// The application under test
// ---------------------------------------------------------------------------

struct App {
    dir: tempfile::TempDir,
    config: PathBuf,
    uploads: PathBuf,
}

impl App {
    /// A one-source application whose storage block is `storage` (indented
    /// YAML lines under `storage:`, without `password_env`).
    fn new(storage: &str, level: u8) -> App {
        let dir = tempfile::tempdir().expect("tempdir");
        let uploads = dir.path().join("uploads");
        std::fs::create_dir_all(uploads.join("nested")).expect("uploads");
        std::fs::write(uploads.join("hello.txt"), "hello over the wire").expect("file");
        std::fs::write(uploads.join("nested/data.txt"), "nested data").expect("file");
        let config = dir.path().join("vaultline.yml");
        let restored = dir.path().join("restored");
        std::fs::write(
            &config,
            format!(
                r#"
application:
  name: thornwa
  sources:
    files:
      - name: uploads
        paths: ["{uploads}"]
  storage:
{storage}
    password_env: VAULTLINE_TEST_PASSWORD
  retention:
    keep_last: 14
  verification:
    level: {level}
  restore:
    steps:
      - restore_files: {{ source: uploads, target: "{restored}/uploads" }}
"#,
                uploads = yaml_path(&uploads),
                restored = yaml_path(&restored),
            ),
        )
        .expect("config");
        App {
            dir,
            config,
            uploads,
        }
    }

    fn restored(&self) -> PathBuf {
        self.dir.path().join("restored")
    }

    /// The vaultline command (VAULTLINE_RESTIC_BIN / VAULTLINE_RCLONE_BIN,
    /// when set, are inherited).
    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_vaultline"));
        command
            .args(args)
            .arg("--config")
            .arg(&self.config)
            .env("VAULTLINE_TEST_PASSWORD", REPO_PASSWORD)
            .env("VAULTLINE_TEST_FTP_PASSWORD", FTP_PASSWORD)
            .env("VAULTLINE_STATE_DIR", self.dir.path().join("state"))
            // Everything, so a secret logged at any level would show.
            .env("RUST_LOG", "trace");
        command
    }

    fn run(&self, args: &[&str], envs: &[(&str, &str)]) -> Outcome {
        let output = self
            .command(args)
            .envs(envs.iter().copied())
            .output()
            .expect("vaultline runs");
        Outcome {
            success: output.status.success(),
            code: output.status.code(),
            text: format!(
                "{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            ),
        }
    }

    /// Snapshots recorded in the state file (0 when it does not exist).
    fn recorded(&self) -> usize {
        let path = self.dir.path().join("state/state.json");
        let Ok(contents) = std::fs::read_to_string(path) else {
            return 0;
        };
        let state: serde_json::Value = serde_json::from_str(&contents).expect("state parses");
        state["applications"]["thornwa"]["snapshots"]
            .as_array()
            .map_or(0, Vec::len)
    }
}

struct Outcome {
    success: bool,
    code: Option<i32>,
    text: String,
}

impl Outcome {
    /// No secret — the repository password, the FTP password, or rclone's
    /// (reversible) obscured form of it — appears anywhere in the output.
    fn assert_no_secrets(&self, rclone: &Path) {
        assert!(
            !self.text.contains(REPO_PASSWORD),
            "repository password leaked:\n{}",
            self.text
        );
        assert!(
            !self.text.contains(FTP_PASSWORD),
            "FTP password leaked:\n{}",
            self.text
        );
        let obscured = obscure(rclone, FTP_PASSWORD);
        assert!(
            !self.text.contains(&obscured),
            "obscured FTP password leaked:\n{}",
            self.text
        );
    }
}

fn obscure(rclone: &Path, value: &str) -> String {
    use std::io::Write as _;
    let mut child = Command::new(rclone)
        .args(["obscure", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("rclone obscure");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(value.as_bytes())
        .expect("write");
    let output = child.wait_with_output().expect("obscure output");
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

fn ftp_storage(port: u16, tls: &str) -> String {
    format!(
        "    kind: ftp\n    host: 127.0.0.1\n    port: {port}\n    user: {FTP_USER}\n    ftp_password_env: VAULTLINE_TEST_FTP_PASSWORD\n    path: backups\n    tls: {tls}"
    )
}

/// Files under `dir`, recursively (empty when it does not exist).
fn files_under(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(next) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&next) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else {
                found.push(path);
            }
        }
    }
    found
}

/// Incompressible, non-deduplicable payload (restic compresses and
/// deduplicates — zeros would upload in a blink).
fn write_random(path: &Path, bytes: usize) {
    let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut data = Vec::with_capacity(bytes);
    while data.len() < bytes {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        data.extend_from_slice(&state.to_le_bytes());
    }
    std::fs::write(path, data).expect("payload");
}

/// Kill a process AND its descendants (vaultline → restic → rclone): a
/// crash, not a polite stop.
fn kill_tree(child: &mut Child) {
    #[cfg(windows)]
    {
        let _ = Command::new("taskkill")
            .args(["/F", "/T", "/PID", &child.id().to_string()])
            .output();
    }
    #[cfg(unix)]
    {
        // The child was started in its own process group (see spawn).
        let _ = Command::new("kill")
            .args(["-KILL", &format!("-{}", child.id())])
            .output();
    }
    let _ = child.wait();
}

/// Spawn in its own process group (so `kill_tree` reaches restic and
/// rclone too), with stderr going to `log` — a file, never an unread pipe
/// that could fill and stall the run.
fn spawn_in_own_group(command: &mut Command, log: &Path) -> Child {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        command.process_group(0);
    }
    command
        .stdout(Stdio::null())
        .stderr(std::fs::File::create(log).expect("log file"))
        .spawn()
        .expect("vaultline spawns")
}

// ---------------------------------------------------------------------------
// S3-compatible
// ---------------------------------------------------------------------------

const S3_KEY: &str = "vaultline-s3-key";
const S3_SECRET: &str = "s3-Secret-UNIQUE-5519";

/// The s3 URL builder and credential forwarding, end to end, against
/// `rclone serve s3`. This replaced a MinIO container: MinIO's public
/// images were withdrawn from Docker Hub and then quay.io (401 on
/// 2026-12-17), so the old test could no longer start its server.
#[test]
fn s3_compatible_storage_backs_up_into_a_bucket() {
    let Some((restic, rclone)) = gate() else {
        return;
    };
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("s3-root");
    let auth = vec!["--auth-key".to_string(), format!("{S3_KEY},{S3_SECRET}")];
    let server = Server::start(&rclone, "s3", &root, free_port(), &auth);
    let app = App::new(
        &format!(
            "    kind: s3\n    endpoint: \"http://127.0.0.1:{}\"\n    bucket: backups\n    access_key_env: VAULTLINE_TEST_S3_KEY\n    secret_key_env: VAULTLINE_TEST_S3_SECRET",
            server.port
        ),
        2,
    );
    let credentials = [
        ("VAULTLINE_TEST_S3_KEY", S3_KEY),
        ("VAULTLINE_TEST_S3_SECRET", S3_SECRET),
    ];

    let backup = app.run(&["backup", "run"], &credentials);
    assert!(backup.success, "{}", backup.text);
    assert!(backup.text.contains("verification L2"), "{}", backup.text);
    assert!(
        !backup.text.contains(S3_SECRET),
        "S3 secret leaked:\n{}",
        backup.text
    );
    assert_eq!(app.recorded(), 1);

    // The repository lives in the bucket: restic itself lists it through
    // the S3 protocol with the same credentials.
    let ls = Command::new(&restic)
        .arg("-r")
        .arg(format!(
            "s3:http://127.0.0.1:{}/backups/thornwa",
            server.port
        ))
        .args(["ls", "latest"])
        .env("RESTIC_PASSWORD", REPO_PASSWORD)
        .env("AWS_ACCESS_KEY_ID", S3_KEY)
        .env("AWS_SECRET_ACCESS_KEY", S3_SECRET)
        .output()
        .expect("restic runs");
    assert!(
        ls.status.success(),
        "{}",
        String::from_utf8_lossy(&ls.stderr)
    );
    assert!(String::from_utf8_lossy(&ls.stdout).contains("hello.txt"));
    assert!(
        files_under(&root.join("backups/thornwa"))
            .iter()
            .any(|p| p.ends_with("config")),
        "the repository is on the server's disk"
    );
}

// ---------------------------------------------------------------------------
// FTP
// ---------------------------------------------------------------------------

/// The whole workflow over plaintext FTP: backup (with the inline L2
/// integrity check over FTP), the repository genuinely on the server,
/// restore, byte-identical content. Plaintext warns on every run, and no
/// secret appears even at trace logging.
#[test]
fn ftp_backup_restore_round_trip() {
    let Some((_, rclone)) = gate() else { return };
    let dir = tempfile::tempdir().expect("tempdir");
    let server = Server::ftp(&rclone, &dir.path().join("ftp-root"), &[]);
    let app = App::new(&ftp_storage(server.port, "none"), 2);

    let backup = app.run(&["backup", "run"], &[]);
    assert!(backup.success, "{}", backup.text);
    assert!(backup.text.contains("verification L2"), "{}", backup.text);
    assert!(
        backup.text.contains("plaintext FTP"),
        "the plaintext warning is logged:\n{}",
        backup.text
    );
    backup.assert_no_secrets(&rclone);
    assert_eq!(app.recorded(), 1);

    // The repository lives on the FTP server, under the declared path.
    let repo = dir.path().join("ftp-root/backups/thornwa");
    assert!(
        repo.join("config").is_file(),
        "no repository at {}",
        repo.display()
    );
    assert_eq!(files_under(&repo.join("snapshots")).len(), 1);

    let restore = app.run(&["restore", "latest"], &[]);
    assert!(restore.success, "{}", restore.text);
    restore.assert_no_secrets(&rclone);
    assert_eq!(
        std::fs::read_to_string(app.restored().join("uploads/hello.txt")).expect("restored"),
        "hello over the wire"
    );
    assert_eq!(
        std::fs::read_to_string(app.restored().join("uploads/nested/data.txt")).expect("restored"),
        "nested data"
    );

    // doctor reaches the repository over FTP and probes rclone.
    let doctor = app.run(&["doctor"], &[]);
    assert!(doctor.text.contains("tool:rclone"), "{}", doctor.text);
    assert!(
        doctor.text.contains("repository reachable"),
        "{}",
        doctor.text
    );
}

/// A rejected login fails with a diagnosis, records nothing, and leaks
/// neither password (nor rclone's obscured form).
#[test]
fn ftp_wrong_password_is_reported_without_leaking() {
    let Some((_, rclone)) = gate() else { return };
    let dir = tempfile::tempdir().expect("tempdir");
    let server = Server::ftp(&rclone, &dir.path().join("ftp-root"), &[]);
    let app = App::new(&ftp_storage(server.port, "none"), 1);

    let wrong = "not-the-ftp-password-UNIQUE-9902";
    let outcome = app.run(
        &["backup", "run"],
        &[("VAULTLINE_TEST_FTP_PASSWORD", wrong)],
    );
    assert!(!outcome.success);
    assert_eq!(outcome.code, Some(1));
    assert!(
        outcome.text.contains("FTP login rejected"),
        "{}",
        outcome.text
    );
    assert!(
        !outcome.text.contains(wrong),
        "the wrong password leaked:\n{}",
        outcome.text
    );
    assert!(
        !outcome.text.contains(&obscure(&rclone, wrong)),
        "{}",
        outcome.text
    );
    outcome.assert_no_secrets(&rclone);
    assert_eq!(app.recorded(), 0);
}

/// Nothing listening: a fast, named failure.
#[test]
fn ftp_server_unavailable_fails_fast() {
    let Some((_, rclone)) = gate() else { return };
    let app = App::new(&ftp_storage(free_port(), "none"), 1);
    let started = Instant::now();
    let outcome = app.run(&["backup", "run"], &[]);
    assert!(!outcome.success);
    assert!(outcome.text.contains("FTP connection"), "{}", outcome.text);
    assert!(
        started.elapsed() < Duration::from_secs(60),
        "took {:?}",
        started.elapsed()
    );
    outcome.assert_no_secrets(&rclone);
    assert_eq!(app.recorded(), 0);
}

/// A server that accepts the connection and never answers fails at
/// rclone's I/O timeout (tunable through the environment — shortened here),
/// with a diagnosis instead of hanging.
#[test]
fn ftp_stalled_server_times_out() {
    let Some(_) = gate() else { return };
    let app = App::new(&ftp_storage(silent_server(), "explicit"), 1);
    let started = Instant::now();
    let outcome = app.run(
        &["backup", "run"],
        &[("RCLONE_TIMEOUT", "3s"), ("RCLONE_CONTIMEOUT", "3s")],
    );
    assert!(!outcome.success);
    assert!(
        outcome.text.contains("did not answer in time"),
        "{}",
        outcome.text
    );
    assert!(
        started.elapsed() < Duration::from_secs(60),
        "took {:?}",
        started.elapsed()
    );
    assert_eq!(app.recorded(), 0);
}

/// The server refuses writes (permission denied / storage refusing data).
///
/// Measured (restic 0.20.0 + rclone 1.76.1, 2026-12-17): rclone hands the
/// refusal to restic as an HTTP 500, which restic treats as transient and
/// retries for its full retry window — the run failed after ~14 minutes
/// (864 s). That bound is restic's, documented in docs/limitations.md; the
/// test does not wait it out. It asserts the safety property while the
/// engine is still retrying (no snapshot on the server, none recorded),
/// then crashes the run and asserts again. A run that ends inside the
/// window must have failed.
#[test]
fn ftp_write_refused_records_nothing() {
    let Some((_, rclone)) = gate() else { return };
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("ftp-root");
    let server = Server::ftp(&rclone, &root, &["--read-only"]);
    let app = App::new(&ftp_storage(server.port, "none"), 1);

    let mut child = spawn_in_own_group(
        &mut app.command(&["backup", "run"]),
        &dir.path().join("run.log"),
    );
    let deadline = Instant::now() + Duration::from_secs(60);
    let finished = loop {
        if let Some(status) = child.try_wait().expect("poll") {
            break Some(status);
        }
        if Instant::now() > deadline {
            break None;
        }
        std::thread::sleep(Duration::from_millis(250));
    };
    match finished {
        Some(status) => assert!(!status.success(), "a refused write reported success"),
        None => {
            assert!(files_under(&root.join("backups/thornwa/snapshots")).is_empty());
            assert_eq!(
                app.recorded(),
                0,
                "recorded while the engine was still retrying"
            );
            kill_tree(&mut child);
        }
    }
    assert!(
        files_under(&root).is_empty(),
        "the read-only server stored data"
    );
    assert_eq!(app.recorded(), 0);
}

/// Stray rclone variables in the environment can neither redirect the
/// login to another host/port/user nor pick up a user's rclone.conf: the
/// connection string outranks them (ADR-011's precedence probe).
#[test]
fn ftp_stray_rclone_environment_cannot_redirect() {
    let Some((_, rclone)) = gate() else { return };
    let dir = tempfile::tempdir().expect("tempdir");
    let server = Server::ftp(&rclone, &dir.path().join("ftp-root"), &[]);
    let decoy_conf = dir.path().join("rclone.conf");
    std::fs::write(
        &decoy_conf,
        "[vaultline]\ntype = ftp\nhost = 127.0.0.2\nuser = evil\n",
    )
    .expect("decoy");
    let app = App::new(&ftp_storage(server.port, "none"), 1);
    let outcome = app.run(
        &["backup", "run"],
        &[
            ("RCLONE_FTP_HOST", "127.0.0.2"),
            ("RCLONE_FTP_PORT", "1"),
            ("RCLONE_FTP_USER", "evil"),
            ("RCLONE_CONFIG", decoy_conf.to_str().expect("utf8")),
        ],
    );
    assert!(outcome.success, "{}", outcome.text);
    assert_eq!(app.recorded(), 1);
}

/// A crash mid-upload (the whole vaultline → restic → rclone tree killed)
/// leaves partial files on the server — rclone writes FTP uploads under
/// their final names — but never a backup: no snapshot file on the server,
/// nothing in the state. The next run succeeds, and the repository proves
/// sound (`check --read-data`) once restic's stale lock is cleared.
#[test]
fn ftp_interrupted_upload_never_becomes_a_backup() {
    let Some((restic, rclone)) = gate() else {
        return;
    };
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("ftp-root");
    let server = Server::ftp(&rclone, &root, &[]);
    let app = App::new(&ftp_storage(server.port, "none"), 1);
    write_random(&app.uploads.join("big.bin"), 48 * 1024 * 1024);

    let mut command = app.command(&["backup", "run"]);
    command.env("RCLONE_BWLIMIT", "2M");
    let mut child = spawn_in_own_group(&mut command, &dir.path().join("run.log"));
    let data = root.join("backups/thornwa/data");
    let deadline = Instant::now() + Duration::from_secs(120);
    while files_under(&data).is_empty() {
        assert!(Instant::now() < deadline, "no upload started");
        assert!(
            child.try_wait().expect("poll").is_none(),
            "backup ended before the interruption"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    std::thread::sleep(Duration::from_millis(500));
    kill_tree(&mut child);

    assert!(
        !files_under(&data).is_empty(),
        "the partial upload is on the server"
    );
    assert!(
        files_under(&root.join("backups/thornwa/snapshots")).is_empty(),
        "a snapshot file exists after an interrupted run"
    );
    assert_eq!(app.recorded(), 0, "an interrupted run was recorded");

    let rerun = app.run(&["backup", "run"], &[]);
    assert!(rerun.success, "{}", rerun.text);
    assert_eq!(app.recorded(), 1);

    // The killed run's restic lock is stale: the product's recovery command
    // removes it over FTP (restic's own `unlock`, stale locks only).
    let unlocked = app.run(&["backup", "unlock"], &[]);
    assert!(unlocked.success, "{}", unlocked.text);
    assert!(
        unlocked.text.contains("the repository is not locked"),
        "{}",
        unlocked.text
    );
    assert!(!unlocked.text.contains(FTP_PASSWORD), "{}", unlocked.text);

    // The engine's own verdict on the repository, through the same remote
    // string the product builds.
    let repo = format!(
        "rclone::ftp,host=\"127.0.0.1\",port={},user=\"{FTP_USER}\",tls=false,explicit_tls=false,no_check_certificate=false:backups/thornwa",
        server.port
    );
    let raw = |args: &[&str]| {
        Command::new(&restic)
            .args([
                "-o",
                // Quoted as the product does: restic shell-splits the value.
                &format!("rclone.program='{}'", rclone.display()),
                "-r",
                &repo,
            ])
            .args(args)
            .env("RESTIC_PASSWORD", REPO_PASSWORD)
            .env("RCLONE_CONFIG", "")
            .env("RCLONE_FTP_PASS", obscure(&rclone, FTP_PASSWORD))
            .output()
            .expect("restic runs")
    };
    let check = raw(&["check", "--read-data"]);
    assert!(
        check.status.success(),
        "the repository is not sound after the interruption: {}",
        String::from_utf8_lossy(&check.stderr)
    );
}

/// The network drops mid-upload (the server dies) and comes back: restic
/// and rclone retry, the backup completes, and the snapshot is sound.
#[test]
fn ftp_network_interruption_recovers() {
    let Some((_, rclone)) = gate() else { return };
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("ftp-root");
    let port = free_port();
    let args: Vec<String> = ["--user", FTP_USER, "--pass", FTP_PASSWORD]
        .map(String::from)
        .to_vec();
    let mut server = Server::start(&rclone, "ftp", &root, port, &args);
    let app = App::new(&ftp_storage(port, "none"), 2);
    write_random(&app.uploads.join("big.bin"), 24 * 1024 * 1024);

    let mut command = app.command(&["backup", "run"]);
    command.env("RCLONE_BWLIMIT", "2M");
    let mut child = spawn_in_own_group(&mut command, &dir.path().join("run.log"));
    let data = root.join("backups/thornwa/data");
    let deadline = Instant::now() + Duration::from_secs(120);
    while files_under(&data).is_empty() {
        assert!(Instant::now() < deadline, "no upload started");
        std::thread::sleep(Duration::from_millis(100));
    }
    drop(server); // the network goes away mid-transfer
    std::thread::sleep(Duration::from_secs(2));
    server = Server::start(&rclone, "ftp", &root, port, &args);

    let deadline = Instant::now() + Duration::from_secs(300);
    let status = loop {
        if let Some(status) = child.try_wait().expect("poll") {
            break status;
        }
        if Instant::now() > deadline {
            kill_tree(&mut child);
            panic!("the backup never finished after the interruption");
        }
        std::thread::sleep(Duration::from_millis(250));
    };
    let stderr = std::fs::read_to_string(dir.path().join("run.log")).expect("run log");
    assert!(status.success(), "{stderr}");
    assert!(
        stderr.contains("repository integrity check passed"),
        "{stderr}"
    );
    assert_eq!(app.recorded(), 1);
    drop(server);
}

// ---------------------------------------------------------------------------
// FTPS
// ---------------------------------------------------------------------------

/// A throwaway self-signed certificate for 127.0.0.1 (minted per run, so no
/// private key is ever committed). `rclone serve ftp --cert` serves
/// IMPLICIT FTPS.
fn mint_certificate(dir: &Path) -> (PathBuf, PathBuf) {
    let cert = dir.join("cert.pem");
    let key = dir.join("key.pem");
    let output = Command::new("openssl")
        .args([
            "req",
            "-x509",
            "-newkey",
            "ec",
            "-pkeyopt",
            "ec_paramgen_curve:prime256v1",
            "-nodes",
            "-days",
            "2",
            "-subj",
            "/CN=127.0.0.1",
            "-addext",
            "subjectAltName=IP:127.0.0.1",
            "-keyout",
        ])
        .arg(&key)
        .arg("-out")
        .arg(&cert)
        .output()
        .expect("openssl runs");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    (cert, key)
}

fn ftps_server(rclone: &Path, dir: &Path) -> (Server, PathBuf) {
    let (cert, key) = mint_certificate(dir);
    let server = Server::ftp(
        rclone,
        &dir.join("ftp-root"),
        &[
            "--cert",
            cert.to_str().expect("utf8"),
            "--key",
            key.to_str().expect("utf8"),
        ],
    );
    (server, cert)
}

/// An untrusted certificate is refused — and the switches that would
/// disable verification, set in the environment, change nothing.
#[test]
fn ftps_untrusted_certificate_is_refused() {
    let Some((_, rclone)) = gate() else { return };
    if !openssl_available() {
        skip("the openssl CLI mints the test certificate");
        return;
    }
    let dir = tempfile::tempdir().expect("tempdir");
    let (server, _) = ftps_server(&rclone, dir.path());
    let app = App::new(&ftp_storage(server.port, "implicit"), 1);
    for stray in [
        &[][..],
        &[
            ("RCLONE_NO_CHECK_CERTIFICATE", "true"),
            ("RCLONE_FTP_NO_CHECK_CERTIFICATE", "true"),
        ][..],
    ] {
        let outcome = app.run(&["backup", "run"], stray);
        assert!(!outcome.success, "stray {stray:?}: {}", outcome.text);
        assert!(
            outcome
                .text
                .contains("FTPS certificate verification failed"),
            "{}",
            outcome.text
        );
        outcome.assert_no_secrets(&rclone);
        assert_eq!(app.recorded(), 0);
    }
}

/// FTPS end to end, explicit and implicit, against vsftpd: a real server
/// that refuses plaintext logins and plaintext data connections, so success
/// proves the data channel was encrypted. CI's ubuntu job starts it
/// (scripts/ci-ftps-servers.sh) and points VAULTLINE_TEST_VSFTPD_DIR at the
/// directory holding its certificate, trusted here through SSL_CERT_FILE
/// (honored by Go's TLS stack on Unix; Windows reads the system store only).
/// rclone's `serve ftp` cannot stand in: it answers PBSZ with 550.
#[cfg(unix)]
#[test]
fn ftps_round_trip_against_vsftpd() {
    let Some((_, rclone)) = gate() else { return };
    let Some(fixture) = std::env::var_os("VAULTLINE_TEST_VSFTPD_DIR") else {
        skip("no vsftpd FTPS fixture (VAULTLINE_TEST_VSFTPD_DIR; scripts/ci-ftps-servers.sh)");
        return;
    };
    let cert = Path::new(&fixture).join("cert.pem");
    let trust = [("SSL_CERT_FILE", cert.to_str().expect("utf8"))];
    for (tls, port) in [("explicit", 2121), ("implicit", 2990)] {
        let storage = ftp_storage(port, tls).replace("path: backups", &format!("path: {tls}"));
        let app = App::new(&storage, 2);

        let backup = app.run(&["backup", "run"], &trust);
        assert!(backup.success, "{tls}: {}", backup.text);
        assert!(
            backup.text.contains("verification L2"),
            "{tls}: {}",
            backup.text
        );
        assert!(
            !backup.text.contains("plaintext FTP"),
            "{tls}: FTPS must not warn"
        );
        backup.assert_no_secrets(&rclone);
        assert_eq!(app.recorded(), 1, "{tls}");

        let restore = app.run(&["restore", "latest"], &trust);
        assert!(restore.success, "{tls}: {}", restore.text);
        restore.assert_no_secrets(&rclone);
        assert_eq!(
            std::fs::read_to_string(app.restored().join("uploads/hello.txt")).expect("restored"),
            "hello over the wire",
            "{tls}"
        );
    }
}

// ---------------------------------------------------------------------------
// SFTP (restic's native backend + OpenSSH, against rclone serve sftp)
// ---------------------------------------------------------------------------

struct SshKeys {
    client: PathBuf,
    host: PathBuf,
    other_host: PathBuf,
}

fn keygen(path: &Path) {
    let output = Command::new(ssh_tool("ssh-keygen"))
        .args(["-q", "-t", "ed25519", "-N", "", "-f"])
        .arg(path)
        .output()
        .expect("ssh-keygen runs");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn ssh_keys(dir: &Path) -> SshKeys {
    let keys = SshKeys {
        client: dir.join("id_client"),
        host: dir.join("host_key"),
        other_host: dir.join("other_host_key"),
    };
    for key in [&keys.client, &keys.host, &keys.other_host] {
        keygen(key);
    }
    keys
}

fn public_key(private: &Path) -> String {
    let text = std::fs::read_to_string(format!("{}.pub", private.display())).expect("pub");
    text.split_whitespace()
        .take(2)
        .collect::<Vec<_>>()
        .join(" ")
}

/// `rclone serve sftp` with the given host key, accepting `authorized`.
fn sftp_server(
    rclone: &Path,
    dir: &Path,
    host_key: &Path,
    authorized: &Path,
    extra: &[&str],
) -> Server {
    let authorized_keys = dir.join("authorized_keys");
    std::fs::write(&authorized_keys, format!("{}\n", public_key(authorized))).expect("authorized");
    let mut args: Vec<String> = vec![
        "--user".into(),
        "vaultline-backup".into(),
        "--key".into(),
        host_key.display().to_string(),
        "--authorized-keys".into(),
        authorized_keys.display().to_string(),
    ];
    args.extend(extra.iter().map(|s| s.to_string()));
    Server::start(rclone, "sftp", &dir.join("sftp-root"), free_port(), &args)
}

fn sftp_storage(port: u16, key_file: &Path, known_hosts: &Path) -> String {
    format!(
        "    kind: sftp\n    host: 127.0.0.1\n    port: {port}\n    user: vaultline-backup\n    path: /repos/nested\n    key_file: \"{}\"\n    known_hosts: \"{}\"",
        yaml_path(key_file),
        yaml_path(known_hosts)
    )
}

/// The specific diagnosis, or restic's generic sftp-session one: restic
/// relays ssh's stderr asynchronously and can drop ssh's own reason under
/// load (observed when this suite runs in parallel), so the specific line
/// is not guaranteed. The security assertions around it stay strict.
fn diagnosed(text: &str, specific: &str) -> bool {
    text.contains(specific) || text.contains("SFTP session could not start")
}

fn sftp_gate() -> Option<(PathBuf, PathBuf)> {
    let tools = gate()?;
    if !ssh_available() {
        skip("the OpenSSH client is required for sftp");
        return None;
    }
    Some(tools)
}

/// The verified-host-key path: backup into a remote directory that does
/// not exist yet (created), L2 over SSH, restore — and the private key's
/// material never appears in the output.
#[test]
fn sftp_backup_with_verified_host_key() {
    let Some((_, rclone)) = sftp_gate() else {
        return;
    };
    let dir = tempfile::tempdir().expect("tempdir");
    let keys = ssh_keys(dir.path());
    let server = sftp_server(&rclone, dir.path(), &keys.host, &keys.client, &[]);
    let known_hosts = dir.path().join("known_hosts");
    std::fs::write(
        &known_hosts,
        format!("[127.0.0.1]:{} {}\n", server.port, public_key(&keys.host)),
    )
    .expect("known_hosts");
    let app = App::new(&sftp_storage(server.port, &keys.client, &known_hosts), 2);

    let backup = app.run(&["backup", "run"], &[]);
    assert!(backup.success, "{}", backup.text);
    assert!(backup.text.contains("verification L2"), "{}", backup.text);
    assert!(
        dir.path()
            .join("sftp-root/repos/nested/thornwa/config")
            .is_file()
    );
    assert_eq!(app.recorded(), 1);

    let restore = app.run(&["restore", "latest"], &[]);
    assert!(restore.success, "{}", restore.text);
    assert_eq!(
        std::fs::read_to_string(app.restored().join("uploads/hello.txt")).expect("restored"),
        "hello over the wire"
    );

    let private = std::fs::read_to_string(&keys.client).expect("key");
    for line in private.lines().filter(|l| !l.starts_with("-----")) {
        assert!(!backup.text.contains(line), "private key material leaked");
        assert!(!restore.text.contains(line), "private key material leaked");
    }
    backup.assert_no_secrets(&rclone);
}

/// An unknown host key is refused — and NOT learned: the declared
/// known_hosts file is untouched (no trust-on-first-use).
#[test]
fn sftp_unknown_host_key_is_refused() {
    let Some((_, rclone)) = sftp_gate() else {
        return;
    };
    let dir = tempfile::tempdir().expect("tempdir");
    let keys = ssh_keys(dir.path());
    let server = sftp_server(&rclone, dir.path(), &keys.host, &keys.client, &[]);
    let known_hosts = dir.path().join("known_hosts");
    std::fs::write(&known_hosts, "").expect("empty known_hosts");
    let app = App::new(&sftp_storage(server.port, &keys.client, &known_hosts), 1);

    let outcome = app.run(&["backup", "run"], &[]);
    assert!(!outcome.success);
    assert!(
        diagnosed(&outcome.text, "SFTP host key verification failed"),
        "{}",
        outcome.text
    );
    assert_eq!(
        std::fs::read_to_string(&known_hosts).expect("read"),
        "",
        "the key was learned"
    );
    assert_eq!(app.recorded(), 0);
}

/// A CHANGED host key (a different server answering) is refused.
#[test]
fn sftp_changed_host_key_is_refused() {
    let Some((_, rclone)) = sftp_gate() else {
        return;
    };
    let dir = tempfile::tempdir().expect("tempdir");
    let keys = ssh_keys(dir.path());
    let server = sftp_server(&rclone, dir.path(), &keys.host, &keys.client, &[]);
    let known_hosts = dir.path().join("known_hosts");
    let pinned = format!(
        "[127.0.0.1]:{} {}\n",
        server.port,
        public_key(&keys.other_host)
    );
    std::fs::write(&known_hosts, &pinned).expect("known_hosts");
    let app = App::new(&sftp_storage(server.port, &keys.client, &known_hosts), 1);

    let outcome = app.run(&["backup", "run"], &[]);
    assert!(!outcome.success);
    assert!(
        diagnosed(&outcome.text, "SFTP host key verification failed"),
        "{}",
        outcome.text
    );
    assert_eq!(std::fs::read_to_string(&known_hosts).expect("read"), pinned);
    assert_eq!(app.recorded(), 0);
}

/// The server rejects the client key: an authentication diagnosis.
#[test]
fn sftp_rejected_key_is_an_authentication_failure() {
    let Some((_, rclone)) = sftp_gate() else {
        return;
    };
    let dir = tempfile::tempdir().expect("tempdir");
    let keys = ssh_keys(dir.path());
    // The server authorizes a different key than the one configured.
    let server = sftp_server(&rclone, dir.path(), &keys.host, &keys.other_host, &[]);
    let known_hosts = dir.path().join("known_hosts");
    std::fs::write(
        &known_hosts,
        format!("[127.0.0.1]:{} {}\n", server.port, public_key(&keys.host)),
    )
    .expect("known_hosts");
    let app = App::new(&sftp_storage(server.port, &keys.client, &known_hosts), 1);

    let outcome = app.run(&["backup", "run"], &[]);
    assert!(!outcome.success);
    assert!(
        diagnosed(&outcome.text, "SFTP authentication failed"),
        "{}",
        outcome.text
    );
    assert_eq!(app.recorded(), 0);
}

/// The server refuses writes: the backup fails and nothing is recorded.
#[test]
fn sftp_write_refused_records_nothing() {
    let Some((_, rclone)) = sftp_gate() else {
        return;
    };
    let dir = tempfile::tempdir().expect("tempdir");
    let keys = ssh_keys(dir.path());
    let server = sftp_server(
        &rclone,
        dir.path(),
        &keys.host,
        &keys.client,
        &["--read-only"],
    );
    let known_hosts = dir.path().join("known_hosts");
    std::fs::write(
        &known_hosts,
        format!("[127.0.0.1]:{} {}\n", server.port, public_key(&keys.host)),
    )
    .expect("known_hosts");
    let app = App::new(&sftp_storage(server.port, &keys.client, &known_hosts), 1);

    let outcome = app.run(&["backup", "run"], &[]);
    assert!(!outcome.success, "{}", outcome.text);
    assert_eq!(app.recorded(), 0);
}

/// A server that accepts TCP but never sends the SSH banner: the
/// ConnectTimeout Vaultline passes (30 s) ends the attempt — without it the
/// run would hang.
#[test]
fn sftp_stalled_server_times_out() {
    let Some(_) = sftp_gate() else {
        return;
    };
    let dir = tempfile::tempdir().expect("tempdir");
    let keys = ssh_keys(dir.path());
    let known_hosts = dir.path().join("known_hosts");
    std::fs::write(&known_hosts, "").expect("known_hosts");
    let app = App::new(
        &sftp_storage(silent_server(), &keys.client, &known_hosts),
        1,
    );

    let started = Instant::now();
    let outcome = app.run(&["backup", "run"], &[]);
    assert!(!outcome.success);
    assert!(
        started.elapsed() < Duration::from_secs(120),
        "took {:?}",
        started.elapsed()
    );
    assert_eq!(app.recorded(), 0);
}
