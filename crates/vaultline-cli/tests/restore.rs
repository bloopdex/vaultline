//! Restore & verification integration tests: the sandbox-then-promote
//! executor, the no-overwrite contract, verification L3/L4/L5, and the
//! disaster-recovery end-to-end (L6 shape). Each test skips with a note
//! when its requirements (restic, sqlite3, Docker) are absent.

mod support;
use support::skip;

use std::io::Read;
use std::io::Write;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;

use predicates::prelude::*;

fn vaultline() -> assert_cmd::Command {
    assert_cmd::Command::cargo_bin("vaultline").expect("binary built by cargo")
}

fn restic_bin() -> Option<PathBuf> {
    if let Some(bin) = std::env::var_os("VAULTLINE_RESTIC_BIN") {
        let path = PathBuf::from(bin);
        return path.is_file().then_some(path);
    }
    let output = Command::new("restic").arg("version").output().ok()?;
    output.status.success().then(|| PathBuf::from("restic"))
}

fn sqlite3_bin() -> Option<PathBuf> {
    if let Some(bin) = std::env::var_os("VAULTLINE_SQLITE3") {
        let path = PathBuf::from(bin);
        return path.is_file().then_some(path);
    }
    let output = Command::new("sqlite3").arg("--version").output().ok()?;
    output.status.success().then(|| PathBuf::from("sqlite3"))
}

fn docker_available() -> Option<()> {
    let output = Command::new("docker").arg("info").output().ok()?;
    output.status.success().then_some(())
}

fn sqlite3(args: &[&str]) -> std::process::Output {
    let bin = sqlite3_bin().expect("sqlite3 present (test is gated)");
    Command::new(bin).args(args).output().expect("sqlite3 runs")
}

fn yaml_path(p: &Path) -> String {
    p.display().to_string().replace('\\', "/")
}

/// A fixture with a files source, a SQLite database, and a full restore
/// procedure. The target directory is a sibling of the live data.
struct Fixture {
    _dir: tempfile::TempDir,
    config: PathBuf,
    uploads: PathBuf,
    db_path: PathBuf,
    restore_target: PathBuf,
    repo: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let uploads = dir.path().join("uploads");
        std::fs::create_dir_all(&uploads).expect("uploads dir");
        std::fs::write(uploads.join("hello.txt"), "hello world").expect("file");
        std::fs::create_dir_all(uploads.join("nested")).expect("nested dir");
        std::fs::write(uploads.join("nested/data.txt"), "nested data").expect("nested file");
        let db_path = dir.path().join("app.sqlite");
        let create = sqlite3(&[
            db_path.to_str().expect("utf8"),
            "CREATE TABLE t(x INTEGER); INSERT INTO t VALUES (1),(2),(3);",
        ]);
        assert!(create.status.success(), "sqlite3 create failed");
        let repo_parent = dir.path().join("repos");
        let restore_target = dir.path().join("restored");
        let config = dir.path().join("vaultline.yml");
        // `restore` is the LAST key: the tests below extend the fixture by
        // appending to the steps sequence at the end of the file.
        let contents = format!(
            r#"
application:
  name: thornwa
  sources:
    files:
      - name: uploads
        paths: ["{uploads}"]
  databases:
    - name: appdb
      kind: sqlite
      path: "{db}"
      consistency:
        logical:
          format: sql
  storage:
    kind: local
    path: "{repo_parent}"
    password_env: VAULTLINE_TEST_PASSWORD
  retention:
    keep_last: 14
  verification:
    level: 2
  restore:
    steps:
      - restore_files: {{ source: uploads, target: "{restore_target}/uploads" }}
      - restore_database: {{ database: appdb, target_database: "{restore_target}/restored.db" }}
"#,
            uploads = yaml_path(&uploads),
            db = yaml_path(&db_path),
            repo_parent = yaml_path(&repo_parent),
            restore_target = yaml_path(&restore_target),
        );
        std::fs::write(&config, contents).expect("config");
        Self {
            _dir: dir,
            config,
            uploads,
            db_path,
            restore_target,
            repo: repo_parent.join("thornwa"),
        }
    }

    fn state_dir(&self) -> PathBuf {
        self._dir.path().join("state")
    }

    fn backup(&self) {
        vaultline()
            .args(["backup", "run", "--config"])
            .arg(&self.config)
            .env("VAULTLINE_TEST_PASSWORD", "test-password")
            .env("VAULTLINE_STATE_DIR", self.state_dir())
            .assert()
            .success();
    }
}

/// The core scenario: restore executes the procedure into the target —
/// files promoted, the SQLite database restored and checkable — and
/// `--dry-run` plans without writing anything.
#[test]
fn restore_executes_the_procedure_sandbox_then_promote() {
    if restic_bin().is_none() || sqlite3_bin().is_none() {
        skip("restic or sqlite3 not available");
        return;
    }
    let fixture = Fixture::new();
    fixture.backup();

    // Dry run first: nothing may be written.
    vaultline()
        .args(["restore", "latest", "--config"])
        .arg(&fixture.config)
        .arg("--target")
        .arg(&fixture.restore_target)
        .arg("--dry-run")
        .env("VAULTLINE_TEST_PASSWORD", "test-password")
        .env("VAULTLINE_STATE_DIR", fixture.state_dir())
        .assert()
        .success()
        .stdout(predicate::str::contains("restore_files"))
        .stdout(predicate::str::contains("restore_database"));
    assert!(!fixture.restore_target.exists(), "--dry-run must not write");

    vaultline()
        .args(["restore", "latest", "--config"])
        .arg(&fixture.config)
        .arg("--target")
        .arg(&fixture.restore_target)
        .env("VAULTLINE_TEST_PASSWORD", "test-password")
        .env("VAULTLINE_STATE_DIR", fixture.state_dir())
        .assert()
        .success()
        .stdout(predicate::str::contains("restore complete"));

    // Files promoted: content identical, nested directories included.
    assert_eq!(
        std::fs::read_to_string(fixture.restore_target.join("uploads/hello.txt")).expect("file"),
        "hello world"
    );
    assert_eq!(
        std::fs::read_to_string(fixture.restore_target.join("uploads/nested/data.txt"))
            .expect("nested"),
        "nested data"
    );

    // Database restored and checkable (the restore-side semantic check).
    let check = sqlite3(&[
        fixture
            .restore_target
            .join("restored.db")
            .to_str()
            .expect("utf8"),
        "PRAGMA integrity_check; SELECT COUNT(*) FROM t;",
    ]);
    let out = String::from_utf8_lossy(&check.stdout);
    assert!(out.contains("ok"), "{out}");
    assert!(out.contains('3'), "{out}");
}

/// The promotion contract: an existing file at the destination is an
/// error naming the file — never a silent overwrite. Since 3.0 the plan
/// finds the collision first, so nothing at all is promoted.
#[test]
fn restore_refuses_to_overwrite_existing_files() {
    if restic_bin().is_none() || sqlite3_bin().is_none() {
        skip("restic or sqlite3 not available");
        return;
    }
    let fixture = Fixture::new();
    fixture.backup();
    std::fs::create_dir_all(fixture.restore_target.join("uploads")).expect("dir");
    std::fs::write(
        fixture.restore_target.join("uploads/hello.txt"),
        "DO NOT TOUCH",
    )
    .expect("existing file");

    vaultline()
        .args(["restore", "latest", "--config"])
        .arg(&fixture.config)
        .arg("--target")
        .arg(&fixture.restore_target)
        .env("VAULTLINE_TEST_PASSWORD", "test-password")
        .env("VAULTLINE_STATE_DIR", fixture.state_dir())
        .assert()
        .code(1)
        .stderr(predicate::str::contains("refusing to overwrite"))
        .stderr(predicate::str::contains("hello.txt"))
        .stderr(predicate::str::contains("nothing was restored"));

    assert_eq!(
        std::fs::read_to_string(fixture.restore_target.join("uploads/hello.txt")).expect("file"),
        "DO NOT TOUCH",
        "the existing file must be untouched"
    );
    assert!(
        !fixture.restore_target.join("uploads/nested").exists(),
        "no other file was promoted either"
    );
}

/// Cross-platform restore (Phase 8): a declared production target in
/// Unix shape translates through the configuration's path map into this
/// host's layout, the dry-run plan shows the mapping explicitly, and
/// the files land at the mapped location.
#[test]
fn cross_platform_restore_lands_at_the_mapped_target() {
    if restic_bin().is_none() || sqlite3_bin().is_none() {
        skip("restic or sqlite3 not available");
        return;
    }
    let fixture = Fixture::new();
    fixture.backup();
    let mapped_root = fixture._dir.path().join("mapped");
    let extra = format!(
        r#"
      - restore_files: {{ source: uploads, target: /srv/app/uploads }}
    path_map:
      - from: /srv
        to: {mapped}
"#,
        mapped = yaml_path(&mapped_root),
    );
    let contents = std::fs::read_to_string(&fixture.config).expect("config") + &extra;
    std::fs::write(&fixture.config, contents).expect("config");

    // The dry-run plan shows the mapping explicitly.
    vaultline()
        .args(["restore", "latest", "--config"])
        .arg(&fixture.config)
        .arg("--target")
        .arg(&fixture.restore_target)
        .arg("--dry-run")
        .env("VAULTLINE_TEST_PASSWORD", "test-password")
        .env("VAULTLINE_STATE_DIR", fixture.state_dir())
        .assert()
        .success()
        .stdout(predicate::str::contains("mapped from /srv/app/uploads"));

    vaultline()
        .args(["restore", "latest", "--config"])
        .arg(&fixture.config)
        .arg("--target")
        .arg(&fixture.restore_target)
        .env("VAULTLINE_TEST_PASSWORD", "test-password")
        .env("VAULTLINE_STATE_DIR", fixture.state_dir())
        .assert()
        .success();

    let landed = std::fs::read(mapped_root.join("app").join("uploads").join("hello.txt"))
        .expect("the mapped restore lands at the translated target");
    assert_eq!(landed, b"hello world");
}

/// A CLI `--path-map` entry overrides a configuration entry of equal
/// prefix length (ties go to the later entry — the CLI comes last).
#[test]
fn cli_path_map_overrides_the_configuration_on_a_tie() {
    if restic_bin().is_none() || sqlite3_bin().is_none() {
        skip("restic or sqlite3 not available");
        return;
    }
    let fixture = Fixture::new();
    fixture.backup();
    let from_config = fixture._dir.path().join("from-config");
    let from_cli = fixture._dir.path().join("from-cli");
    let extra = format!(
        r#"
      - restore_files: {{ source: uploads, target: /srv/app/uploads }}
    path_map:
      - from: /srv
        to: {from_config}
"#,
        from_config = yaml_path(&from_config),
    );
    let contents = std::fs::read_to_string(&fixture.config).expect("config") + &extra;
    std::fs::write(&fixture.config, contents).expect("config");

    let cli_entry = format!("/srv={}", yaml_path(&from_cli));
    vaultline()
        .args(["restore", "latest", "--config"])
        .arg(&fixture.config)
        .arg("--target")
        .arg(&fixture.restore_target)
        .arg("--path-map")
        .arg(&cli_entry)
        .env("VAULTLINE_TEST_PASSWORD", "test-password")
        .env("VAULTLINE_STATE_DIR", fixture.state_dir())
        .assert()
        .success();

    let landed = std::fs::read(from_cli.join("app").join("uploads").join("hello.txt"))
        .expect("the CLI entry wins the tie");
    assert_eq!(landed, b"hello world");
    assert!(
        !from_config
            .join("app")
            .join("uploads")
            .join("hello.txt")
            .exists(),
        "the configuration entry lost the tie"
    );
}

/// The defining disaster test (L6 shape): backup → destroy the data →
/// restore → the application's data exists again and the database is
/// intact.
#[test]
fn disaster_recovery_end_to_end() {
    if restic_bin().is_none() || sqlite3_bin().is_none() {
        skip("restic or sqlite3 not available");
        return;
    }
    let fixture = Fixture::new();
    fixture.backup();

    // Destroy.
    std::fs::remove_dir_all(&fixture.uploads).expect("destroy uploads");
    std::fs::remove_file(&fixture.db_path).expect("destroy database");
    assert!(!fixture.uploads.exists() && !fixture.db_path.exists());

    vaultline()
        .args(["restore", "latest", "--config"])
        .arg(&fixture.config)
        .arg("--target")
        .arg(&fixture.restore_target)
        .env("VAULTLINE_TEST_PASSWORD", "test-password")
        .env("VAULTLINE_STATE_DIR", fixture.state_dir())
        .assert()
        .success();

    assert!(fixture.restore_target.join("uploads/hello.txt").exists());
    let check = sqlite3(&[
        fixture
            .restore_target
            .join("restored.db")
            .to_str()
            .expect("utf8"),
        "PRAGMA integrity_check; SELECT COUNT(*) FROM t;",
    ]);
    let out = String::from_utf8_lossy(&check.stdout);
    assert!(out.contains("ok") && out.contains('3'), "{out}");
}

// -- The self-describing repository (D-1, DECISIONS §2) --------------------

/// Run restic directly against the fixture repository.
fn restic_raw(fixture: &Fixture, password: &str, args: &[&str]) -> std::process::Output {
    Command::new(restic_bin().expect("gated"))
        .arg("-r")
        .arg(&fixture.repo)
        .args(args)
        .env("RESTIC_PASSWORD", password)
        .env_remove("RESTIC_PASSWORD_FILE")
        .env_remove("RESTIC_PASSWORD_COMMAND")
        .output()
        .expect("restic runs")
}

fn engine_snapshot_count(fixture: &Fixture, password: &str) -> usize {
    let out = restic_raw(fixture, password, &["snapshots", "--json"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice::<serde_json::Value>(&out.stdout)
        .expect("snapshots json")
        .as_array()
        .expect("array")
        .len()
}

fn rebuild(fixture: &Fixture, password: &str) -> (Option<i32>, serde_json::Value) {
    let out = vaultline()
        .args(["state", "rebuild", "--json", "--config"])
        .arg(&fixture.config)
        .env("VAULTLINE_TEST_PASSWORD", password)
        .env("VAULTLINE_STATE_DIR", fixture.state_dir())
        .output()
        .expect("run");
    let doc = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!(
            "one JSON document ({e}): {}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )
    });
    (out.status.code(), doc)
}

/// The disaster-recovery test (Phase 2 acceptance): back up, lose the
/// data AND the host state, rebuild the state from the repository alone,
/// then run the procedure restore.
#[test]
fn disaster_recovery_from_the_repository_alone() {
    if restic_bin().is_none() || sqlite3_bin().is_none() {
        skip("restic or sqlite3 not available");
        return;
    }
    let fixture = Fixture::new();
    fixture.backup();

    std::fs::remove_dir_all(&fixture.uploads).expect("destroy uploads");
    std::fs::remove_file(&fixture.db_path).expect("destroy database");
    std::fs::remove_dir_all(fixture.state_dir()).expect("destroy the host state");

    let (code, doc) = rebuild(&fixture, "test-password");
    assert_eq!(code, Some(0), "{doc}");
    assert_eq!(doc["schema"], "vaultline.state-rebuild/1");
    assert_eq!(doc["restored"].as_array().map(Vec::len), Some(1), "{doc}");
    assert_eq!(doc["problems"].as_array().map(Vec::len), Some(0), "{doc}");

    vaultline()
        .args(["restore", "latest", "--config"])
        .arg(&fixture.config)
        .arg("--target")
        .arg(&fixture.restore_target)
        .env("VAULTLINE_TEST_PASSWORD", "test-password")
        .env("VAULTLINE_STATE_DIR", fixture.state_dir())
        .assert()
        .success();
    assert_eq!(
        std::fs::read_to_string(fixture.restore_target.join("uploads/nested/data.txt"))
            .expect("restored file"),
        "nested data"
    );
    let check = sqlite3(&[
        fixture
            .restore_target
            .join("restored.db")
            .to_str()
            .expect("utf8"),
        "PRAGMA integrity_check; SELECT COUNT(*) FROM t;",
    ]);
    let out = String::from_utf8_lossy(&check.stdout);
    assert!(out.contains("ok") && out.contains('3'), "{out}");

    // A second rebuild finds nothing new and changes nothing.
    let (code, doc) = rebuild(&fixture, "test-password");
    assert_eq!(code, Some(0), "{doc}");
    assert_eq!(doc["restored"].as_array().map(Vec::len), Some(0), "{doc}");
    assert_eq!(doc["already_known"], 1, "{doc}");
}

/// Orphaned, unsupported and corrupt manifests are reported with exit 3,
/// the good snapshots are still rebuilt, and nothing is ever deleted.
#[test]
fn rebuild_reports_bad_manifests_and_deletes_nothing() {
    if restic_bin().is_none() || sqlite3_bin().is_none() {
        skip("restic or sqlite3 not available");
        return;
    }
    let fixture = Fixture::new();
    fixture.backup();
    let foreign = tempfile::tempdir().expect("tempdir");
    std::fs::write(foreign.path().join("x.txt"), "x").expect("file");
    let foreign_path = foreign.path().to_str().expect("utf8");
    // Tagged as Vaultline's, with no manifest at all.
    let out = restic_raw(
        &fixture,
        "test-password",
        &[
            "backup",
            "--tag",
            "vaultline",
            "--tag",
            "vl-app=thornwa",
            "--tag",
            "vl-id=thornwa-1-00000001",
            foreign_path,
        ],
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    // A manifest from a newer schema, found by the listing fallback.
    std::fs::create_dir_all(foreign.path().join(".vaultline")).expect("dir");
    std::fs::write(
        foreign.path().join(".vaultline/manifest.json"),
        r#"{"schema":"vaultline.manifest/9"}"#,
    )
    .expect("manifest");
    let out = restic_raw(
        &fixture,
        "test-password",
        &[
            "backup",
            "--tag",
            "vaultline",
            "--tag",
            "vl-app=thornwa",
            "--tag",
            "vl-id=thornwa-2-00000002",
            foreign_path,
        ],
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    // A manifest that contradicts its tags.
    std::fs::write(
        foreign.path().join(".vaultline/manifest.json"),
        r#"{"schema":"vaultline.manifest/1","id":"thornwa-3-00000003"}"#,
    )
    .expect("manifest");
    let out = restic_raw(
        &fixture,
        "test-password",
        &[
            "backup",
            "--tag",
            "vaultline",
            "--tag",
            "vl-app=thornwa",
            "--tag",
            "vl-id=thornwa-3-00000003",
            foreign_path,
        ],
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let before = engine_snapshot_count(&fixture, "test-password");

    std::fs::remove_dir_all(fixture.state_dir()).expect("destroy the host state");
    let (code, doc) = rebuild(&fixture, "test-password");
    assert_eq!(code, Some(3), "{doc}");
    assert_eq!(doc["category"], "partial", "{doc}");
    assert_eq!(doc["restored"].as_array().map(Vec::len), Some(1), "{doc}");
    let states: Vec<&str> = doc["problems"]
        .as_array()
        .expect("problems")
        .iter()
        .filter_map(|p| p["state"].as_str())
        .collect();
    let mut sorted = states.clone();
    sorted.sort_unstable();
    assert_eq!(sorted, ["corrupt", "orphaned", "unsupported"], "{doc}");
    assert_eq!(
        engine_snapshot_count(&fixture, "test-password"),
        before,
        "nothing deleted"
    );
}

/// A run that made its snapshot but crashed before recording it is
/// adopted by the next backup (crash safety, DECISIONS §2).
#[test]
fn the_next_backup_adopts_an_unrecorded_snapshot() {
    if restic_bin().is_none() || sqlite3_bin().is_none() {
        skip("restic or sqlite3 not available");
        return;
    }
    let fixture = Fixture::new();
    fixture.backup();
    // Simulate the crash window: the snapshot exists, the state lost it.
    let state_path = fixture.state_dir().join("state.json");
    let mut state: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&state_path).expect("state")).expect("json");
    let lost = state["applications"]["thornwa"]["snapshots"][0]["id"].clone();
    state["applications"]["thornwa"]["snapshots"] = serde_json::json!([]);
    std::fs::write(&state_path, state.to_string()).expect("write state");

    fixture.backup();
    let state: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&state_path).expect("state")).expect("json");
    let ids: Vec<&serde_json::Value> = state["applications"]["thornwa"]["snapshots"]
        .as_array()
        .expect("snapshots")
        .iter()
        .map(|s| &s["id"])
        .collect();
    assert_eq!(ids.len(), 2, "{state}");
    assert_eq!(
        ids[0], &lost,
        "the adopted snapshot comes first (time order)"
    );
}

/// The manifest is redacted (DECISIONS §6.1, §12.12): a hostile password
/// appears in no form in the manifest bytes or in the state.
#[test]
fn the_manifest_never_holds_a_secret() {
    if restic_bin().is_none() || sqlite3_bin().is_none() {
        skip("restic or sqlite3 not available");
        return;
    }
    let fixture = Fixture::new();
    let secret = r#"p@ss"w%rd \x:9"#;
    let out = vaultline()
        .args(["backup", "run", "--json", "--config"])
        .arg(&fixture.config)
        .env("VAULTLINE_TEST_PASSWORD", secret)
        .env("VAULTLINE_STATE_DIR", fixture.state_dir())
        .output()
        .expect("run");
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).expect("json");
    assert_eq!(doc["manifest"]["verified"], true, "{doc}");
    let path = doc["manifest"]["path"].as_str().expect("manifest path");
    let engine = doc["engine_snapshot"]["snapshot_id"]
        .as_str()
        .expect("engine id");
    let dumped = restic_raw(&fixture, secret, &["dump", engine, path]);
    assert!(
        dumped.status.success(),
        "{}",
        String::from_utf8_lossy(&dumped.stderr)
    );
    let manifest = String::from_utf8_lossy(&dumped.stdout).to_string();
    assert!(manifest.contains("vaultline.manifest/1"), "{manifest}");
    let state = std::fs::read_to_string(fixture.state_dir().join("state.json")).expect("state");
    let json_escaped = serde_json::to_string(secret).expect("escape");
    let json_escaped = json_escaped.trim_matches('"');
    let percent: String = secret
        .bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect();
    for haystack in [
        &manifest,
        &state,
        &String::from_utf8_lossy(&out.stdout).to_string(),
        &String::from_utf8_lossy(&out.stderr).to_string(),
    ] {
        for form in [secret, json_escaped, percent.as_str()] {
            assert!(!haystack.contains(form), "secret form {form:?} leaked");
        }
    }
}

/// A WaitHealthy step polls the endpoint and the restore completes only
/// when it answers.
#[test]
fn restore_polls_the_health_endpoint() {
    if restic_bin().is_none() || sqlite3_bin().is_none() {
        skip("restic or sqlite3 not available");
        return;
    }
    let fixture = Fixture::new();
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    // The server thread is deliberately NOT joined: `incoming()` blocks
    // between connections, so a join would never return. The test
    // process's exit terminates the thread.
    let _server = thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut buf = [0u8; 512];
            let _ = stream.read(&mut buf);
            let _ = stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok");
        }
    });

    let contents = std::fs::read_to_string(&fixture.config).expect("config")
        + &format!("      - wait_healthy: {{ url: \"http://127.0.0.1:{port}/health\" }}\n");
    std::fs::write(&fixture.config, contents).expect("config");
    fixture.backup();

    vaultline()
        .args(["restore", "latest", "--config"])
        .arg(&fixture.config)
        .arg("--target")
        .arg(&fixture.restore_target)
        .env("VAULTLINE_TEST_PASSWORD", "test-password")
        .env("VAULTLINE_STATE_DIR", fixture.state_dir())
        .assert()
        .success()
        .stderr(predicate::str::contains("healthy"));

    // (server thread dies with the process)
}

/// Verification: L3 (the engine still holds the snapshot) + L4 (content
/// comparison against the live files), and the reached level is recorded
/// durably in the state.
#[test]
fn verify_reaches_l4_and_records_it() {
    if restic_bin().is_none() || sqlite3_bin().is_none() {
        skip("restic or sqlite3 not available");
        return;
    }
    let fixture = Fixture::new();
    // Policy level 4.
    let contents = std::fs::read_to_string(&fixture.config)
        .expect("config")
        .replace("level: 2", "level: 4");
    std::fs::write(&fixture.config, contents).expect("config");
    fixture.backup();

    vaultline()
        .args(["backup", "verify", "latest", "--config"])
        .arg(&fixture.config)
        .env("VAULTLINE_TEST_PASSWORD", "test-password")
        .env("VAULTLINE_STATE_DIR", fixture.state_dir())
        .assert()
        .success()
        .stdout(predicate::str::contains("reached L4"));

    let state: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(fixture.state_dir().join("state.json")).expect("state file"),
    )
    .expect("state parses");
    let snapshot = &state["applications"]["thornwa"]["snapshots"][0];
    assert_eq!(snapshot["integrity"]["highest_verified_level"], "L4");
    assert!(snapshot["integrity"]["verified_at"].is_string());

    // Tamper with a live file → L4 must fail with a mismatch.
    std::fs::write(fixture.uploads.join("hello.txt"), "tampered").expect("tamper");
    vaultline()
        .args(["backup", "verify", "latest", "--config"])
        .arg(&fixture.config)
        .env("VAULTLINE_TEST_PASSWORD", "test-password")
        .env("VAULTLINE_STATE_DIR", fixture.state_dir())
        .assert()
        .code(4) // 3.0 exit-code contract (DECISIONS §4)
        .stderr(predicate::str::contains("FAILED at L4"));
}

/// The restore-side check verifies the RESTORED copy, not the live
/// definition path (the 1.0-finalization finding): after corrupting the
/// live database file, `restore --verify` still passes because the
/// restored file is what integrity_check examines.
#[test]
fn restore_verify_checks_the_restored_sqlite_copy() {
    if restic_bin().is_none() || sqlite3_bin().is_none() {
        skip("restic or sqlite3 not available");
        return;
    }
    let fixture = Fixture::new();
    fixture.backup();

    // Corrupt the LIVE database file.
    std::fs::write(&fixture.db_path, b"not a sqlite database").expect("corrupt the live db");

    vaultline()
        .args(["restore", "latest", "--config"])
        .arg(&fixture.config)
        .arg("--target")
        .arg(&fixture.restore_target)
        .arg("--verify")
        .env("VAULTLINE_TEST_PASSWORD", "test-password")
        .env("VAULTLINE_STATE_DIR", fixture.state_dir())
        .assert()
        .success()
        .stdout(predicate::str::contains("integrity_check ok"));

    // The restored copy itself is a healthy database.
    let check = sqlite3(&[
        fixture
            .restore_target
            .join("restored.db")
            .to_str()
            .expect("utf8"),
        "PRAGMA integrity_check;",
    ]);
    assert!(
        check.status.success(),
        "the restored copy passes integrity_check"
    );
}

/// Verification L5: the SQLite dump is restored to scratch and passes
/// integrity_check — the backup is proven restorable, not just created.
#[test]
fn verify_reaches_l5_for_sqlite() {
    if restic_bin().is_none() || sqlite3_bin().is_none() {
        skip("restic or sqlite3 not available");
        return;
    }
    let fixture = Fixture::new();
    let contents = std::fs::read_to_string(&fixture.config)
        .expect("config")
        .replace("level: 2", "level: 5");
    std::fs::write(&fixture.config, contents).expect("config");
    fixture.backup();

    vaultline()
        .args(["backup", "verify", "latest", "--config"])
        .arg(&fixture.config)
        .env("VAULTLINE_TEST_PASSWORD", "test-password")
        .env("VAULTLINE_STATE_DIR", fixture.state_dir())
        .assert()
        .success()
        .stdout(predicate::str::contains("reached L5"))
        .stdout(predicate::str::contains("integrity_check ok"));
}

/// inspect shows the snapshot record.
#[test]
fn inspect_shows_the_snapshot_record() {
    if restic_bin().is_none() || sqlite3_bin().is_none() {
        skip("restic or sqlite3 not available");
        return;
    }
    let fixture = Fixture::new();
    fixture.backup();
    let output = vaultline()
        .args(["backup", "inspect", "latest", "--config"])
        .arg(&fixture.config)
        .env("VAULTLINE_STATE_DIR", fixture.state_dir())
        .output()
        .expect("inspect runs");
    assert!(output.status.success());
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).expect("valid JSON");
    assert!(value["id"].as_str().unwrap().starts_with("thornwa-"));
    assert_eq!(value["application"], "thornwa");
}

/// The PostgreSQL server image for the round trip, matched to the client's
/// major version. pg_dump 17+ writes `SET transaction_timeout = 0` into
/// every archive, and servers up to 16 reject it, so pg_restore exits
/// non-zero (PostgreSQL's guidance: restore with a matching client). The
/// testcontainers default, 11-alpine, broke the round trip once the runner
/// moved to client 18. On Windows the client is the postgres:16 shim.
fn postgres_server_tag() -> String {
    if cfg!(windows) {
        return "16-alpine".to_string();
    }
    let pg_dump = std::env::var_os("VAULTLINE_PGDUMP").unwrap_or_else(|| "pg_dump".into());
    let output = Command::new(pg_dump)
        .arg("--version")
        .output()
        .expect("pg_dump --version");
    // "pg_dump (PostgreSQL) 18.1 (Ubuntu 18.1-1)" -> "18"
    let text = String::from_utf8_lossy(&output.stdout);
    let major = text
        .split_whitespace()
        .nth(2)
        .and_then(|version| version.split('.').next())
        .filter(|major| major.parse::<u32>().is_ok())
        .unwrap_or_else(|| panic!("unexpected pg_dump --version output: {text}"));
    format!("{major}-alpine")
}

/// PostgreSQL round trip (container-gated): dump → pg_restore into a
/// second database → the restored rows are queryable. This is the L5
/// rehearsal for server engines, executed through the restore command.
#[test]
#[ignore = "requires Docker: run with `cargo test -- --include-ignored` (docs/testing.md)"]
fn postgresql_restore_round_trip() {
    if restic_bin().is_none() || docker_available().is_none() {
        skip("restic or Docker not available (container-gated)");
        return;
    }
    use testcontainers::runners::SyncRunner as _;

    let fixture = Fixture::new();
    // A clean config: the files source only, a postgresql database, and a
    // restore procedure targeting a second database on the same server.
    let base = format!(
        r#"
application:
  name: thornwa
  sources:
    files:
      - name: uploads
        paths: ["{uploads}"]
  storage:
    kind: local
    path: "{repo_parent}"
    password_env: VAULTLINE_TEST_PASSWORD
  retention:
    keep_last: 14
  verification:
    level: 2
  restore:
    steps:
      - restore_files: {{ source: uploads, target: "{restore_target}/uploads" }}
      - restore_database: {{ database: main, target_database: test2 }}
"#,
        uploads = yaml_path(&fixture.uploads),
        repo_parent = yaml_path(fixture.repo.parent().expect("repo parent")),
        restore_target = yaml_path(&fixture.restore_target),
    );

    use testcontainers::ImageExt as _;
    let postgres =
        testcontainers_modules::postgres::Postgres::default().with_tag(postgres_server_tag());
    let node = postgres.start().expect("start postgres");
    let port = node.get_host_port_ipv4(5432).expect("mapped port");

    // The target database for pg_restore.
    let create_db = Command::new("docker")
        .args([
            "exec",
            node.id(),
            "psql",
            "-U",
            "postgres",
            "-c",
            "CREATE DATABASE test2;",
        ])
        .output()
        .expect("docker exec");
    assert!(create_db.status.success(), "create test2 failed");

    // Seed the source database.
    let seed = Command::new("docker")
        .args([
            "exec",
            node.id(),
            "psql",
            "-U",
            "postgres",
            "-d",
            "postgres",
            "-c",
            "CREATE TABLE t(x INTEGER); INSERT INTO t VALUES (1),(2),(3);",
        ])
        .output()
        .expect("docker exec");
    assert!(
        seed.status.success(),
        "{:?}",
        String::from_utf8_lossy(&seed.stderr)
    );

    let db_url = if cfg!(windows) {
        format!("postgresql://postgres:postgres@host.docker.internal:{port}/postgres")
    } else {
        // 127.0.0.1, never localhost: on the hosted runner localhost
        // resolves to ::1 first (pg) and the mysql client maps the
        // name to the unix socket — both miss the container's
        // published TCP port (first-hosted-run finding).
        format!("postgresql://postgres:postgres@127.0.0.1:{port}/postgres")
    };
    let contents = format!(
        "{base}\n  databases:\n    - name: main\n      kind: postgresql\n      url_env: TEST_DATABASE_URL\n      consistency:\n        logical:\n          format: custom\n",
    );
    std::fs::write(&fixture.config, contents).expect("config");

    let shim = |name: &str, tool: &str| -> PathBuf {
        let path = fixture._dir.path().join(name);
        std::fs::write(
            &path,
            format!(
                "@echo off\r\nfor /f \"usebackq delims=\" %%a in (`powershell -NoProfile -Command \"(Get-Content -Raw $env:PGPASSFILE).Trim().Split(':')[4]\"`) do set PGPASSWORD=%%a\r\ndocker run --rm -i -e PGPASSWORD=%PGPASSWORD% postgres:16 {tool} %*\r\n"
            ),
        )
        .expect("shim");
        path
    };

    let mut backup_cmd = vaultline();
    backup_cmd
        .args(["backup", "run", "--config"])
        .arg(&fixture.config)
        .env("VAULTLINE_TEST_PASSWORD", "test-password")
        .env("VAULTLINE_STATE_DIR", fixture.state_dir())
        .env("TEST_DATABASE_URL", &db_url);
    if cfg!(windows) {
        backup_cmd.env("VAULTLINE_PGDUMP", shim("pgdump.cmd", "pg_dump"));
    }
    backup_cmd.assert().success();

    let mut restore_cmd = vaultline();
    restore_cmd
        .args(["restore", "latest", "--config"])
        .arg(&fixture.config)
        .arg("--target")
        .arg(&fixture.restore_target)
        .env("VAULTLINE_TEST_PASSWORD", "test-password")
        .env("VAULTLINE_STATE_DIR", fixture.state_dir())
        .env("TEST_DATABASE_URL", &db_url);
    if cfg!(windows) {
        restore_cmd.env("VAULTLINE_PGRESTORE", shim("pgrestore.cmd", "pg_restore"));
    }
    restore_cmd
        .assert()
        .success()
        .stdout(predicate::str::contains("restore complete"));

    // The restored rows are queryable in test2.
    let count = Command::new("docker")
        .args([
            "exec",
            node.id(),
            "psql",
            "-U",
            "postgres",
            "-d",
            "test2",
            "-tAc",
            "SELECT COUNT(*) FROM t;",
        ])
        .output()
        .expect("docker exec");
    let out = String::from_utf8_lossy(&count.stdout);
    assert!(count.status.success(), "{out}");
    assert!(out.trim() == "3", "restored row count: {out}");
}

/// MySQL round trip (container-gated): dump → mysql client restore into a
/// second database → the restored rows are queryable. The first MySQL
/// pressure — it also pinned the `--databases` capture bug (recorded in
/// database.rs): a dump carrying CREATE DATABASE/USE would override the
/// declared restore target.
#[test]
#[ignore = "requires Docker: run with `cargo test -- --include-ignored` (docs/testing.md)"]
fn mysql_restore_round_trip() {
    if restic_bin().is_none() || docker_available().is_none() {
        skip("restic or Docker not available (container-gated)");
        return;
    }
    use testcontainers::runners::SyncRunner as _;

    let fixture = Fixture::new();
    let base = format!(
        r#"
application:
  name: thornwa
  sources:
    files:
      - name: uploads
        paths: ["{uploads}"]
  storage:
    kind: local
    path: "{repo_parent}"
    password_env: VAULTLINE_TEST_PASSWORD
  retention:
    keep_last: 14
  verification:
    level: 2
  restore:
    steps:
      - restore_files: {{ source: uploads, target: "{restore_target}/uploads" }}
      - restore_database: {{ database: main, target_database: test2 }}
"#,
        uploads = yaml_path(&fixture.uploads),
        repo_parent = yaml_path(fixture.repo.parent().expect("repo parent")),
        restore_target = yaml_path(&fixture.restore_target),
    );

    let mysql = testcontainers_modules::mysql::Mysql::default();
    let node = mysql.start().expect("start mysql");
    let port = node.get_host_port_ipv4(3306).expect("mapped port");

    let exec = |args: &[&str]| -> std::process::Output {
        Command::new("docker")
            .arg("exec")
            .arg(node.id())
            .args(args)
            .output()
            .expect("docker exec runs")
    };

    // The module's root has no password and a default database `test`.
    let seed = exec(&[
        "mysql",
        "-uroot",
        "test",
        "-e",
        "CREATE TABLE t(x INT); INSERT INTO t VALUES (1),(2),(3);",
    ]);
    assert!(
        seed.status.success(),
        "{:?}",
        String::from_utf8_lossy(&seed.stderr)
    );

    let create_db = exec(&["mysql", "-uroot", "-e", "CREATE DATABASE test2;"]);
    assert!(
        create_db.status.success(),
        "{:?}",
        String::from_utf8_lossy(&create_db.stderr)
    );

    let db_url = if cfg!(windows) {
        format!("mysql://root@host.docker.internal:{port}/test")
    } else {
        format!("mysql://root@127.0.0.1:{port}/test")
    };
    let contents = format!(
        "{base}\n  databases:\n    - name: main\n      kind: mysql\n      url_env: TEST_DATABASE_URL\n      consistency:\n        logical:\n          format: sql\n",
    );
    std::fs::write(&fixture.config, contents).expect("config");

    // On Windows there is no host mysqldump/mysql client; the shims run the
    // real tools inside the mysql image, reaching the host-mapped port
    // through host.docker.internal (MYSQL_PWD forwards the password env;
    // the module's root has none).
    let shim = |name: &str, tool: &str| -> PathBuf {
        let path = fixture._dir.path().join(name);
        std::fs::write(
            &path,
            format!(
                "@echo off\r\ndocker run --rm -i -e MYSQL_PWD=%MYSQL_PWD% mysql:8.1 {tool} %*\r\n"
            ),
        )
        .expect("shim");
        path
    };

    let mut backup_cmd = vaultline();
    backup_cmd
        .args(["backup", "run", "--config"])
        .arg(&fixture.config)
        .env("VAULTLINE_TEST_PASSWORD", "test-password")
        .env("VAULTLINE_STATE_DIR", fixture.state_dir())
        .env("TEST_DATABASE_URL", &db_url);
    if cfg!(windows) {
        backup_cmd.env("VAULTLINE_MYSQLDUMP", shim("mysqldump.cmd", "mysqldump"));
    }
    backup_cmd.assert().success();

    let mut restore_cmd = vaultline();
    restore_cmd
        .args(["restore", "latest", "--config"])
        .arg(&fixture.config)
        .arg("--target")
        .arg(&fixture.restore_target)
        .env("VAULTLINE_TEST_PASSWORD", "test-password")
        .env("VAULTLINE_STATE_DIR", fixture.state_dir())
        .env("TEST_DATABASE_URL", &db_url);
    if cfg!(windows) {
        restore_cmd.env("VAULTLINE_MYSQL", shim("mysql.cmd", "mysql"));
    }
    restore_cmd
        .assert()
        .success()
        .stdout(predicate::str::contains("restore complete"));

    // The restored rows are queryable in test2 — and the SOURCE table is
    // untouched (the dump must not have recreated the source database).
    let count = exec(&[
        "mysql",
        "-uroot",
        "-N",
        "test2",
        "-e",
        "SELECT COUNT(*) FROM t;",
    ]);
    let out = String::from_utf8_lossy(&count.stdout);
    assert!(count.status.success(), "{out}");
    assert!(out.trim() == "3", "restored row count: {out}");

    let source_still = exec(&[
        "mysql",
        "-uroot",
        "-N",
        "test",
        "-e",
        "SELECT COUNT(*) FROM t;",
    ]);
    let out = String::from_utf8_lossy(&source_still.stdout);
    assert!(source_still.status.success(), "{out}");
    assert!(out.trim() == "3", "source rows untouched: {out}");
}

/// MariaDB round trip (container-gated): the same capture/restore path as
/// MySQL against the mariadb engine — closing the mysql/mariadb kind
/// pair (the Phase 7 candidate).
#[test]
#[ignore = "requires Docker: run with `cargo test -- --include-ignored` (docs/testing.md)"]
fn mariadb_restore_round_trip() {
    if restic_bin().is_none() || docker_available().is_none() {
        skip("restic or Docker not available (container-gated)");
        return;
    }
    use testcontainers::runners::SyncRunner as _;

    let fixture = Fixture::new();
    let base = format!(
        r#"
application:
  name: thornwa
  sources:
    files:
      - name: uploads
        paths: ["{uploads}"]
  storage:
    kind: local
    path: "{repo_parent}"
    password_env: VAULTLINE_TEST_PASSWORD
  retention:
    keep_last: 14
  verification:
    level: 2
  restore:
    steps:
      - restore_files: {{ source: uploads, target: "{restore_target}/uploads" }}
      - restore_database: {{ database: main, target_database: test2 }}
"#,
        uploads = yaml_path(&fixture.uploads),
        repo_parent = yaml_path(fixture.repo.parent().expect("repo parent")),
        restore_target = yaml_path(&fixture.restore_target),
    );

    let mariadb = testcontainers_modules::mariadb::Mariadb::default();
    let node = mariadb.start().expect("start mariadb");
    let port = node.get_host_port_ipv4(3306).expect("mapped port");

    let exec = |args: &[&str]| -> std::process::Output {
        Command::new("docker")
            .arg("exec")
            .arg(node.id())
            .args(args)
            .output()
            .expect("docker exec runs")
    };

    // The module's root has no password and a default database `test`.
    // The mariadb image ships the `mariadb` client (and `mysql` as its
    // alias); both accept the same flags.
    let seed = exec(&[
        "mariadb",
        "-uroot",
        "test",
        "-e",
        "CREATE TABLE t(x INT); INSERT INTO t VALUES (1),(2),(3);",
    ]);
    assert!(
        seed.status.success(),
        "{:?}",
        String::from_utf8_lossy(&seed.stderr)
    );

    let create_db = exec(&["mariadb", "-uroot", "-e", "CREATE DATABASE test2;"]);
    assert!(
        create_db.status.success(),
        "{:?}",
        String::from_utf8_lossy(&create_db.stderr)
    );

    let db_url = if cfg!(windows) {
        format!("mysql://root@host.docker.internal:{port}/test")
    } else {
        // The tools run INSIDE the server container (the exec shim
        // below), where localhost is the server itself and the port is
        // the server's OWN 3306 — the host-mapped port belongs to the
        // Windows shim's host-side connection (unlike the mysql round
        // trip, whose native host-side client needs 127.0.0.1).
        "mysql://root@localhost:3306/test".to_string()
    };
    let contents = format!(
        "{base}\n  databases:\n    - name: main\n      kind: mariadb\n      url_env: TEST_DATABASE_URL\n      consistency:\n        logical:\n          format: sql\n",
    );
    std::fs::write(&fixture.config, contents).expect("config");

    // The dump MUST come from the server's own tool: the first hosted
    // run showed the host-side MySQL-client mysqldump querying
    // information_schema.COLUMN_STATISTICS, which MariaDB does not have.
    // Windows shims docker-run the mariadb image; Unix shims docker-exec
    // the already-running server container (where the socket exists and
    // stdin flows through -i). The mariadb:11.3 image renamed its tools
    // (recorded: `mysqldump` is not found — the names are
    // `mariadb-dump` and `mariadb`).
    let shim = |name: &str, tool: &str| -> PathBuf {
        let path = fixture._dir.path().join(name);
        let script = if cfg!(windows) {
            format!(
                "@echo off\r\ndocker run --rm -i -e MYSQL_PWD=%MYSQL_PWD% mariadb:11.3 {tool} %*\r\n"
            )
        } else {
            format!(
                "#!/bin/sh\nexec docker exec -i {} {tool} \"$@\"\n",
                node.id()
            )
        };
        std::fs::write(&path, script).expect("shim");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
                .expect("chmod shim");
        }
        path
    };

    let mut backup_cmd = vaultline();
    backup_cmd
        .args(["backup", "run", "--config"])
        .arg(&fixture.config)
        .env("VAULTLINE_TEST_PASSWORD", "test-password")
        .env("VAULTLINE_STATE_DIR", fixture.state_dir())
        .env("TEST_DATABASE_URL", &db_url)
        .env(
            "VAULTLINE_MYSQLDUMP",
            shim(
                if cfg!(windows) {
                    "mysqldump.cmd"
                } else {
                    "mysqldump"
                },
                "mariadb-dump",
            ),
        );
    backup_cmd.assert().success();

    let mut restore_cmd = vaultline();
    restore_cmd
        .args(["restore", "latest", "--config"])
        .arg(&fixture.config)
        .arg("--target")
        .arg(&fixture.restore_target)
        .env("VAULTLINE_TEST_PASSWORD", "test-password")
        .env("VAULTLINE_STATE_DIR", fixture.state_dir())
        .env("TEST_DATABASE_URL", &db_url)
        .env(
            "VAULTLINE_MYSQL",
            shim(if cfg!(windows) { "mysql.cmd" } else { "mysql" }, "mariadb"),
        );
    restore_cmd
        .assert()
        .success()
        .stdout(predicate::str::contains("restore complete"));

    let count = exec(&[
        "mariadb",
        "-uroot",
        "-N",
        "test2",
        "-e",
        "SELECT COUNT(*) FROM t;",
    ]);
    let out = String::from_utf8_lossy(&count.stdout);
    assert!(count.status.success(), "{out}");
    assert!(out.trim() == "3", "restored row count: {out}");

    let source_still = exec(&[
        "mariadb",
        "-uroot",
        "-N",
        "test",
        "-e",
        "SELECT COUNT(*) FROM t;",
    ]);
    let out = String::from_utf8_lossy(&source_still.stdout);
    assert!(source_still.status.success(), "{out}");
    assert!(out.trim() == "3", "source rows untouched: {out}");
}

/// Unit-level contract tests live with the module; here the snapshot
/// selector contract is exercised end-to-end: unique prefixes work and
/// ambiguous ones fail.
#[test]
fn snapshot_selector_prefixes() {
    if restic_bin().is_none() || sqlite3_bin().is_none() {
        skip("restic or sqlite3 not available");
        return;
    }
    let fixture = Fixture::new();
    fixture.backup();
    fixture.backup();

    let state: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(fixture.state_dir().join("state.json")).expect("state file"),
    )
    .expect("state parses");
    let first_id = state["applications"]["thornwa"]["snapshots"][0]["id"]
        .as_str()
        .expect("id")
        .to_string();

    // A full id resolves; a unique prefix resolves; the shared prefix is
    // ambiguous.
    vaultline()
        .args(["backup", "inspect"])
        .arg(&first_id)
        .args(["--config"])
        .arg(&fixture.config)
        .env("VAULTLINE_STATE_DIR", fixture.state_dir())
        .assert()
        .success();
    // The id is `app-<timestamp>-<8 hex>`; the hex part begins at index
    // 19, so 20 chars are unique across snapshots taken in the same
    // second.
    let prefix: String = first_id.chars().take(20).collect();
    vaultline()
        .args(["backup", "inspect"])
        .arg(&prefix)
        .args(["--config"])
        .arg(&fixture.config)
        .env("VAULTLINE_STATE_DIR", fixture.state_dir())
        .assert()
        .success();
    vaultline()
        .args(["backup", "inspect"])
        .arg("thornwa-")
        .args(["--config"])
        .arg(&fixture.config)
        .env("VAULTLINE_STATE_DIR", fixture.state_dir())
        .assert()
        .code(1)
        .stderr(predicate::str::contains("ambiguous"));
}

/// A concurrent restore is refused by the same state lock as a backup:
/// a live holder's lock makes `restore` fail before any snapshot work
/// (no snapshot needed — the lock precedes selection).
#[test]
fn concurrent_restore_is_refused_by_the_lock() {
    if restic_bin().is_none() || sqlite3_bin().is_none() {
        skip("restic or sqlite3 not available");
        return;
    }
    let fixture = Fixture::new();
    fixture.backup();
    let mut holder = if cfg!(windows) {
        Command::new("cmd")
            .args(["/c", "ping -n 30 127.0.0.1 > nul"])
            .spawn()
            .expect("holder")
    } else {
        Command::new("sh")
            .args(["-c", "sleep 30"])
            .spawn()
            .expect("holder")
    };
    std::fs::create_dir_all(fixture.state_dir()).expect("state dir");
    std::fs::write(
        fixture.state_dir().join("lock"),
        format!("pid {}\n", holder.id()),
    )
    .expect("lock file");

    vaultline()
        .args(["restore", "latest", "--config"])
        .arg(&fixture.config)
        .env("VAULTLINE_TEST_PASSWORD", "test-password")
        .env("VAULTLINE_STATE_DIR", fixture.state_dir())
        .assert()
        .failure()
        .code(5) // 3.0 exit-code contract (DECISIONS §4)
        .stderr(predicate::str::contains("another vaultline process"));

    let _ = holder.kill();
    let _ = holder.wait();
}

/// A restore step that references a source the SNAPSHOT does not contain
/// (declared in the definition only after the snapshot was made) fails
/// at plan time with the snapshot's reconstructs list named.
#[test]
fn restore_step_referencing_an_uncaptured_source_is_named() {
    if restic_bin().is_none() || sqlite3_bin().is_none() {
        skip("restic or sqlite3 not available");
        return;
    }
    let fixture = Fixture::new();
    fixture.backup();

    // A second database + restore step declared AFTER the snapshot:
    // validation passes (the definition has it), the snapshot does not.
    let second_db = fixture._dir.path().join("appdb2.sqlite");
    let create = sqlite3(&[
        second_db.to_str().expect("utf8"),
        "CREATE TABLE t2(x INTEGER); INSERT INTO t2 VALUES (7);",
    ]);
    assert!(create.status.success(), "sqlite3 create failed");
    let mut config = std::fs::read_to_string(&fixture.config).expect("config");
    // The second database joins the existing `databases` sequence (which
    // sits just above the `storage` mapping); the restore step joins the
    // steps sequence at the end of the file.
    config = config.replace(
        "  storage:\n",
        &format!(
            "    - name: appdb2\n      kind: sqlite\n      path: \"{db}\"\n      consistency:\n        logical:\n          format: sql\n  storage:\n",
            db = yaml_path(&second_db),
        ),
    );
    config.push_str(&format!(
        "\n      - restore_database: {{ database: appdb2, target_database: \"{target}/restored2.db\" }}\n",
        target = yaml_path(&fixture.restore_target),
    ));
    std::fs::write(&fixture.config, config).expect("config");

    vaultline()
        .args(["restore", "latest", "--config"])
        .arg(&fixture.config)
        .arg("--target")
        .arg(&fixture.restore_target)
        .env("VAULTLINE_TEST_PASSWORD", "test-password")
        .env("VAULTLINE_STATE_DIR", fixture.state_dir())
        .assert()
        .failure()
        .code(1)
        .stderr(predicate::str::contains("does not contain"))
        .stderr(predicate::str::contains("appdb2"));
}

/// Verification L3 fails when the engine no longer holds the recorded
/// snapshot (an old backup — forgotten or removed): the failure names
/// the level and the snapshot.
#[test]
fn verify_fails_at_l3_when_the_engine_lost_the_snapshot() {
    if restic_bin().is_none() || sqlite3_bin().is_none() {
        skip("restic or sqlite3 not available");
        return;
    }
    let fixture = Fixture::new();
    fixture.backup();
    let state: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(fixture.state_dir().join("state.json")).expect("state file"),
    )
    .expect("state parses");
    let engine_id =
        state["applications"]["thornwa"]["snapshots"][0]["engine_snapshot"]["snapshot_id"]
            .as_str()
            .expect("engine id")
            .to_string();

    // Forget the snapshot from the engine (the product's own cross-check
    // then finds it gone).
    let forget = Command::new(restic_bin().expect("restic"))
        .args([
            "-r",
            fixture.repo.to_str().expect("utf8"),
            "forget",
            &engine_id,
        ])
        .env("RESTIC_PASSWORD", "test-password")
        .output()
        .expect("restic runs");
    assert!(
        forget.status.success(),
        "{}",
        String::from_utf8_lossy(&forget.stderr)
    );

    vaultline()
        .args(["backup", "verify", "latest", "--config"])
        .arg(&fixture.config)
        .env("VAULTLINE_TEST_PASSWORD", "test-password")
        .env("VAULTLINE_STATE_DIR", fixture.state_dir())
        .assert()
        .failure()
        .code(4) // 3.0 exit-code contract (DECISIONS §4)
        .stderr(predicate::str::contains("FAILED at L3"));
}

/// The raw-recovery path (--from-engine): with the STATE FILE gone (the
/// destroyed-host case), the engine's own snapshot list drives the
/// restore — the whole snapshot lands in the target without the
/// procedure (docs/disaster-recovery.md).
#[test]
fn from_engine_restores_without_the_state_file() {
    if restic_bin().is_none() || sqlite3_bin().is_none() {
        skip("restic or sqlite3 not available");
        return;
    }
    let fixture = Fixture::new();
    fixture.backup();

    // The state file dies with the host.
    std::fs::remove_dir_all(fixture.state_dir()).expect("state dir removed");

    let raw_target = fixture._dir.path().join("raw-recovery");
    vaultline()
        .args(["restore", "latest", "--from-engine", "--config"])
        .arg(&fixture.config)
        .arg("--target")
        .arg(&raw_target)
        .env("VAULTLINE_TEST_PASSWORD", "test-password")
        .env("VAULTLINE_STATE_DIR", fixture.state_dir())
        .assert()
        .success()
        .stdout(predicate::str::contains("raw recovery complete"));

    // The data is back: the files source content and the database dump.
    let hello = find_any(&raw_target, "hello.txt");
    assert_eq!(
        std::fs::read_to_string(hello.expect("hello.txt recovered")).expect("read"),
        "hello world"
    );
    let dump = find_any(&raw_target, "appdb.db");
    assert!(dump.is_some(), "the sqlite dump is recovered");
}

/// A recursive name search (restic stages the snapshot under the
/// platform's path shape; the raw recovery restores it verbatim).
fn find_any(dir: &Path, name: &str) -> Option<PathBuf> {
    for entry in std::fs::read_dir(dir).ok()? {
        let entry = entry.ok()?;
        let path = entry.path();
        if path.is_dir() {
            if let Some(found) = find_any(&path, name) {
                return Some(found);
            }
        } else if path.file_name().and_then(|n| n.to_str()) == Some(name) {
            return Some(path);
        }
    }
    None
}

/// A single-FILE source restores correctly (the 1.0-finalization smoke
/// finding: file-shaped sources were reported as "does not exist" by
/// the directory-only copy).
#[test]
fn a_single_file_source_restores() {
    if restic_bin().is_none() {
        skip("restic not available");
        return;
    }
    let dir = tempfile::tempdir().expect("tempdir");
    let payload = dir.path().join("hello.txt");
    std::fs::write(&payload, "solo file").expect("payload");
    let repo_parent = dir.path().join("repos");
    let target = dir.path().join("restored");
    let config = dir.path().join("vaultline.yml");
    std::fs::write(
        &config,
        format!(
            r#"
application:
  name: thornwa
  sources:
    files:
      - name: uploads
        paths: ["{payload}"]
  storage:
    kind: local
    path: "{repo_parent}"
    password_env: VAULTLINE_TEST_PASSWORD
  retention:
    keep_last: 1
  verification:
    level: 1
  restore:
    steps:
      - restore_files: {{ source: uploads, target: "{target}/uploads" }}
"#,
            payload = yaml_path(&payload),
            repo_parent = yaml_path(&repo_parent),
            target = yaml_path(&target),
        ),
    )
    .expect("config");

    vaultline()
        .args(["backup", "run", "--config"])
        .arg(&config)
        .env("VAULTLINE_TEST_PASSWORD", "test-password")
        .env("VAULTLINE_STATE_DIR", dir.path().join("state"))
        .assert()
        .success();

    vaultline()
        .args(["restore", "latest", "--config"])
        .arg(&config)
        .arg("--target")
        .arg(dir.path().join("restore-root"))
        .env("VAULTLINE_TEST_PASSWORD", "test-password")
        .env("VAULTLINE_STATE_DIR", dir.path().join("state"))
        .assert()
        .success()
        .stdout(predicate::str::contains("restore complete"));

    assert_eq!(
        std::fs::read_to_string(target.join("uploads/hello.txt")).expect("restored"),
        "solo file"
    );
}

/// 2 MiB of incompressible bytes (xorshift): their blobs fill the largest
/// pack, so corrupting that pack hits file CONTENT, not the tree metadata.
fn write_random(path: &Path, seed: u64) {
    let mut x = seed | 1;
    let mut bytes = Vec::with_capacity(2 << 20);
    while bytes.len() < 2 << 20 {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        bytes.extend_from_slice(&x.to_le_bytes());
    }
    std::fs::write(path, bytes).expect("random file");
}

/// Overwrite bytes inside the repository's largest pack file.
fn corrupt_largest_pack(repo: &Path) {
    fn packs(dir: &Path, out: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).expect("read repo dir").flatten() {
            let path = entry.path();
            if path.is_dir() {
                packs(&path, out);
            } else {
                out.push(path);
            }
        }
    }
    let mut all = Vec::new();
    packs(&repo.join("data"), &mut all);
    let largest = all
        .into_iter()
        .max_by_key(|p| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0))
        .expect("a pack exists");
    let mut permissions = std::fs::metadata(&largest).expect("stat").permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    permissions.set_readonly(false); // restic writes packs read-only
    std::fs::set_permissions(&largest, permissions).expect("make writable");
    let mut bytes = std::fs::read(&largest).expect("read pack");
    for b in &mut bytes[4096..4096 + 64] {
        *b ^= 0xA5;
    }
    std::fs::write(&largest, bytes).expect("write pack");
}

/// Audit H1 (reproduced 2026-12-24): restic reported "There were 3
/// errors" for a corrupted pack, yet the restore printed "restore
/// complete" and exited 0 with the file missing. A content error now fails
/// the restore before promotion — and the raw recovery too.
#[test]
fn a_corrupted_repository_fails_the_restore_and_promotes_nothing() {
    if restic_bin().is_none() || sqlite3_bin().is_none() {
        skip("restic or sqlite3 not available");
        return;
    }
    let fixture = Fixture::new();
    write_random(&fixture.uploads.join("big.bin"), 0x5eed);
    fixture.backup();
    corrupt_largest_pack(&fixture.repo);

    vaultline()
        .args(["restore", "latest", "--config"])
        .arg(&fixture.config)
        .arg("--target")
        .arg(&fixture.restore_target)
        .env("VAULTLINE_TEST_PASSWORD", "test-password")
        .env("VAULTLINE_STATE_DIR", fixture.state_dir())
        .assert()
        .failure()
        .stderr(predicate::str::contains("restic restore failed"))
        .stdout(predicate::str::contains("restore complete").not());
    assert!(
        !fixture.restore_target.join("uploads").exists(),
        "nothing may be promoted from a failed engine restore"
    );

    let raw_target = fixture._dir.path().join("raw-recovery");
    vaultline()
        .args(["restore", "latest", "--from-engine", "--config"])
        .arg(&fixture.config)
        .arg("--target")
        .arg(&raw_target)
        .env("VAULTLINE_TEST_PASSWORD", "test-password")
        .env("VAULTLINE_STATE_DIR", fixture.state_dir())
        .assert()
        .failure()
        .stderr(predicate::str::contains("restic restore failed"))
        .stdout(predicate::str::contains("raw recovery complete").not());
    assert!(
        find_any(&raw_target, "hello.txt").is_none(),
        "a failed raw recovery promotes nothing"
    );
}

/// Audit M11: restic (≥ 0.17) overwrites existing files by default, and the
/// runbook recovers into live roots such as /srv. The raw recovery stages
/// first and promotes with the never-overwrite rule.
#[test]
fn from_engine_never_overwrites_existing_files() {
    if restic_bin().is_none() || sqlite3_bin().is_none() {
        skip("restic or sqlite3 not available");
        return;
    }
    let fixture = Fixture::new();
    fixture.backup();
    let raw_target = fixture._dir.path().join("raw-recovery");
    let recover = || {
        let mut cmd = vaultline();
        cmd.args(["restore", "latest", "--from-engine", "--config"])
            .arg(&fixture.config)
            .arg("--target")
            .arg(&raw_target)
            .env("VAULTLINE_TEST_PASSWORD", "test-password")
            .env("VAULTLINE_STATE_DIR", fixture.state_dir());
        cmd
    };
    recover().assert().success();
    let hello = find_any(&raw_target, "hello.txt").expect("recovered");
    std::fs::write(&hello, "edited on the recovery host").expect("edit");

    recover()
        .assert()
        .failure()
        .stderr(predicate::str::contains("refusing to overwrite"));
    assert_eq!(
        std::fs::read_to_string(&hello).expect("read"),
        "edited on the recovery host",
        "an existing file is never overwritten"
    );
    assert!(
        !raw_target.join(".vaultline").exists(),
        "the staging area does not stay behind after success: {:?}",
        std::fs::read_dir(&raw_target).map(|d| d.count())
    );
}

// ---- 3.0 Phase 6: restore preview, overwrite policy, selective restore,
// destination validation (DESIGN D-8, the guarantee table) ----

impl Fixture {
    fn restore(&self, args: &[&str]) -> assert_cmd::Command {
        let mut cmd = vaultline();
        cmd.args(["restore", "latest", "--config"])
            .arg(&self.config)
            .arg("--target")
            .arg(&self.restore_target)
            .args(args)
            .env("VAULTLINE_TEST_PASSWORD", "test-password")
            .env("VAULTLINE_STATE_DIR", self.state_dir());
        cmd
    }

    /// The `--json` document of a restore that exits `code`.
    fn restore_json(&self, args: &[&str], code: i32) -> serde_json::Value {
        let mut all = vec!["--json"];
        all.extend_from_slice(args);
        let out = self.restore(&all).assert().code(code).get_output().clone();
        serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
            panic!(
                "not JSON ({e}): {}\nstderr: {}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            )
        })
    }

    /// The `finished` history lines of one kind.
    fn finished(&self, kind: &str) -> Vec<serde_json::Value> {
        let path = self.state_dir().join("history").join("thornwa.jsonl");
        std::fs::read_to_string(path)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
            .filter(|l| l["event"] == "finished" && l["kind"] == kind)
            .collect()
    }
}

/// (action, path) of every planned file or link (directories aside).
fn file_changes(doc: &serde_json::Value) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = doc["changes"]
        .as_array()
        .unwrap_or_else(|| panic!("changes: {doc}"))
        .iter()
        .filter(|c| c["kind"] != "dir")
        .map(|c| {
            (
                c["action"].as_str().expect("action").to_string(),
                c["path"].as_str().expect("path").to_string(),
            )
        })
        .collect();
    out.sort();
    out
}

/// The preview names every conflict and writes nothing; once the
/// conflict is gone, the restore promotes exactly the previewed file set
/// (D-8: the preview's file set equals the executed file set).
#[test]
fn the_preview_lists_conflicts_and_the_restore_promotes_exactly_its_file_set() {
    if restic_bin().is_none() || sqlite3_bin().is_none() {
        skip("restic or sqlite3 not available");
        return;
    }
    let fixture = Fixture::new();
    fixture.backup();
    let hello = fixture.restore_target.join("uploads/hello.txt");
    std::fs::create_dir_all(hello.parent().expect("parent")).expect("dir");
    std::fs::write(&hello, "DO NOT TOUCH").expect("existing file");

    let preview = fixture.restore_json(&["--preview"], 0);
    assert_eq!(preview["overwrite"], "never", "{preview}");
    assert_eq!(preview["files"]["conflict"], 1, "{preview}");
    let conflict = preview["changes"]
        .as_array()
        .expect("changes")
        .iter()
        .find(|c| c["action"] == "conflict")
        .expect("a conflict entry");
    assert!(
        conflict["path"]
            .as_str()
            .expect("path")
            .ends_with("hello.txt"),
        "{conflict}"
    );
    assert!(
        conflict["reason"]
            .as_str()
            .expect("reason")
            .contains("exists"),
        "{conflict}"
    );
    assert!(
        !fixture.restore_target.join("uploads/nested").exists(),
        "the preview writes nothing"
    );
    assert!(!fixture.restore_target.join(".vaultline").exists());
    // `--dry-run` stays an alias.
    let alias = fixture.restore_json(&["--dry-run"], 0);
    assert_eq!(file_changes(&alias), file_changes(&preview));
    // The text form prints the conflict.
    fixture
        .restore(&["--preview"])
        .assert()
        .success()
        .stdout(predicate::str::contains("conflict"))
        .stdout(predicate::str::contains("hello.txt"));
    let previews = fixture.finished("restore-preview");
    assert_eq!(previews.len(), 3, "each preview is recorded");
    assert_eq!(previews[0]["counts"]["conflict"], 1, "{}", previews[0]);

    std::fs::remove_file(&hello).expect("remove the conflict");
    let preview = fixture.restore_json(&["--preview"], 0);
    assert_eq!(preview["files"]["conflict"], 0, "{preview}");
    let planned = file_changes(&preview);
    assert!(
        planned.iter().all(|(action, _)| action == "create"),
        "{planned:?}"
    );
    assert!(
        planned.len() >= 3,
        "two files and the database: {planned:?}"
    );

    let report = fixture.restore_json(&[], 0);
    assert_eq!(
        file_changes(&report),
        planned,
        "execution follows the preview"
    );
    for (_, path) in &planned {
        assert!(Path::new(path).is_file(), "{path} was promoted");
    }
    let restores = fixture.finished("restore");
    assert_eq!(restores.len(), 1);
    assert_eq!(restores[0]["counts"]["create"], planned.len() as u64);
    assert_eq!(restores[0]["outcome"], "success");
}

/// `--overwrite always` replaces existing files, but only with `--yes`
/// when the plan shows an overwrite; the choice is recorded.
#[test]
fn overwrite_always_requires_yes_and_is_recorded() {
    if restic_bin().is_none() || sqlite3_bin().is_none() {
        skip("restic or sqlite3 not available");
        return;
    }
    let fixture = Fixture::new();
    fixture.backup();
    let hello = fixture.restore_target.join("uploads/hello.txt");
    std::fs::create_dir_all(hello.parent().expect("parent")).expect("dir");
    std::fs::write(&hello, "older copy").expect("existing file");

    let preview = fixture.restore_json(&["--preview", "--overwrite", "always"], 0);
    assert_eq!(preview["overwrite"], "always");
    assert_eq!(preview["files"]["overwrite"], 1, "{preview}");
    assert_eq!(preview["files"]["conflict"], 0, "{preview}");

    let refused = fixture.restore_json(&["--overwrite", "always"], 2);
    assert!(
        refused["message"]
            .as_str()
            .expect("message")
            .contains("--yes"),
        "{refused}"
    );
    assert_eq!(std::fs::read_to_string(&hello).expect("read"), "older copy");
    assert!(!fixture.restore_target.join("uploads/nested").exists());

    let report = fixture.restore_json(&["--overwrite", "always", "--yes"], 0);
    assert_eq!(report["files"]["overwrite"], 1, "{report}");
    assert_eq!(
        std::fs::read_to_string(&hello).expect("read"),
        "hello world"
    );
    let restores = fixture.finished("restore");
    let last = restores.last().expect("recorded");
    assert_eq!(last["counts"]["overwrite"], 1, "{last}");
    assert!(
        last["reasons"]
            .as_array()
            .expect("reasons")
            .iter()
            .any(|r| r == "overwrite: always"),
        "{last}"
    );
}

/// `--overwrite if-newer` keeps a destination file that is newer than
/// the snapshot's copy, and replaces an older one.
#[test]
fn overwrite_if_newer_compares_modification_times() {
    if restic_bin().is_none() || sqlite3_bin().is_none() {
        skip("restic or sqlite3 not available");
        return;
    }
    let fixture = Fixture::new();
    fixture.backup();
    let hello = fixture.restore_target.join("uploads/hello.txt");
    std::fs::create_dir_all(hello.parent().expect("parent")).expect("dir");
    std::fs::write(&hello, "edited after the backup").expect("newer file");

    let report = fixture.restore_json(&["--overwrite", "if-newer"], 0);
    assert_eq!(report["files"]["skip"], 1, "{report}");
    assert_eq!(report["files"]["overwrite"], 0, "{report}");
    assert_eq!(
        std::fs::read_to_string(&hello).expect("read"),
        "edited after the backup"
    );

    // An older destination copy is replaced (with --yes).
    let other = tempfile::tempdir().expect("tempdir");
    let target = other.path().join("restored");
    let old = target.join("uploads/hello.txt");
    std::fs::create_dir_all(old.parent().expect("parent")).expect("dir");
    std::fs::write(&old, "ancient").expect("old file");
    std::fs::File::options()
        .write(true)
        .open(&old)
        .expect("open")
        .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(86_400))
        .expect("set mtime");
    let config = std::fs::read_to_string(&fixture.config)
        .expect("config")
        .replace(&yaml_path(&fixture.restore_target), &yaml_path(&target));
    let config_path = other.path().join("vaultline.yml");
    std::fs::write(&config_path, config).expect("config");
    let out = vaultline()
        .args([
            "restore",
            "latest",
            "--json",
            "--overwrite",
            "if-newer",
            "--yes",
            "--config",
        ])
        .arg(&config_path)
        .arg("--target")
        .arg(&target)
        .env("VAULTLINE_TEST_PASSWORD", "test-password")
        .env("VAULTLINE_STATE_DIR", fixture.state_dir())
        .assert()
        .success()
        .get_output()
        .clone();
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).expect("json");
    assert_eq!(doc["files"]["overwrite"], 1, "{doc}");
    assert_eq!(std::fs::read_to_string(&old).expect("read"), "hello world");
}

/// The default policy refuses before anything is restored: a conflict
/// found by the plan promotes nothing at all (the procedure-restore
/// variant of the never-overwrite guarantee).
#[test]
fn a_conflict_refuses_the_procedure_restore_before_any_promotion() {
    if restic_bin().is_none() || sqlite3_bin().is_none() {
        skip("restic or sqlite3 not available");
        return;
    }
    let fixture = Fixture::new();
    fixture.backup();
    // The conflict is in the LAST step, so a restore that promoted step
    // by step would already have written the files.
    std::fs::create_dir_all(&fixture.restore_target).expect("dir");
    std::fs::write(fixture.restore_target.join("restored.db"), "not a db").expect("existing");

    let doc = fixture.restore_json(&[], 1);
    let message = doc["message"].as_str().expect("message");
    assert!(message.contains("refusing to overwrite"), "{doc}");
    assert!(message.contains("restored.db"), "{doc}");
    assert!(
        !fixture.restore_target.join("uploads").exists(),
        "nothing was promoted"
    );
    assert!(!fixture.restore_target.join(".vaultline").exists());
    assert_eq!(
        std::fs::read_to_string(fixture.restore_target.join("restored.db")).expect("read"),
        "not a db"
    );
    // A database file is never overwritten, whatever the policy.
    let doc = fixture.restore_json(&["--overwrite", "always", "--yes"], 1);
    assert!(
        doc["message"]
            .as_str()
            .expect("message")
            .contains("restored.db"),
        "{doc}"
    );
}

/// `--include` paths are relative to the source and never leave it;
/// `--include` needs `--source`; `--source` must name a restore step.
#[test]
fn include_paths_are_validated() {
    if restic_bin().is_none() || sqlite3_bin().is_none() {
        skip("restic or sqlite3 not available");
        return;
    }
    let fixture = Fixture::new();
    for bad in [
        "../outside",
        "nested/../../x",
        "/etc",
        "\\abs",
        "C:\\Windows",
        "c:/x",
        "",
    ] {
        fixture
            .restore(&["--preview", "--source", "uploads", "--include", bad])
            .assert()
            .code(2)
            .stderr(predicate::str::contains("--include"));
    }
    fixture
        .restore(&["--preview", "--include", "nested"])
        .assert()
        .code(2)
        .stderr(predicate::str::contains("--source"));
    fixture
        .restore(&["--preview", "--source", "nope"])
        .assert()
        .code(2)
        .stderr(predicate::str::contains("nope"));
}

/// Selective restore: one source, one path within it. Nothing else is
/// promoted, and an include that matches nothing is an error.
#[test]
fn selective_restore_promotes_only_the_included_path() {
    if restic_bin().is_none() || sqlite3_bin().is_none() {
        skip("restic or sqlite3 not available");
        return;
    }
    let fixture = Fixture::new();
    fixture.backup();
    let selective = ["--source", "uploads", "--include", "nested"];

    let preview = fixture.restore_json(&[&["--preview"][..], &selective[..]].concat(), 0);
    let planned = file_changes(&preview);
    assert_eq!(planned.len(), 1, "{planned:?}");
    assert!(planned[0].1.ends_with("data.txt"), "{planned:?}");

    let report = fixture.restore_json(&selective, 0);
    assert_eq!(file_changes(&report), planned);
    assert_eq!(
        std::fs::read_to_string(fixture.restore_target.join("uploads/nested/data.txt"))
            .expect("restored"),
        "nested data"
    );
    assert!(!fixture.restore_target.join("uploads/hello.txt").exists());
    assert!(!fixture.restore_target.join("restored.db").exists());

    fixture
        .restore(&["--preview", "--source", "uploads", "--include", "missing"])
        .assert()
        .code(2)
        .stderr(predicate::str::contains("matches nothing"));
}

/// The destination may not be the filesystem root, the state directory,
/// the repository, or (for the staging target) inside a backed-up source.
#[test]
fn the_destination_may_not_be_root_state_repository_or_a_source() {
    if restic_bin().is_none() || sqlite3_bin().is_none() {
        skip("restic or sqlite3 not available");
        return;
    }
    let fixture = Fixture::new();
    fixture.backup();
    let run = |target: &Path, extra: &[&str]| {
        let mut cmd = vaultline();
        cmd.args(["restore", "latest", "--config"])
            .arg(&fixture.config)
            .arg("--target")
            .arg(target)
            .args(extra)
            .env("VAULTLINE_TEST_PASSWORD", "test-password")
            .env("VAULTLINE_STATE_DIR", fixture.state_dir());
        cmd
    };
    for (target, what) in [
        (fixture.state_dir(), "state directory"),
        (fixture.state_dir().join("sub"), "state directory"),
        (fixture.repo.clone(), "repository"),
        (fixture.uploads.join("x"), "backed-up source"),
    ] {
        for mode in [&["--preview"][..], &[][..]] {
            run(&target, mode)
                .assert()
                .code(2)
                .stderr(predicate::str::contains(what));
        }
    }
    let root = if cfg!(windows) { "C:\\" } else { "/" };
    run(Path::new(root), &["--preview"])
        .assert()
        .code(2)
        .stderr(predicate::str::contains("root"));
    // A procedure destination mapped onto the root or into the state
    // directory is refused too.
    let declared = format!("{}/uploads", yaml_path(&fixture.restore_target));
    for (to, what) in [
        ("/".to_string(), "root"),
        (yaml_path(&fixture.state_dir().join("x")), "state directory"),
    ] {
        run(
            &fixture.restore_target,
            &["--preview", "--path-map", &format!("{declared}={to}")],
        )
        .assert()
        .code(2)
        .stderr(predicate::str::contains(what));
    }
    assert!(!fixture.state_dir().join("sub").exists());
    assert!(!fixture.uploads.join("x").exists());
}

/// The ids a test can give a file: as root any, otherwise one of this
/// user's own groups other than the primary one (a non-root user may
/// chown a file to its supplementary groups).
#[cfg(unix)]
fn assignable_owner() -> Option<(Option<u32>, u32)> {
    let id = |flag: &str| {
        let out = Command::new("id").arg(flag).output().ok()?;
        Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
    };
    if id("-u")? == "0" {
        return Some((Some(4242), 4243));
    }
    let primary: u32 = id("-g")?.parse().ok()?;
    let other = id("-G")?
        .split_whitespace()
        .filter_map(|g| g.parse::<u32>().ok())
        .find(|g| *g != primary)?;
    Some((None, other))
}

/// Both restore paths give restored entries the owner and mode the
/// snapshot recorded, as restic itself does. Found on a production
/// migration: the staged copy recreated every directory as root with the
/// umask (0700 under umask 077) and every file as root, so a restored
/// MySQL init directory was unreadable to the mysql user and a restored
/// secret was unreadable to the app's user.
#[cfg(unix)]
#[test]
fn restores_keep_the_recorded_owner_and_directory_modes() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    if restic_bin().is_none() || sqlite3_bin().is_none() {
        skip("restic or sqlite3 not available");
        return;
    }
    let Some((uid, gid)) = assignable_owner() else {
        skip("this user has no second group to give a file");
        return;
    };
    let fixture = Fixture::new();
    let nested = fixture.uploads.join("nested");
    let data = nested.join("data.txt");
    let read_only = fixture.uploads.join("read-only");
    std::fs::create_dir(&read_only).expect("dir");
    std::fs::write(read_only.join("inside.txt"), "inside").expect("file");
    std::os::unix::fs::chown(&data, uid, Some(gid)).expect("chown");
    std::os::unix::fs::chown(&nested, uid, Some(gid)).expect("chown");
    std::fs::set_permissions(&nested, std::fs::Permissions::from_mode(0o750)).expect("chmod");
    std::fs::set_permissions(&read_only, std::fs::Permissions::from_mode(0o555)).expect("chmod");
    fixture.backup();

    let expect = |root: &Path| {
        let nested = find_dir(root, "nested").expect("nested restored");
        let meta = std::fs::metadata(&nested).expect("nested");
        assert_eq!(meta.mode() & 0o7777, 0o750, "{} mode", nested.display());
        assert_eq!(meta.gid(), gid, "{} group", nested.display());
        let file = std::fs::metadata(nested.join("data.txt")).expect("data");
        assert_eq!(file.gid(), gid, "data.txt group");
        if let Some(uid) = uid {
            assert_eq!((meta.uid(), file.uid()), (uid, uid), "owners");
        }
        let ro = find_dir(root, "read-only").expect("read-only restored");
        let mode = std::fs::metadata(&ro).expect("ro").mode() & 0o7777;
        assert_eq!(mode, 0o555, "{} mode", ro.display());
        assert_eq!(
            std::fs::read_to_string(ro.join("inside.txt")).expect("inside"),
            "inside"
        );
        // Let the temporary directory be removed.
        std::fs::set_permissions(&ro, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    };

    let raw = fixture._dir.path().join("raw-recovery");
    vaultline()
        .args(["restore", "latest", "--from-engine", "--config"])
        .arg(&fixture.config)
        .arg("--target")
        .arg(&raw)
        .env("VAULTLINE_TEST_PASSWORD", "test-password")
        .env("VAULTLINE_STATE_DIR", fixture.state_dir())
        .assert()
        .success();
    expect(&raw);

    vaultline()
        .args(["restore", "latest", "--config"])
        .arg(&fixture.config)
        .arg("--target")
        .arg(&fixture.restore_target)
        .env("VAULTLINE_TEST_PASSWORD", "test-password")
        .env("VAULTLINE_STATE_DIR", fixture.state_dir())
        .assert()
        .success();
    expect(&fixture.restore_target.join("uploads"));
    std::fs::set_permissions(&read_only, std::fs::Permissions::from_mode(0o755)).expect("chmod");
}

/// A recursive directory search, like `find_any` for files.
#[cfg(unix)]
fn find_dir(dir: &Path, name: &str) -> Option<PathBuf> {
    for entry in std::fs::read_dir(dir).ok()? {
        let path = entry.ok()?.path();
        if path.is_dir() && !path.is_symlink() {
            if path.file_name().and_then(|n| n.to_str()) == Some(name) {
                return Some(path);
            }
            if let Some(found) = find_dir(&path, name) {
                return Some(found);
            }
        }
    }
    None
}
