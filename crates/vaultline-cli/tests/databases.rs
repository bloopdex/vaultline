//! Database capture integration tests: SQLite (runs wherever sqlite3 is
//! available), PostgreSQL (container-gated: needs Docker + a pg_dump shim),
//! and Docker volume capture (container-gated). Each test skips with a note
//! when its requirements are absent — docs/testing.md documents the gating.

mod support;
use support::skip;

use std::path::{Path, PathBuf};
use std::process::Command;

use predicates::prelude::*;

fn vaultline() -> assert_cmd::Command {
    assert_cmd::Command::cargo_bin("vaultline").expect("binary built by cargo")
}

/// The restic binary for the tests, or `None` (tests skip).
fn restic_bin() -> Option<PathBuf> {
    if let Some(bin) = std::env::var_os("VAULTLINE_RESTIC_BIN") {
        let path = PathBuf::from(bin);
        return path.is_file().then_some(path);
    }
    let output = Command::new("restic").arg("version").output().ok()?;
    output.status.success().then(|| PathBuf::from("restic"))
}

/// The sqlite3 binary (same override the product uses), or `None`.
fn sqlite3_bin() -> Option<PathBuf> {
    if let Some(bin) = std::env::var_os("VAULTLINE_SQLITE3") {
        let path = PathBuf::from(bin);
        return path.is_file().then_some(path);
    }
    let output = Command::new("sqlite3").arg("--version").output().ok()?;
    output.status.success().then(|| PathBuf::from("sqlite3"))
}

/// Docker available (engine responding), or `None`.
fn docker_available() -> Option<()> {
    let output = Command::new("docker").arg("info").output().ok()?;
    output.status.success().then_some(())
}

fn restic(repo: &Path, args: &[&str]) -> std::process::Output {
    let bin = restic_bin().expect("restic present (test is gated)");
    Command::new(bin)
        .arg("-r")
        .arg(repo)
        .args(args)
        .env("RESTIC_PASSWORD", "test-password")
        .output()
        .expect("restic runs")
}

/// Restore one file from the latest snapshot by include pattern and
/// return its bytes. (`restic dump` cannot address Windows snapshots —
/// their paths are stored as /C/... and the dump path is cleaned with
/// Windows semantics, a restic-on-Windows quirk recorded here.)
fn restore_file(repo: &Path, include: &str, file_name: &str, target: &Path) -> Vec<u8> {
    let output = restic(
        repo,
        &[
            "restore",
            "latest",
            "--target",
            target.to_str().expect("utf8"),
            "--include",
            include,
        ],
    );
    // The verification target is the FILE. restic may exit 1 on Windows
    // after restoring it, because it cannot set timestamps on the
    // intermediate directories it recreated ("failed to restore timestamp
    // ... Access is denied") — an environmental quirk, recorded here; the
    // file itself is what proves restorability.
    let found = find_file(target, file_name);
    if found.is_none() {
        panic!(
            "restic restore produced no {file_name}: exit {:?}, stderr {}",
            output.status.code(),
            String::from_utf8_lossy(&output.stderr)
        );
    }
    std::fs::read(found.expect("restored file present")).expect("read restored file")
}

fn find_file(dir: &Path, name: &str) -> Option<PathBuf> {
    for entry in std::fs::read_dir(dir).ok()? {
        let entry = entry.ok()?;
        let path = entry.path();
        if path.is_dir() {
            if let Some(found) = find_file(&path, name) {
                return Some(found);
            }
        } else if path.file_name().and_then(|n| n.to_str()) == Some(name) {
            return Some(path);
        }
    }
    None
}

fn sqlite3(args: &[&str]) -> std::process::Output {
    let bin = sqlite3_bin().expect("sqlite3 present (test is gated)");
    Command::new(bin).args(args).output().expect("sqlite3 runs")
}

/// A local-storage fixture with one file source and room for databases.
struct Fixture {
    _dir: tempfile::TempDir,
    config: PathBuf,
    repo: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let uploads = dir.path().join("uploads");
        std::fs::create_dir_all(&uploads).expect("uploads dir");
        std::fs::write(uploads.join("hello.txt"), "hello world").expect("file");
        let repo_parent = dir.path().join("repos");
        let config = dir.path().join("vaultline.yml");
        let yaml_path = |p: &Path| p.display().to_string().replace('\\', "/");
        let contents = format!(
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
"#,
            uploads = yaml_path(&uploads),
            repo_parent = yaml_path(&repo_parent),
        );
        std::fs::write(&config, contents).expect("config");
        Self {
            _dir: dir,
            config,
            repo: repo_parent.join("thornwa"),
        }
    }

    fn state_dir(&self) -> PathBuf {
        self._dir.path().join("state")
    }
}

fn append_database(config: &Path, block: &str) {
    let contents = std::fs::read_to_string(config).expect("config") + block;
    std::fs::write(config, contents).expect("config");
}

/// SQLite end-to-end (no containers): the dump is captured through the
/// Online Backup API, recorded in the snapshot metadata, lands in the
/// repository, and the restored copy passes integrity_check + row counts
/// (the ADR's restore-side semantic check, L5-lite).
#[test]
fn sqlite_database_is_dumped_verified_and_restorable() {
    if restic_bin().is_none() {
        skip("restic not available (VAULTLINE_RESTIC_BIN or PATH)");
        return;
    }
    if sqlite3_bin().is_none() {
        skip("sqlite3 not available (VAULTLINE_SQLITE3 or PATH)");
        return;
    }
    let fixture = Fixture::new();
    let db_path = fixture._dir.path().join("app.sqlite");

    // A WAL-mode database with data (WAL is exactly the mode where `cp`
    // would be unsafe — the backup API is the point).
    let create = sqlite3(&[
        db_path.to_str().expect("utf8"),
        "PRAGMA journal_mode=WAL; CREATE TABLE t(x INTEGER); INSERT INTO t VALUES (1),(2),(3);",
    ]);
    assert!(create.status.success(), "sqlite3 create failed");

    append_database(
        &fixture.config,
        &format!(
            r#"
  databases:
    - name: appdb
      kind: sqlite
      path: "{}"
      consistency:
        logical:
          format: sql
"#,
            db_path.display().to_string().replace('\\', "/")
        ),
    );

    vaultline()
        .args(["backup", "run", "--config"])
        .arg(&fixture.config)
        .env("VAULTLINE_TEST_PASSWORD", "test-password")
        .env("VAULTLINE_STATE_DIR", fixture.state_dir())
        .assert()
        .success()
        .stdout(predicate::str::contains("backup complete"));

    // The snapshot metadata records the engine, the mechanism, and the
    // format; the database is in the reconstructs list.
    let state: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(fixture.state_dir().join("state.json")).expect("state file"),
    )
    .expect("state parses");
    let snapshot = &state["applications"]["thornwa"]["snapshots"][0];
    let meta = &snapshot["database_metadata"][0];
    assert_eq!(meta["name"], "appdb");
    assert_eq!(meta["engine"], "sqlite");
    assert!(
        meta["mechanism"]
            .as_str()
            .unwrap()
            .contains("Online Backup API")
    );
    assert!(
        snapshot["restore_metadata"]["reconstructs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|n| n.as_str() == Some("appdb"))
    );

    // The dump is in the repository; the live database file is not a
    // backup path and must not appear.
    let ls = restic(&fixture.repo, &["ls", "latest"]);
    let listing = String::from_utf8_lossy(&ls.stdout);
    assert!(listing.contains("appdb.db"), "{listing}");
    assert!(!listing.contains("app.sqlite"), "{listing}");

    // The defining proof: restore the dump and check it like a real
    // restore would (integrity_check + row counts).
    let restore_target = fixture._dir.path().join("restore");
    let dump_bytes = restore_file(&fixture.repo, "*appdb.db", "appdb.db", &restore_target);
    let restored = fixture._dir.path().join("restored.db");
    std::fs::write(&restored, &dump_bytes).expect("write restored db");
    let check = sqlite3(&[
        restored.to_str().expect("utf8"),
        "PRAGMA integrity_check; SELECT COUNT(*) FROM t;",
    ]);
    let check_out = String::from_utf8_lossy(&check.stdout);
    assert!(check.status.success(), "{check_out}");
    assert!(check_out.contains("ok"), "{check_out}");
    assert!(check_out.contains('3'), "{check_out}");
}

/// The live SQLite file is never captured directly — only the dump enters
/// the repository. (Also: the dump of a WAL-mode database is consistent
/// while a plain copy may not be — the mechanism itself is the guarantee.)
#[test]
fn sqlite_dump_excludes_the_live_database() {
    // Covered by sqlite_database_is_dumped_verified_and_restorable via the
    // repository listing assertion; this test pins the config-validation
    // half: sqlite requires format = "sql" (the backup API only produces
    // plain SQL), so no custom-format sqlite dump can slip through.
    let contents = r#"
application:
  name: sqlite-app
  databases:
    - name: db
      kind: sqlite
      path: /srv/app/app.db
      consistency:
        logical:
          format: custom
  storage:
    kind: local
    path: /var/backups/sqlite-app
    password_env: RESTIC_PASSWORD
  retention:
    keep_last: 7
  verification:
    level: 1
"#;
    let err = vaultline_core::config::parse_str(contents).expect("parses");
    let outcome = vaultline_core::config::validate(err);
    assert!(!outcome.is_valid());
}

/// PostgreSQL end-to-end (container-gated): a real testcontainers
/// PostgreSQL, a pg_dump shim that forwards into a container, and the
/// full capture → record → verify cycle. Requires Docker.
#[test]
#[ignore = "requires Docker: run with `cargo test -- --include-ignored` (docs/testing.md)"]
fn postgresql_database_is_dumped_and_recorded() {
    if restic_bin().is_none() {
        skip("restic not available");
        return;
    }
    if docker_available().is_none() {
        skip("Docker engine not running (container-gated test)");
        return;
    }
    use testcontainers::runners::SyncRunner as _;

    let fixture = Fixture::new();

    // The database container.
    let postgres = testcontainers_modules::postgres::Postgres::default();
    let node = postgres.start().expect("start postgres");
    let port = node.get_host_port_ipv4(5432).expect("mapped port");

    // Seed data (psql runs inside the container, reaching the host-mapped
    // port through host.docker.internal — the same path pg_dump will use).
    // The testcontainers postgres module defaults: user postgres,
    // password postgres, database postgres. Seed with psql INSIDE the
    // container (docker exec — uniform on every platform).
    let psql = |sql: &str| {
        Command::new("docker")
            .args([
                "exec",
                node.id(),
                "psql",
                "-U",
                "postgres",
                "-d",
                "postgres",
                "-c",
                sql,
            ])
            .output()
            .expect("docker exec psql runs")
    };
    let seed = psql("CREATE TABLE t(x INTEGER); INSERT INTO t VALUES (1),(2),(3);");
    assert!(
        seed.status.success(),
        "{:?}",
        String::from_utf8_lossy(&seed.stderr)
    );

    // The connection URL: from the host, the mapped port. On Windows there
    // is no host pg_dump, so the product's VAULTLINE_PGDUMP points at a
    // shim that runs the real pg_dump inside the postgres image, reaching
    // the host-mapped port through host.docker.internal and translating
    // PGPASSFILE into PGPASSWORD (the test password has no colons; the
    // shim is test-only — the product's argv contract is what is under
    // test). On Unix, pg_dump comes from PATH (postgresql-client on CI).
    let db_url = if cfg!(windows) {
        format!("postgresql://postgres:postgres@host.docker.internal:{port}/postgres")
    } else {
        // 127.0.0.1, never localhost: on the hosted runner localhost
        // resolves to ::1 first (pg) and the mysql client maps the
        // name to the unix socket — both miss the container's
        // published TCP port (first-hosted-run finding).
        format!("postgresql://postgres:postgres@127.0.0.1:{port}/postgres")
    };
    append_database(
        &fixture.config,
        r#"
  databases:
    - name: main
      kind: postgresql
      url_env: TEST_DATABASE_URL
      consistency:
        logical:
          format: custom
"#,
    );

    let mut command = vaultline();
    command
        .args(["backup", "run", "--config"])
        .arg(&fixture.config)
        .env("VAULTLINE_TEST_PASSWORD", "test-password")
        .env("VAULTLINE_STATE_DIR", fixture.state_dir())
        .env("TEST_DATABASE_URL", &db_url);
    if cfg!(windows) {
        let shim = fixture._dir.path().join("pgdump.cmd");
        // cmd cannot open the dot-prefixed temp passfile directly; the
        // shim extracts the password with PowerShell and forwards it as
        // PGPASSWORD into the container (the test password has no colons).
        std::fs::write(
            &shim,
            "@echo off\r\nfor /f \"usebackq delims=\" %%a in (`powershell -NoProfile -Command \"(Get-Content -Raw $env:PGPASSFILE).Trim().Split(':')[4]\"`) do set PGPASSWORD=%%a\r\ndocker run --rm -i -e PGPASSWORD=%PGPASSWORD% postgres:16 pg_dump %*\r\n",
        )
        .expect("shim");
        command.env("VAULTLINE_PGDUMP", &shim);
    }
    command
        .assert()
        .success()
        .stdout(predicate::str::contains("backup complete"));

    let state: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(fixture.state_dir().join("state.json")).expect("state file"),
    )
    .expect("state parses");
    let snapshot = &state["applications"]["thornwa"]["snapshots"][0];
    let meta = &snapshot["database_metadata"][0];
    assert_eq!(meta["name"], "main");
    assert_eq!(meta["engine"], "postgresql");
    assert_eq!(meta["dump_format"], "custom");
    assert!(meta["mechanism"].as_str().unwrap().contains("pg_dump"));

    // The dump file is in the repository and is a valid custom-format dump.
    let ls = restic(&fixture.repo, &["ls", "latest"]);
    assert!(String::from_utf8_lossy(&ls.stdout).contains("main.dump"));
    let restore_target = fixture._dir.path().join("restore");
    let dump_bytes = restore_file(&fixture.repo, "*main.dump", "main.dump", &restore_target);
    // A valid pg_dump -Fc archive begins with the PGDMP signature.
    assert_eq!(&dump_bytes[..5], b"PGDMP", "not a custom-format dump");
}

// The S3-compatible end-to-end test lives in tests/remote_storage.rs
// (`rclone serve s3`): MinIO's public images were withdrawn.

/// A database whose connection environment variable is missing fails fast
/// with the variable named — before restic ever runs.
#[test]
fn missing_database_url_env_fails_fast() {
    if restic_bin().is_none() {
        skip("restic not available");
        return;
    }
    let fixture = Fixture::new();
    append_database(
        &fixture.config,
        r#"
  databases:
    - name: main
      kind: postgresql
      url_env: MISSING_DB_URL
      consistency:
        logical:
          format: custom
"#,
    );
    vaultline()
        .args(["backup", "run", "--config"])
        .arg(&fixture.config)
        .env("VAULTLINE_TEST_PASSWORD", "test-password")
        .env("VAULTLINE_STATE_DIR", fixture.state_dir())
        .env_remove("MISSING_DB_URL")
        .assert()
        .code(6) // 3.0 exit-code contract (DECISIONS §4)
        .stderr(predicate::str::contains("MISSING_DB_URL"));
}

/// A volume with direct semantics whose name is a host path is captured;
/// the manifest records the volume kind.
#[test]
fn direct_volume_host_path_is_captured() {
    if restic_bin().is_none() {
        skip("restic not available");
        return;
    }
    let fixture = Fixture::new();
    let volume_dir = fixture._dir.path().join("data-volume");
    std::fs::create_dir_all(&volume_dir).expect("volume dir");
    std::fs::write(volume_dir.join("payload.bin"), "volume data").expect("payload");

    append_database(
        &fixture.config,
        &format!(
            r#"
  volumes:
    - name: "{}"
      capture: direct
"#,
            volume_dir.display().to_string().replace('\\', "/")
        ),
    );

    vaultline()
        .args(["backup", "run", "--config"])
        .arg(&fixture.config)
        .env("VAULTLINE_TEST_PASSWORD", "test-password")
        .env("VAULTLINE_STATE_DIR", fixture.state_dir())
        .assert()
        .success();

    let ls = restic(&fixture.repo, &["ls", "latest"]);
    let listing = String::from_utf8_lossy(&ls.stdout);
    assert!(listing.contains("payload.bin"), "{listing}");

    let state: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(fixture.state_dir().join("state.json")).expect("state file"),
    )
    .expect("state parses");
    let snapshot = &state["applications"]["thornwa"]["snapshots"][0];
    assert!(
        snapshot["source_manifest"]["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["kind"] == "volume-direct")
    );
}

/// A named Docker volume with direct semantics is captured through its
/// resolved mountpoint (Unix only: on Windows/macOS Desktop the mountpoint
/// lives inside the Docker VM, not on the host — recorded in
/// docs/limitations.md). The round trip additionally requires the
/// mountpoint to be REACHABLE from the test process: standard CI
/// runners keep the docker-data directory untraversable for the runner
/// user (the daemon answers on its socket; the filesystem does not —
/// the product aborts that case honestly, naming the sidecar remedy),
/// so the proof skips there with a note and runs wherever the
/// mountpoint is visible.
#[cfg(unix)]
#[test]
#[ignore = "requires Docker: run with `cargo test -- --include-ignored` (docs/testing.md)"]
fn named_docker_volume_direct_capture() {
    if restic_bin().is_none() || docker_available().is_none() {
        skip("restic or Docker not available (container-gated)");
        return;
    }
    let fixture = Fixture::new();
    let volume_name = format!("vaultline-test-{}", std::process::id());

    let create = Command::new("docker")
        .args(["volume", "create", &volume_name])
        .output()
        .expect("docker volume create");
    assert!(
        create.status.success(),
        "{}",
        String::from_utf8_lossy(&create.stderr)
    );

    // The mountpoint reachability gate (the environmental fact above).
    let inspect = Command::new("docker")
        .args([
            "volume",
            "inspect",
            "--format",
            "{{.Mountpoint}}",
            &volume_name,
        ])
        .output()
        .expect("docker volume inspect");
    let mountpoint = String::from_utf8_lossy(&inspect.stdout).trim().to_string();
    if !Path::new(&mountpoint).exists() {
        skip(&format!(
            "the docker-reported mountpoint {mountpoint} is not reachable from the test process (the docker-data directory is not traversable here — Docker Desktop VMs and standard CI runners); the sidecar and pause-first proofs carry the capture round trip on such hosts"
        ));
        let _ = Command::new("docker")
            .args(["volume", "rm", &volume_name])
            .output();
        return;
    }

    // Write data INTO the volume through a throwaway container.
    let write = Command::new("docker")
        .args([
            "run",
            "--rm",
            "-v",
            &format!("{volume_name}:/data"),
            "alpine",
            "sh",
            "-c",
            "echo volume-payload > /data/vol.txt",
        ])
        .output()
        .expect("docker run");
    assert!(
        write.status.success(),
        "{}",
        String::from_utf8_lossy(&write.stderr)
    );

    append_database(
        &fixture.config,
        &format!(
            r#"
  volumes:
    - name: "{volume_name}"
      capture: direct
"#
        ),
    );

    vaultline()
        .args(["backup", "run", "--config"])
        .arg(&fixture.config)
        .env("VAULTLINE_TEST_PASSWORD", "test-password")
        .env("VAULTLINE_STATE_DIR", fixture.state_dir())
        .assert()
        .success();

    // The volume's content entered the repository through the resolved
    // mountpoint (/var/lib/docker/volumes/<name>/_data on the host).
    let ls = restic(&fixture.repo, &["ls", "latest"]);
    let listing = String::from_utf8_lossy(&ls.stdout);
    assert!(listing.contains("vol.txt"), "{listing}");
    assert!(listing.contains(volume_name.as_str()), "{listing}");

    let rm = Command::new("docker")
        .args(["volume", "rm", &volume_name])
        .output()
        .expect("docker volume rm");
    assert!(
        rm.status.success(),
        "{}",
        String::from_utf8_lossy(&rm.stderr)
    );
}

/// The sidecar capture end-to-end (Phase 8): the volume is copied out
/// through a read-only sidecar container, the snapshot's manifest
/// RECORDS the captured path, and the restore locates the bytes through
/// that record (never the restore host's resolution). A host-path
/// volume makes the disaster round (wipe → restore → data intact)
/// runnable on Desktop VMs and native Linux alike.
#[test]
#[ignore = "requires Docker: run with `cargo test -- --include-ignored` (docs/testing.md)"]
fn sidecar_capture_copies_the_volume_into_the_snapshot() {
    if restic_bin().is_none() {
        skip("restic not available");
        return;
    }
    if docker_available().is_none() {
        skip("docker not available");
        return;
    }
    let fixture = Fixture::new();
    let volume = fixture._dir.path().join("app-data");
    std::fs::create_dir_all(&volume).expect("volume dir");
    std::fs::write(volume.join("sessions.bin"), b"irreplaceable session state").expect("data");
    append_database(
        &fixture.config,
        &format!(
            r#"
  volumes:
    - name: "{volume}"
      capture: sidecar
      image: "alpine"
  restore:
    steps:
      - restore_volume: {{ volume: "{volume}" }}
"#,
            volume = volume.display().to_string().replace('\\', "/"),
        ),
    );

    vaultline()
        .args(["backup", "run", "--config"])
        .arg(&fixture.config)
        .env("VAULTLINE_TEST_PASSWORD", "test-password")
        .env("VAULTLINE_STATE_DIR", fixture.state_dir())
        .assert()
        .success()
        .stdout(predicate::str::contains("backup complete"));

    let state: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(fixture.state_dir().join("state.json")).expect("state file"),
    )
    .expect("state parses");
    let snapshot = &state["applications"]["thornwa"]["snapshots"][0];
    let volume_name = volume.display().to_string().replace('\\', "/");
    let entry = snapshot["source_manifest"]["entries"]
        .as_array()
        .expect("entries")
        .iter()
        .find(|e| e["name"] == volume_name)
        .expect("the volume has a manifest entry");
    assert_eq!(entry["kind"], "volume-sidecar");
    assert!(
        entry["path"].is_string(),
        "the captured path is recorded for the restore"
    );
    assert!(
        snapshot["restore_metadata"]["reconstructs"]
            .as_array()
            .expect("reconstructs")
            .iter()
            .any(|n| n.as_str() == Some(volume_name.as_str())),
        "the volume joins the reconstructs list"
    );
    assert!(
        snapshot["configuration_metadata"]["note"]
            .as_str()
            .expect("note")
            .contains("full capture declared"),
        "no declared-but-not-captured honesty note remains"
    );

    // The disaster round: destroy the volume, restore through the
    // recorded capture path, and find the bytes again.
    std::fs::remove_dir_all(&volume).expect("destroy the volume");
    std::fs::create_dir_all(&volume).expect("empty volume dir");
    let snapshot_id = snapshot["id"].as_str().expect("snapshot id");
    vaultline()
        .args(["restore", snapshot_id, "--config"])
        .arg(&fixture.config)
        .arg("--target")
        .arg(fixture._dir.path().join("restored"))
        .env("VAULTLINE_TEST_PASSWORD", "test-password")
        .env("VAULTLINE_STATE_DIR", fixture.state_dir())
        .assert()
        .success();
    let restored = std::fs::read(volume.join("sessions.bin")).expect("restored data");
    assert_eq!(restored, b"irreplaceable session state");
}

/// The pause-first capture end-to-end (Phase 8): the writer container
/// is paused around a direct capture and — the CRITICAL property — is
/// unpaused again afterwards, verified by the engine's own state.
#[test]
#[ignore = "requires Docker: run with `cargo test -- --include-ignored` (docs/testing.md)"]
fn pause_first_capture_pauses_and_unpauses_the_writer() {
    if restic_bin().is_none() {
        skip("restic not available");
        return;
    }
    if docker_available().is_none() {
        skip("docker not available");
        return;
    }
    let fixture = Fixture::new();
    let volume = fixture._dir.path().join("writer-data");
    std::fs::create_dir_all(&volume).expect("volume dir");
    std::fs::write(volume.join("journal.txt"), "consistent bytes").expect("data");
    let writer = format!("vl-writer-{}", std::process::id());
    let cleanup = |writer: &str| {
        let _ = Command::new("docker").args(["rm", "-f", writer]).output();
    };
    cleanup(&writer);
    let started = Command::new("docker")
        .args(["run", "-d", "--name", &writer, "alpine", "sleep", "300"])
        .output()
        .expect("docker run");
    assert!(started.status.success(), "writer starts: {:?}", started);

    append_database(
        &fixture.config,
        &format!(
            r#"
  volumes:
    - name: "{volume}"
      capture: pause-first
      container: "{writer}"
  restore:
    steps:
      - restore_volume: {{ volume: "{volume}" }}
"#,
            volume = volume.display().to_string().replace('\\', "/"),
        ),
    );

    vaultline()
        .args(["backup", "run", "--config"])
        .arg(&fixture.config)
        .env("VAULTLINE_TEST_PASSWORD", "test-password")
        .env("VAULTLINE_STATE_DIR", fixture.state_dir())
        .assert()
        .success()
        .stdout(predicate::str::contains("backup complete"));

    // The writer must be unpaused and running again — the pause window
    // spans the capture, never beyond it.
    let state = Command::new("docker")
        .args([
            "inspect",
            "--format",
            "{{.State.Paused}} {{.State.Running}}",
            &writer,
        ])
        .output()
        .expect("docker inspect");
    assert!(
        state.status.success() && String::from_utf8_lossy(&state.stdout).trim() == "false true",
        "the writer is unpaused and running after the capture: {:?}",
        String::from_utf8_lossy(&state.stdout)
    );

    let state_file: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(fixture.state_dir().join("state.json")).expect("state file"),
    )
    .expect("state parses");
    let snapshot = &state_file["applications"]["thornwa"]["snapshots"][0];
    let volume_name = volume.display().to_string().replace('\\', "/");
    let entry = snapshot["source_manifest"]["entries"]
        .as_array()
        .expect("entries")
        .iter()
        .find(|e| e["name"] == volume_name)
        .expect("the volume has a manifest entry");
    assert_eq!(entry["kind"], "volume-pause-first");
    assert!(entry["path"].is_string(), "the captured path is recorded");

    // The disaster round as well: wipe, restore through the record.
    std::fs::remove_dir_all(&volume).expect("destroy the volume");
    std::fs::create_dir_all(&volume).expect("empty volume dir");
    let snapshot_id = snapshot["id"].as_str().expect("snapshot id");
    vaultline()
        .args(["restore", snapshot_id, "--config"])
        .arg(&fixture.config)
        .arg("--target")
        .arg(fixture._dir.path().join("restored"))
        .env("VAULTLINE_TEST_PASSWORD", "test-password")
        .env("VAULTLINE_STATE_DIR", fixture.state_dir())
        .assert()
        .success();
    let restored = std::fs::read(volume.join("journal.txt")).expect("restored data");
    assert_eq!(restored, b"consistent bytes");
    cleanup(&writer);
}

/// The pause guard's CRITICAL property: when the capture FAILS after
/// the pause, the container is still unpaused (a backup error must
/// never leave a production container paused).
#[test]
#[ignore = "requires Docker: run with `cargo test -- --include-ignored` (docs/testing.md)"]
fn pause_guard_unpauses_even_when_the_capture_fails() {
    if restic_bin().is_none() {
        skip("restic not available");
        return;
    }
    if docker_available().is_none() {
        skip("docker not available");
        return;
    }
    let fixture = Fixture::new();
    let writer = format!("vl-writer-fail-{}", std::process::id());
    let _ = Command::new("docker").args(["rm", "-f", &writer]).output();
    let started = Command::new("docker")
        .args(["run", "-d", "--name", &writer, "alpine", "sleep", "300"])
        .output()
        .expect("docker run");
    assert!(started.status.success(), "writer starts: {:?}", started);

    // The volume name resolves to nothing: not an existing path, not a
    // docker volume — the capture errors AFTER the pause engaged.
    let missing = fixture._dir.path().join("missing-volume");
    append_database(
        &fixture.config,
        &format!(
            r#"
  volumes:
    - name: "{missing}"
      capture: pause-first
      container: "{writer}"
"#,
            missing = missing.display().to_string().replace('\\', "/"),
        ),
    );

    vaultline()
        .args(["backup", "run", "--config"])
        .arg(&fixture.config)
        .env("VAULTLINE_TEST_PASSWORD", "test-password")
        .env("VAULTLINE_STATE_DIR", fixture.state_dir())
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            missing.display().to_string().replace('\\', "/"),
        ));

    // The guard dropped on the error path — the writer is unpaused.
    let state = Command::new("docker")
        .args([
            "inspect",
            "--format",
            "{{.State.Paused}} {{.State.Running}}",
            &writer,
        ])
        .output()
        .expect("docker inspect");
    assert!(
        state.status.success() && String::from_utf8_lossy(&state.stdout).trim() == "false true",
        "the writer is unpaused even though the capture failed: {:?}",
        String::from_utf8_lossy(&state.stdout)
    );
    let _ = Command::new("docker").args(["rm", "-f", &writer]).output();
}

/// A pg_dump that exits 0 with garbage output fails at CAPTURE time (the
/// PGDMP signature check — the 1.0-finalization finding): a backup never
/// records a silently-useless dump. No restic/Docker needed: the dump
/// runs before the engine is involved.
#[test]
fn garbage_pgdump_output_fails_the_capture() {
    let dir = tempfile::tempdir().expect("tempdir");
    let config = dir.path().join("vaultline.yml");
    std::fs::write(
        &config,
        format!(
            r#"
application:
  name: thornwa
  databases:
    - name: main
      kind: postgresql
      url_env: TEST_DATABASE_URL
      consistency:
        logical:
          format: custom
  storage:
    kind: local
    path: "{repos}"
    password_env: VAULTLINE_TEST_PASSWORD
  retention:
    keep_last: 1
  verification:
    level: 1
"#,
            repos = dir
                .path()
                .join("repos")
                .display()
                .to_string()
                .replace('\\', "/"),
        ),
    )
    .expect("config");

    // The fake dump tool: exits 0, prints garbage (platform-conditional
    // shim — the same pattern the mariadb round trip uses).
    #[cfg(windows)]
    let shim = {
        let shim = dir.path().join("garbage_pgdump.cmd");
        std::fs::write(
            &shim,
            "@echo off\r\necho this is not a dump\r\nexit /b 0\r\n",
        )
        .expect("shim");
        shim
    };
    #[cfg(unix)]
    let shim = {
        let shim = dir.path().join("garbage_pgdump");
        std::fs::write(&shim, "#!/bin/sh\necho this is not a dump\nexit 0\n").expect("shim");
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        shim
    };

    vaultline()
        .args(["backup", "run", "--config"])
        .arg(&config)
        .env("VAULTLINE_TEST_PASSWORD", "test-password")
        .env("VAULTLINE_STATE_DIR", dir.path().join("state"))
        .env("TEST_DATABASE_URL", "postgresql://u:p@127.0.0.1:5432/db")
        .env("VAULTLINE_PGDUMP", &shim)
        .assert()
        .failure()
        .code(1)
        .stderr(predicate::str::contains("PGDMP"));
}

/// A STOPPED writer is already quiescent — pause-first proceeds with a
/// note instead of failing on the un-pausable container (evidence from
/// the engine's state, never stderr-message matching).
#[test]
#[ignore = "requires Docker: run with `cargo test -- --include-ignored` (docs/testing.md)"]
fn pause_first_proceeds_when_the_writer_is_stopped() {
    if restic_bin().is_none() {
        skip("restic not available");
        return;
    }
    if docker_available().is_none() {
        skip("docker not available");
        return;
    }
    let fixture = Fixture::new();
    let volume = fixture._dir.path().join("stopped-writer-data");
    std::fs::create_dir_all(&volume).expect("volume dir");
    std::fs::write(volume.join("data.txt"), "quiescent bytes").expect("data");
    let writer = format!("vl-writer-stopped-{}", std::process::id());
    let _ = Command::new("docker").args(["rm", "-f", &writer]).output();
    let created = Command::new("docker")
        .args(["create", "--name", &writer, "alpine", "sleep", "300"])
        .output()
        .expect("docker create");
    assert!(created.status.success(), "writer created: {:?}", created);

    append_database(
        &fixture.config,
        &format!(
            r#"
  volumes:
    - name: "{volume}"
      capture: pause-first
      container: "{writer}"
"#,
            volume = volume.display().to_string().replace('\\', "/"),
        ),
    );

    vaultline()
        .args(["backup", "run", "--config"])
        .arg(&fixture.config)
        .env("VAULTLINE_TEST_PASSWORD", "test-password")
        .env("VAULTLINE_STATE_DIR", fixture.state_dir())
        .assert()
        .success()
        .stderr(predicate::str::contains("quiescent"));
    let _ = Command::new("docker").args(["rm", "-f", &writer]).output();
}

/// A missing pg_dump dependency fails with a message naming the tool and
/// the override variable (no restic/Docker needed — the dump runs first).
#[test]
fn missing_pgdump_dependency_is_named() {
    let dir = tempfile::tempdir().expect("tempdir");
    let config = dir.path().join("vaultline.yml");
    std::fs::write(
        &config,
        format!(
            r#"
application:
  name: thornwa
  databases:
    - name: main
      kind: postgresql
      url_env: TEST_DATABASE_URL
      consistency:
        logical:
          format: custom
  storage:
    kind: local
    path: "{repos}"
    password_env: VAULTLINE_TEST_PASSWORD
  retention:
    keep_last: 1
  verification:
    level: 1
"#,
            repos = dir
                .path()
                .join("repos")
                .display()
                .to_string()
                .replace('\\', "/"),
        ),
    )
    .expect("config");

    vaultline()
        .args(["backup", "run", "--config"])
        .arg(&config)
        .env("VAULTLINE_TEST_PASSWORD", "test-password")
        .env("VAULTLINE_STATE_DIR", dir.path().join("state"))
        .env("TEST_DATABASE_URL", "postgresql://u:p@127.0.0.1:5432/db")
        .env("VAULTLINE_PGDUMP", dir.path().join("no-such-pgdump"))
        .assert()
        .failure()
        .code(1)
        .stderr(predicate::str::contains("does not exist"))
        .stderr(predicate::str::contains("VAULTLINE_PGDUMP"));
}

/// The reverse-sidecar volume restore (the 1.0-finalization DR-proof
/// finding): on hosts where the docker-reported mountpoint is NOT
/// reachable (Docker Desktop), restore_volume lands the bytes INSIDE
/// the volume through a throwaway container — never at a phantom host
/// path. The round trip: a named volume with content → sidecar capture
/// → wipe the volume → restore → the content is back in the volume
/// (verified through a read-only container, not the host filesystem).
#[test]
#[ignore = "requires Docker: run with `cargo test -- --include-ignored` (docs/testing.md)"]
fn docker_volume_restores_through_the_reverse_sidecar() {
    if restic_bin().is_none() {
        skip("restic not available");
        return;
    }
    if docker_available().is_none() {
        skip("docker not available");
        return;
    }
    let fixture = Fixture::new();
    let volume = format!("vl-dr-{}", std::process::id());
    let _ = Command::new("docker")
        .args(["volume", "rm", &volume])
        .output();
    let created = Command::new("docker")
        .args(["volume", "create", &volume])
        .output()
        .expect("docker volume create");
    assert!(created.status.success(), "volume created");

    // Seed the volume through a throwaway container.
    let seed = Command::new("docker")
        .args([
            "run",
            "--rm",
            "-v",
            &format!("{volume}:/v:rw"),
            "alpine",
            "sh",
            "-c",
            "echo payload > /v/data.txt",
        ])
        .output()
        .expect("docker run");
    assert!(seed.status.success(), "volume seeded");

    append_database(
        &fixture.config,
        &format!(
            r#"
  volumes:
    - name: "{volume}"
      capture: sidecar
  restore:
    steps:
      - restore_volume: {{ volume: "{volume}" }}
"#,
        ),
    );

    vaultline()
        .args(["backup", "run", "--config"])
        .arg(&fixture.config)
        .env("VAULTLINE_TEST_PASSWORD", "test-password")
        .env("VAULTLINE_STATE_DIR", fixture.state_dir())
        .assert()
        .success()
        .stdout(predicate::str::contains("backup complete"));

    // Wipe the volume: the disaster.
    let wipe = Command::new("docker")
        .args([
            "run",
            "--rm",
            "-v",
            &format!("{volume}:/v:rw"),
            "alpine",
            "rm",
            "/v/data.txt",
        ])
        .output()
        .expect("docker run");
    assert!(wipe.status.success(), "volume wiped");

    vaultline()
        .args(["restore", "latest", "--config"])
        .arg(&fixture.config)
        .arg("--target")
        .arg(fixture._dir.path().join("restore-target"))
        .env("VAULTLINE_TEST_PASSWORD", "test-password")
        .env("VAULTLINE_STATE_DIR", fixture.state_dir())
        .assert()
        .success()
        .stdout(predicate::str::contains("restore complete"));

    // The content is back INSIDE the volume (read through a container).
    let read_back = Command::new("docker")
        .args([
            "run",
            "--rm",
            "-v",
            &format!("{volume}:/v:ro"),
            "alpine",
            "cat",
            "/v/data.txt",
        ])
        .output()
        .expect("docker run");
    assert_eq!(
        String::from_utf8_lossy(&read_back.stdout).trim(),
        "payload",
        "the volume's content is restored: {}",
        String::from_utf8_lossy(&read_back.stderr)
    );
    let _ = Command::new("docker")
        .args(["volume", "rm", &volume])
        .output();
}

/// Run `sh -c <script>` in a throwaway container with the volume at /v.
fn in_volume(volume: &str, mode: &str, script: &str) -> std::process::Output {
    Command::new("docker")
        .args([
            "run",
            "--rm",
            "-v",
            &format!("{volume}:/v:{mode}"),
            "alpine",
            "sh",
            "-c",
            script,
        ])
        .output()
        .expect("docker run")
}

/// Audit M9: a volume restore onto a FRESH host (the volume does not exist
/// yet) failed at `docker volume inspect` before copying anything. The
/// declared image is used by the restore containers too.
#[test]
#[ignore = "requires Docker: run with `cargo test -- --include-ignored` (docs/testing.md)"]
fn a_docker_volume_restores_onto_a_fresh_host() {
    if restic_bin().is_none() {
        skip("restic not available");
        return;
    }
    if docker_available().is_none() {
        skip("docker not available");
        return;
    }
    let fixture = Fixture::new();
    let volume = format!("vl-fresh-{}", std::process::id());
    let _ = Command::new("docker")
        .args(["volume", "rm", &volume])
        .output();
    assert!(
        in_volume(&volume, "rw", "echo payload > /v/data.txt")
            .status
            .success()
    );
    append_database(
        &fixture.config,
        &format!(
            r#"
  volumes:
    - name: "{volume}"
      capture: sidecar
      image: alpine:3.20
  restore:
    steps:
      - restore_volume: {{ volume: "{volume}" }}
"#,
        ),
    );
    vaultline()
        .args(["backup", "run", "--config"])
        .arg(&fixture.config)
        .env("VAULTLINE_TEST_PASSWORD", "test-password")
        .env("VAULTLINE_STATE_DIR", fixture.state_dir())
        .assert()
        .success();

    // The fresh host: the volume itself is gone.
    let removed = Command::new("docker")
        .args(["volume", "rm", &volume])
        .output()
        .expect("rm");
    assert!(
        removed.status.success(),
        "{}",
        String::from_utf8_lossy(&removed.stderr)
    );

    vaultline()
        .args(["restore", "latest", "--config"])
        .arg(&fixture.config)
        .arg("--target")
        .arg(fixture._dir.path().join("restore-target"))
        .env("VAULTLINE_TEST_PASSWORD", "test-password")
        .env("VAULTLINE_STATE_DIR", fixture.state_dir())
        .assert()
        .success()
        .stdout(predicate::str::contains("restore complete"));
    let read_back = in_volume(&volume, "ro", "cat /v/data.txt");
    assert_eq!(String::from_utf8_lossy(&read_back.stdout).trim(), "payload");
    let _ = Command::new("docker")
        .args(["volume", "rm", &volume])
        .output();
}

/// Found during the 2.0.2 M9 work: the L6 rehearsal mirrors path targets
/// under its root, but restored docker volumes into the LIVE volume. A
/// rehearsal must never touch production.
#[test]
#[ignore = "requires Docker: run with `cargo test -- --include-ignored` (docs/testing.md)"]
fn an_l6_rehearsal_never_writes_into_the_live_docker_volume() {
    if restic_bin().is_none() {
        skip("restic not available");
        return;
    }
    if docker_available().is_none() {
        skip("docker not available");
        return;
    }
    let fixture = Fixture::new();
    let volume = format!("vl-rehearse-{}", std::process::id());
    let _ = Command::new("docker")
        .args(["volume", "rm", &volume])
        .output();
    assert!(
        in_volume(&volume, "rw", "echo payload > /v/data.txt")
            .status
            .success()
    );
    let rehearsal_root = fixture._dir.path().join("rehearsal");
    std::fs::create_dir_all(&rehearsal_root).expect("rehearsal root");
    let contents = std::fs::read_to_string(&fixture.config)
        .expect("config")
        .replace("level: 2", "level: 6");
    std::fs::write(&fixture.config, contents).expect("config");
    append_database(
        &fixture.config,
        &format!(
            r#"
  volumes:
    - name: "{volume}"
      capture: sidecar
  rehearsal:
    target: "{root}"
  restore:
    steps:
      - restore_volume: {{ volume: "{volume}" }}
"#,
            root = rehearsal_root.display().to_string().replace('\\', "/"),
        ),
    );
    vaultline()
        .args(["backup", "run", "--config"])
        .arg(&fixture.config)
        .env("VAULTLINE_TEST_PASSWORD", "test-password")
        .env("VAULTLINE_STATE_DIR", fixture.state_dir())
        .assert()
        .success();

    // Production loses the file after the backup; the rehearsal must not
    // put it back there.
    assert!(in_volume(&volume, "rw", "rm /v/data.txt").status.success());
    vaultline()
        .args(["backup", "verify", "latest", "--config"])
        .arg(&fixture.config)
        .env("VAULTLINE_TEST_PASSWORD", "test-password")
        .env("VAULTLINE_STATE_DIR", fixture.state_dir())
        .assert()
        .success();

    let live = in_volume(&volume, "ro", "ls /v");
    assert_eq!(
        String::from_utf8_lossy(&live.stdout).trim(),
        "",
        "the rehearsal wrote into the live volume"
    );
    assert!(
        find_file(&rehearsal_root, "data.txt").is_some(),
        "the rehearsal mirror holds the volume's content"
    );
    let _ = Command::new("docker")
        .args(["volume", "rm", &volume])
        .output();
}

fn sqlite_block(path: &Path) -> String {
    format!(
        r#"
  databases:
    - name: appdb
      kind: sqlite
      path: "{}"
      consistency:
        logical:
          format: sql
"#,
        path.display().to_string().replace('\\', "/")
    )
}

fn backup_run(fixture: &Fixture) -> assert_cmd::assert::Assert {
    vaultline()
        .args(["backup", "run", "--config"])
        .arg(&fixture.config)
        .env("VAULTLINE_TEST_PASSWORD", "test-password")
        .env("VAULTLINE_STATE_DIR", fixture.state_dir())
        .assert()
}

/// Audit H4 (reproduced 2026-12-24): sqlite3 creates a missing database
/// on open, so a wrong path backed up an EMPTY database, reported "backup
/// complete", and left a 0-byte file at the live path. A path that does
/// not exist — or is not a file — now fails the backup and creates nothing.
#[test]
fn a_missing_or_non_file_sqlite_path_fails_and_creates_nothing() {
    if restic_bin().is_none() || sqlite3_bin().is_none() {
        skip("restic or sqlite3 not available");
        return;
    }
    for shape in ["missing", "directory"] {
        let fixture = Fixture::new();
        let db_path = fixture._dir.path().join("data").join("app.sqlite");
        if shape == "directory" {
            std::fs::create_dir_all(&db_path).expect("a directory where the db should be");
        }
        append_database(&fixture.config, &sqlite_block(&db_path));

        backup_run(&fixture)
            .failure()
            .stderr(predicate::str::contains("nothing was backed up"))
            .stdout(predicate::str::contains("backup complete").not());
        match shape {
            "missing" => assert!(!db_path.exists(), "no file may appear at the live path"),
            _ => assert!(db_path.is_dir(), "the directory is left untouched"),
        }
        assert!(
            !fixture.state_dir().join("state.json").exists(),
            "{shape}: no snapshot may be recorded"
        );
    }
}

/// Audit H6: a files source's `*.db` exclude (meant for a live SQLite
/// file among the uploads) also excluded the `<name>.db` dump, while the
/// snapshot still recorded the database. Excludes are scoped to their own
/// source's paths now: the live file stays out, the dump goes in.
#[test]
fn a_files_exclude_never_drops_a_database_dump() {
    if restic_bin().is_none() || sqlite3_bin().is_none() {
        skip("restic or sqlite3 not available");
        return;
    }
    let fixture = Fixture::new();
    let uploads = fixture._dir.path().join("uploads");
    std::fs::write(uploads.join("scratch.db"), "an excluded live file").expect("file");
    let db_path = fixture._dir.path().join("app.sqlite");
    let create = sqlite3(&[
        db_path.to_str().expect("utf8"),
        "CREATE TABLE t(x INTEGER); INSERT INTO t VALUES (1);",
    ]);
    assert!(create.status.success(), "sqlite3 create failed");
    let config = std::fs::read_to_string(&fixture.config).expect("config");
    let config = config.replacen(
        "\n  storage:",
        "\n        excludes: [\"*.db\"]\n  storage:",
        1,
    );
    std::fs::write(&fixture.config, config + &sqlite_block(&db_path)).expect("config");

    backup_run(&fixture)
        .success()
        .stdout(predicate::str::contains("backup complete"));
    let listing = restic(&fixture.repo, &["ls", "latest"]);
    let listing = String::from_utf8_lossy(&listing.stdout);
    assert!(
        listing.contains("appdb.db"),
        "the dump is in the snapshot:\n{listing}"
    );
    assert!(
        !listing.contains("scratch.db"),
        "the excluded upload stays out:\n{listing}"
    );
    assert!(listing.contains("hello.txt"), "{listing}");
}
