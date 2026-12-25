//! Operations integration tests (Phase 5): prune, schedule due-ness,
//! doctor, status, and the systemd timer generation — against the real
//! restic binary. Gated on restic availability exactly like tests/backup.rs.

mod support;
use support::skip;

use std::path::{Path, PathBuf};
use std::process::Command;

use predicates::prelude::*;

fn restic_bin() -> Option<PathBuf> {
    if let Some(bin) = std::env::var_os("VAULTLINE_RESTIC_BIN") {
        let path = PathBuf::from(bin);
        return path.is_file().then_some(path);
    }
    let output = Command::new("restic").arg("version").output().ok()?;
    output.status.success().then(|| PathBuf::from("restic"))
}

fn vaultline() -> assert_cmd::Command {
    assert_cmd::Command::cargo_bin("vaultline").expect("binary built by cargo")
}

fn op_cmd() -> Option<assert_cmd::Command> {
    restic_bin().map(|_| vaultline())
}

/// The fixture: a config with a daily backup schedule, a weekday
/// verification schedule, keep_last 2 retention, one files source.
const CONFIG: &str = r#"
application:
  name: thornwa
  schedule: "0 3 * * *"
  sources:
    files:
      - name: uploads
        paths: ["{uploads}"]
  storage:
    kind: local
    path: "{repo_parent}"
    password_env: VAULTLINE_TEST_PASSWORD
  retention:
    keep_last: 2
  verification:
    level: 3
    schedule: "0 3 * * 1"
  restore:
    steps:
      - restore_files: { source: uploads, target: /srv/thornwa/uploads }
"#;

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
        let contents = CONFIG
            .replace("{uploads}", &yaml_path(&uploads))
            .replace("{repo_parent}", &yaml_path(&repo_parent));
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

    fn envs<'a>(&self, cmd: &'a mut assert_cmd::Command) -> &'a mut assert_cmd::Command {
        cmd.env("VAULTLINE_TEST_PASSWORD", "test-password")
            .env("VAULTLINE_STATE_DIR", self.state_dir())
    }

    fn backup(&self) {
        let mut cmd = vaultline();
        self.envs(&mut cmd);
        cmd.args(["backup", "run", "--config"])
            .arg(&self.config)
            .assert()
            .success();
    }

    fn restic(&self, args: &[&str]) -> std::process::Output {
        let bin = restic_bin().expect("restic present (test is gated)");
        Command::new(bin)
            .arg("-r")
            .arg(&self.repo)
            .args(args)
            .env("RESTIC_PASSWORD", "test-password")
            .output()
            .expect("restic runs")
    }

    fn engine_snapshot_count(&self) -> usize {
        let out = self.restic(&["--json", "snapshots"]);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let values: Vec<serde_json::Value> = String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line.trim()).ok())
            .flat_map(|value| match value {
                serde_json::Value::Array(items) => items,
                other => vec![other],
            })
            .collect();
        values.len()
    }
}

/// Dry-run explains every decision and changes nothing.
#[test]
fn prune_dry_run_explains_and_changes_nothing() {
    let Some(mut cmd) = op_cmd() else {
        skip("restic not available (VAULTLINE_RESTIC_BIN or PATH)");
        return;
    };
    let fixture = Fixture::new();
    for _ in 0..3 {
        fixture.backup();
    }
    assert_eq!(fixture.engine_snapshot_count(), 3);

    cmd.args(["backup", "prune", "--config"])
        .arg(&fixture.config);
    fixture.envs(&mut cmd);
    cmd.assert()
        .success()
        .stdout(predicate::str::contains("KEEP"))
        .stdout(predicate::str::contains("FORGET"))
        .stdout(predicate::str::contains("keep_last"))
        .stdout(predicate::str::contains("dry run — nothing changed"));

    // Nothing changed: the engine still holds all three snapshots, and no
    // prune is recorded in state.
    assert_eq!(fixture.engine_snapshot_count(), 3);
    let state: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(fixture.state_dir().join("state.json")).expect("state"),
    )
    .expect("json");
    assert_eq!(
        state["applications"]["thornwa"]["operations"]["prunes"]
            .as_array()
            .expect("prunes array")
            .len(),
        0
    );
}

/// --json carries the full plan with reasons.
#[test]
fn prune_json_payload_carries_decisions() {
    let Some(mut cmd) = op_cmd() else {
        skip("restic not available (VAULTLINE_RESTIC_BIN or PATH)");
        return;
    };
    let fixture = Fixture::new();
    fixture.backup();

    cmd.args(["backup", "prune", "--config"])
        .arg(&fixture.config)
        .arg("--json");
    fixture.envs(&mut cmd);
    let out = cmd.output().expect("runs");
    assert!(out.status.success());
    let payload: serde_json::Value = serde_json::from_slice(&out.stdout).expect("json");
    assert_eq!(payload["kept"], 1);
    assert_eq!(payload["to_forget"], 0);
    assert_eq!(payload["applied"], false);
    assert_eq!(payload["plan"][0]["action"], "keep");
    assert!(
        payload["plan"][0]["reasons"][0]
            .as_str()
            .expect("reason")
            .contains("keep_last")
    );
}

/// --apply forgets what the policy does not keep, prunes the repository,
/// records the outcome — and is idempotent on re-run.
#[test]
fn prune_apply_forgets_records_and_is_idempotent() {
    let Some(mut cmd) = op_cmd() else {
        skip("restic not available (VAULTLINE_RESTIC_BIN or PATH)");
        return;
    };
    let fixture = Fixture::new();
    for _ in 0..3 {
        fixture.backup();
    }
    assert_eq!(fixture.engine_snapshot_count(), 3);

    cmd.args(["backup", "prune", "--config"])
        .arg(&fixture.config)
        .arg("--apply");
    fixture.envs(&mut cmd);
    cmd.assert()
        .success()
        .stdout(predicate::str::contains("prune applied"))
        .stdout(predicate::str::contains("1 snapshot(s) forgotten, 2 kept"));

    // keep_last 2 over three snapshots: two engine snapshots remain.
    assert_eq!(fixture.engine_snapshot_count(), 2);

    let state_path = fixture.state_dir().join("state.json");
    let state: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&state_path).expect("state")).expect("json");
    let prunes = state["applications"]["thornwa"]["operations"]["prunes"]
        .as_array()
        .expect("prunes array");
    assert_eq!(prunes.len(), 1, "one applied prune recorded");
    assert_eq!(prunes[0]["forgotten"].as_array().expect("ids").len(), 1);
    assert_eq!(prunes[0]["kept"], 2);
    assert!(
        state["applications"]["thornwa"]["operations"]["last_prune_at"]
            .as_str()
            .is_some()
    );

    // Idempotent: the forgotten ids no longer exist in the engine, so a
    // second apply forgets nothing. It advances last_prune_at but adds no
    // record: one per no-op run grew the state file without bound (audit
    // Low, changed in 2.0.2).
    let first_prune_at = state["applications"]["thornwa"]["operations"]["last_prune_at"]
        .as_str()
        .expect("last_prune_at")
        .to_string();
    let mut again = vaultline();
    fixture.envs(&mut again);
    again
        .args(["backup", "prune", "--config"])
        .arg(&fixture.config)
        .arg("--apply")
        .assert()
        .success()
        .stdout(predicate::str::contains("0 snapshot(s) forgotten, 2 kept"));
    assert_eq!(fixture.engine_snapshot_count(), 2);
    let state: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&state_path).expect("state")).expect("json");
    assert_eq!(
        state["applications"]["thornwa"]["operations"]["prunes"]
            .as_array()
            .expect("prunes")
            .len(),
        1,
        "a no-op apply adds no prune record"
    );
    let second_prune_at = state["applications"]["thornwa"]["operations"]["last_prune_at"]
        .as_str()
        .expect("last_prune_at");
    assert!(
        second_prune_at > first_prune_at.as_str(),
        "the run is still noted"
    );
}

/// schedule run executes the due backup + verification, records the
/// bookkeeping, and a second immediate run finds nothing due.
#[test]
fn schedule_run_executes_due_jobs_once() {
    let Some(mut cmd) = op_cmd() else {
        skip("restic not available (VAULTLINE_RESTIC_BIN or PATH)");
        return;
    };
    let fixture = Fixture::new();

    // Never ran: both jobs are due immediately.
    cmd.args(["schedule", "run", "--config"])
        .arg(&fixture.config);
    fixture.envs(&mut cmd);
    cmd.assert()
        .success()
        .stdout(predicate::str::contains("backup due"))
        .stdout(predicate::str::contains("verification due"))
        .stdout(predicate::str::contains("verifying latest"));

    // The backup landed a snapshot; the verification bookkeeping recorded
    // the attempt; verify raised the recorded level to L3.
    let state_path = fixture.state_dir().join("state.json");
    let state: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&state_path).expect("state")).expect("json");
    assert_eq!(
        state["applications"]["thornwa"]["snapshots"]
            .as_array()
            .expect("snapshots")
            .len(),
        1
    );
    assert!(
        state["applications"]["thornwa"]["operations"]["last_verify_at"]
            .as_str()
            .is_some()
    );
    assert_eq!(
        state["applications"]["thornwa"]["snapshots"][0]["integrity"]["highest_verified_level"],
        "L3"
    );

    // The next occurrences are in the future — nothing due now.
    let mut again = vaultline();
    fixture.envs(&mut again);
    again
        .args(["schedule", "run", "--config"])
        .arg(&fixture.config)
        .assert()
        .success()
        .stdout(predicate::str::contains("nothing due"));
    assert_eq!(
        state["applications"]["thornwa"]["snapshots"]
            .as_array()
            .expect("snapshots")
            .len(),
        1
    );
}

/// doctor reports a healthy environment as all-ok (exit 0) and a broken
/// one with a failing check (exit 1).
#[test]
fn doctor_reports_health_and_failures() {
    let Some(mut cmd) = op_cmd() else {
        skip("restic not available (VAULTLINE_RESTIC_BIN or PATH)");
        return;
    };
    let fixture = Fixture::new();
    fixture.backup();

    // Healthy: config ok, restic ok, state ok, storage ok (password set,
    // the repository exists after the backup).
    cmd.args(["doctor", "--config"]).arg(&fixture.config);
    fixture.envs(&mut cmd);
    cmd.assert()
        .success()
        .stdout(predicate::str::contains("healthy"))
        .stdout(predicate::str::contains("ok\tconfig"))
        .stdout(predicate::str::contains("ok\trestic"))
        .stdout(predicate::str::contains("ok\tstorage"));

    // Broken restic override: the restic check fails and the exit code is 1.
    let mut broken = vaultline();
    fixture.envs(&mut broken);
    broken
        .args(["doctor", "--config"])
        .arg(&fixture.config)
        .env(
            "VAULTLINE_RESTIC_BIN",
            fixture._dir.path().join("no-such-restic"),
        )
        .assert()
        .failure()
        .code(1)
        .stdout(predicate::str::contains("error\trestic"));
}

/// A storage setup error (here: the FTP password variable is unset) is a
/// failed storage check in a complete report, not an aborted doctor run.
#[test]
fn doctor_reports_a_storage_setup_error_as_a_failed_check() {
    let Some(mut cmd) = op_cmd() else {
        skip("restic not available (VAULTLINE_RESTIC_BIN or PATH)");
        return;
    };
    let fixture = Fixture::new();
    let ftp = CONFIG
        .replace(
            "    kind: local\n    path: \"{repo_parent}\"",
            "    kind: ftp\n    host: 127.0.0.1\n    port: 21\n    user: backup\n    ftp_password_env: VAULTLINE_TEST_UNSET_FTP_PASSWORD\n    path: backups\n    tls: explicit",
        )
        .replace(
            "{uploads}",
            &fixture._dir.path().display().to_string().replace('\\', "/"),
        );
    assert!(
        ftp.contains("kind: ftp"),
        "the fixture storage block changed"
    );
    std::fs::write(&fixture.config, ftp).expect("config");

    cmd.args(["doctor", "--config"]).arg(&fixture.config);
    fixture.envs(&mut cmd);
    cmd.env_remove("VAULTLINE_TEST_UNSET_FTP_PASSWORD")
        .assert()
        .failure()
        .code(1)
        .stdout(predicate::str::contains("ok\tconfig"))
        .stdout(predicate::str::contains("error\tstorage"))
        .stdout(predicate::str::contains(
            "VAULTLINE_TEST_UNSET_FTP_PASSWORD",
        ));
}

/// doctor --json carries the per-check statuses.
#[test]
fn doctor_json_payload_is_structured() {
    let Some(mut cmd) = op_cmd() else {
        skip("restic not available (VAULTLINE_RESTIC_BIN or PATH)");
        return;
    };
    let fixture = Fixture::new();
    fixture.backup();

    cmd.args(["doctor", "--config"])
        .arg(&fixture.config)
        .arg("--json");
    fixture.envs(&mut cmd);
    let out = cmd.output().expect("runs");
    assert!(out.status.success());
    let payload: serde_json::Value = serde_json::from_slice(&out.stdout).expect("json");
    assert_eq!(payload["healthy"], true);
    let checks = payload["checks"].as_array().expect("checks");
    assert!(
        checks
            .iter()
            .any(|c| c["name"] == "config" && c["status"] == "ok")
    );
    assert!(
        checks
            .iter()
            .any(|c| c["name"] == "storage" && c["status"] == "ok")
    );
}

/// status summarizes records, schedules, and the retention projection.
#[test]
fn status_summarizes_the_application() {
    let Some(mut cmd) = op_cmd() else {
        skip("restic not available (VAULTLINE_RESTIC_BIN or PATH)");
        return;
    };
    let fixture = Fixture::new();
    fixture.backup();

    cmd.args(["status", "--config"]).arg(&fixture.config);
    fixture.envs(&mut cmd);
    cmd.assert()
        .success()
        .stdout(predicate::str::contains("application: thornwa"))
        .stdout(predicate::str::contains("1 recorded, 0 pruned"))
        .stdout(predicate::str::contains("last backup:"))
        .stdout(predicate::str::contains("\"0 3 * * *\" — next occurrence"))
        .stdout(predicate::str::contains(
            "policy keeps 1, 0 would be forgotten",
        ));

    let mut json_cmd = vaultline();
    fixture.envs(&mut json_cmd);
    json_cmd
        .args(["status", "--config"])
        .arg(&fixture.config)
        .arg("--json")
        .assert()
        .success();
    let payload: serde_json::Value =
        serde_json::from_slice(&json_cmd.output().expect("runs").stdout).expect("json");
    assert_eq!(payload["snapshots"]["recorded"], 1);
    assert_eq!(payload["retention"]["projected_kept"], 1);
}

/// timer generate writes the service/timer pairs with translated
/// OnCalendar values; without schedules it refuses.
#[test]
fn timer_generate_writes_unit_files() {
    let Some(mut cmd) = op_cmd() else {
        skip("restic not available (VAULTLINE_RESTIC_BIN or PATH)");
        return;
    };
    let fixture = Fixture::new();
    let out_dir = fixture._dir.path().join("units");

    cmd.args(["timer", "generate", "--config"])
        .arg(&fixture.config)
        .arg("--out")
        .arg(&out_dir);
    fixture.envs(&mut cmd);
    // A distinctive secret in the generating shell must never reach a unit.
    cmd.env("VAULTLINE_TEST_PASSWORD", "unit-Secret-UNIQUE-7731");
    cmd.assert()
        .success()
        .stdout(predicate::str::contains(
            "VAULTLINE_TEST_PASSWORD from /etc/vaultline/thornwa.env",
        ))
        .stdout(predicate::str::contains("unit-Secret-UNIQUE-7731").not());

    let service =
        std::fs::read_to_string(out_dir.join("vaultline-thornwa.service")).expect("service");
    let timer = std::fs::read_to_string(out_dir.join("vaultline-thornwa.timer")).expect("timer");
    let verify_service = std::fs::read_to_string(out_dir.join("vaultline-thornwa-verify.service"))
        .expect("verify service");
    let verify_timer = std::fs::read_to_string(out_dir.join("vaultline-thornwa-verify.timer"))
        .expect("verify timer");

    assert!(service.contains("ExecStart="), "{service}");
    assert!(service.contains("backup run --config"), "{service}");
    assert!(service.contains("[Service]\nType=oneshot"), "{service}");
    // Regression (audit H5): secrets come from a root-only env file.
    assert!(
        service.contains("\nEnvironmentFile=-/etc/vaultline/thornwa.env\n"),
        "{service}"
    );
    for unit in [&service, &timer, &verify_service, &verify_timer] {
        assert!(!unit.contains("unit-Secret-UNIQUE-7731"), "{unit}");
        assert!(!unit.contains("test-password"), "{unit}");
    }
    assert!(timer.contains("OnCalendar=*-*-* 3:0:00 UTC"), "{timer}");
    assert!(timer.contains("Persistent=true"), "{timer}");
    assert!(timer.contains("Unit=vaultline-thornwa.service"), "{timer}");
    assert!(timer.contains("WantedBy=timers.target"), "{timer}");
    assert!(
        verify_service.contains("backup verify latest"),
        "{verify_service}"
    );
    // "0 3 * * 1" is Monday (standard cron numbering, 0/7 = Sunday).
    assert!(
        verify_timer.contains("OnCalendar=Mon *-*-* 3:0:00 UTC"),
        "{verify_timer}"
    );

    // A definition without schedules has nothing to generate.
    let no_schedule_dir = fixture._dir.path().join("no-schedule");
    std::fs::create_dir_all(&no_schedule_dir).expect("dir");
    let mut config = std::fs::read_to_string(&fixture.config).expect("config");
    config = config.replace("  schedule: \"0 3 * * *\"\n", "");
    config = config.replace("    schedule: \"0 3 * * 1\"\n", "");
    let no_schedule_config = no_schedule_dir.join("vaultline.yml");
    std::fs::write(&no_schedule_config, config).expect("write");
    let mut refused = vaultline();
    fixture.envs(&mut refused);
    refused
        .args(["timer", "generate", "--config"])
        .arg(&no_schedule_config)
        .arg("--out")
        .arg(no_schedule_dir.join("units"))
        .assert()
        .failure()
        .code(2)
        .stderr(predicate::str::contains("no schedules declared"));

    // D-6: a credential source adds LoadCredential= to the services.
    let cred_dir = fixture._dir.path().join("credential");
    std::fs::create_dir_all(&cred_dir).expect("dir");
    let cred_config = cred_dir.join("vaultline.yml");
    let config = std::fs::read_to_string(&fixture.config)
        .expect("config")
        .replace(
            "password_env: VAULTLINE_TEST_PASSWORD",
            "password_credential: restic-pw",
        );
    std::fs::write(&cred_config, config).expect("write");
    let mut generate = vaultline();
    fixture.envs(&mut generate);
    generate
        .args(["timer", "generate", "--config"])
        .arg(&cred_config)
        .arg("--out")
        .arg(cred_dir.join("units"))
        .assert()
        .success();
    let cred_service = cred_dir.join("units").join("vaultline-thornwa.service");
    let service = std::fs::read_to_string(&cred_service).expect("service");
    assert!(
        service.contains("\nLoadCredential=restic-pw\n"),
        "{service}"
    );

    // Where systemd exists (the Linux CI job), it must accept what we
    // generate: the UTC calendar expressions and the unit files.
    #[cfg(target_os = "linux")]
    {
        let analyze = |args: &[&std::ffi::OsStr]| {
            std::process::Command::new("systemd-analyze")
                .args(args)
                .output()
        };
        match analyze(&["--version".as_ref()]) {
            Err(_) => skip("systemd-analyze not available"),
            Ok(_) => {
                for expr in ["*-*-* 3:0:00 UTC", "Mon *-*-* 3:0:00 UTC"] {
                    let out = analyze(&["calendar".as_ref(), expr.as_ref()]).expect("run");
                    assert!(
                        out.status.success(),
                        "systemd rejects {expr}: {}",
                        String::from_utf8_lossy(&out.stderr)
                    );
                }
                let units: Vec<std::path::PathBuf> = ["service", "timer"]
                    .iter()
                    .map(|ext| out_dir.join(format!("vaultline-thornwa.{ext}")))
                    .collect();
                let mut args: Vec<&std::ffi::OsStr> = vec!["verify".as_ref()];
                args.extend(units.iter().map(|p| p.as_os_str()));
                args.push(cred_service.as_os_str());
                let out = analyze(&args).expect("run");
                let stderr = String::from_utf8_lossy(&out.stderr);
                assert!(out.status.success(), "systemd-analyze verify: {stderr}");
            }
        }
    }
}

/// timer install is a Linux-only command; elsewhere it refuses clearly.
#[cfg(not(target_os = "linux"))]
#[test]
fn timer_install_refuses_off_linux() {
    let fixture = Fixture::new();
    let mut cmd = vaultline();
    fixture.envs(&mut cmd);
    cmd.args(["timer", "install", "--config"])
        .arg(&fixture.config)
        .assert()
        .failure()
        .code(2)
        .stderr(predicate::str::contains("Linux-only"));
}

/// The stale-lock recovery (ADR-007): a lock whose recorded holder pid
/// is ALIVE refuses the run; the same lock, once the holder died, is
/// reclaimed with a warning and the run proceeds — a crashed backup no
/// longer wedges every future run.
#[test]
fn stale_lock_is_refused_while_alive_and_reclaimed_when_dead() {
    let Some(mut cmd) = op_cmd() else {
        skip("restic not available (VAULTLINE_RESTIC_BIN or PATH)");
        return;
    };
    let fixture = Fixture::new();

    // A live holder: a sleeping child process whose pid the lock records.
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
        format!(
            "pid {}
",
            holder.id()
        ),
    )
    .expect("lock file");

    // The holder is alive: the run refuses.
    cmd.args(["backup", "run", "--config"]).arg(&fixture.config);
    fixture.envs(&mut cmd);
    cmd.assert()
        .failure()
        .code(5) // 3.0 exit-code contract (DECISIONS §4)
        .stderr(predicate::str::contains("another vaultline process"));

    // The holder dies: the next run reclaims the stale lock and proceeds.
    let _ = holder.kill();
    let _ = holder.wait();
    let mut recovered = vaultline();
    fixture.envs(&mut recovered);
    recovered
        .args(["backup", "run", "--config"])
        .arg(&fixture.config)
        .assert()
        .success()
        .stderr(predicate::str::contains("reclaiming the stale lock"))
        .stdout(predicate::str::contains("backup complete"));
}

/// Regression (found by the ADR-011 interrupted-upload test): the lock a
/// REAL run writes records its start time, and a crashed holder's pid no
/// longer exists — the start-time probe cannot answer for it. That
/// unanswered probe used to read as "alive", so a crashed run's lock was
/// never reclaimed (every later run refused) on Linux and Windows alike;
/// the test above only covered the pid-only lock shape of earlier builds.
#[test]
fn a_crashed_holder_with_a_recorded_start_time_is_reclaimed() {
    let Some(mut cmd) = op_cmd() else {
        skip("restic not available (VAULTLINE_RESTIC_BIN or PATH)");
        return;
    };
    let fixture = Fixture::new();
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
    let Some(started) = vaultline_cli::backup::process_started(holder.id()) else {
        skip("no start-time probe on this platform (pid-only locks)");
        let _ = holder.kill();
        return;
    };
    let pid = holder.id();
    let _ = holder.kill();
    let _ = holder.wait();
    std::fs::create_dir_all(fixture.state_dir()).expect("state dir");
    std::fs::write(
        fixture.state_dir().join("lock"),
        format!("pid {pid}\nstarted {started}\n"),
    )
    .expect("lock file");

    cmd.args(["backup", "run", "--config"]).arg(&fixture.config);
    fixture.envs(&mut cmd);
    cmd.assert()
        .success()
        .stderr(predicate::str::contains("reclaiming the stale lock"))
        .stdout(predicate::str::contains("backup complete"));
}

/// The pid-reuse defense (ADR-007, the fix-round hardening): a lock whose
/// recorded pid is ALIVE but whose recorded start time differs from the
/// current process at that pid is a REUSED pid — the crashed holder is
/// gone and an unrelated process inherited its pid. Reclaimed by the same
/// evidence path; the matching-start-time case stays refused.
#[test]
fn a_reused_pid_is_reclaimed_and_the_matching_holder_is_refused() {
    let Some(mut cmd) = op_cmd() else {
        skip("restic not available (VAULTLINE_RESTIC_BIN or PATH)");
        return;
    };
    let fixture = Fixture::new();

    // A live unrelated process standing in for the pid-reuse victim.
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

    // The lock records the LIVE holder's pid with a start time that is
    // not the real one (no live process started at 0): a reused pid —
    // reclaimed, and the backup proceeds.
    std::fs::write(
        fixture.state_dir().join("lock"),
        format!("pid {}\nstarted 0\n", holder.id()),
    )
    .expect("lock file");
    cmd.args(["backup", "run", "--config"]).arg(&fixture.config);
    fixture.envs(&mut cmd);
    cmd.assert()
        .success()
        .stderr(predicate::str::contains("reclaiming the stale lock"))
        .stdout(predicate::str::contains("backup complete"));

    // The same live pid with its REAL start time: the same process the
    // lock recorded — refused exactly like any held lock.
    let started = vaultline_cli::backup::process_started(holder.id())
        .expect("the start-time probe answers on this host");
    std::fs::write(
        fixture.state_dir().join("lock"),
        format!("pid {}\nstarted {started}\n", holder.id()),
    )
    .expect("lock file");
    let mut refused = vaultline();
    fixture.envs(&mut refused);
    refused
        .args(["backup", "run", "--config"])
        .arg(&fixture.config)
        .assert()
        .failure()
        .code(5) // 3.0 exit-code contract (DECISIONS §4)
        .stderr(predicate::str::contains("another vaultline process"));

    let _ = holder.kill();
    let _ = holder.wait();
}

/// The vanished-source defense (ADR-007): restic skips missing paths
/// silently (verified empirically), so a declared source that vanished
/// must abort the backup naming the path — never a silently-incomplete
/// snapshot.
#[test]
fn vanished_source_aborts_the_backup() {
    let Some(mut cmd) = op_cmd() else {
        skip("restic not available (VAULTLINE_RESTIC_BIN or PATH)");
        return;
    };
    let fixture = Fixture::new();
    // Append a second files source that does not exist (the fixture's
    // files sequence is the block just above the storage mapping).
    let vanished = "      - name: vanished\n        paths: [\"/definitely/not/here-vaultline\"]\n";
    let mut config = std::fs::read_to_string(&fixture.config).expect("config");
    config = config.replace("  storage:\n", &format!("{vanished}  storage:\n"));
    std::fs::write(&fixture.config, config).expect("config");

    cmd.args(["backup", "run", "--config"]).arg(&fixture.config);
    fixture.envs(&mut cmd);
    cmd.assert()
        .failure()
        .code(1)
        .stderr(predicate::str::contains("vanished"));

    // No snapshot was recorded — the failed run left nothing behind.
    let state_path = fixture.state_dir().join("state.json");
    if state_path.exists() {
        let state: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&state_path).expect("state"))
                .expect("json");
        assert_eq!(
            state["applications"]["thornwa"]["snapshots"]
                .as_array()
                .expect("snapshots")
                .len(),
            0
        );
    }
}

/// validate rejects invalid crons and both-restricted day fields.
#[test]
fn validate_rejects_bad_schedules() {
    let dir = tempfile::tempdir().expect("tempdir");
    let config = dir.path().join("vaultline.yml");
    let write = |contents: &str| std::fs::write(&config, contents).expect("write");

    let base = |schedule: &str| {
        format!(
            r#"
application:
  name: sched-app
  schedule: "{schedule}"
  sources:
    files:
      - name: uploads
        paths: ["/srv/uploads"]
  storage:
    kind: local
    path: /var/backups/sched-app
    password_env: RESTIC_PASSWORD
  retention:
    keep_last: 7
  verification:
    level: 1
"#
        )
    };

    write(&base("not a cron"));
    vaultline()
        .args(["validate", "--config"])
        .arg(&config)
        .assert()
        .failure()
        .code(2)
        .stderr(predicate::str::contains("application.schedule"));

    // Both day fields restricted: ambiguous semantics, refused.
    write(&base("0 9 13 * 6"));
    vaultline()
        .args(["validate", "--config"])
        .arg(&config)
        .assert()
        .failure()
        .code(2)
        .stderr(predicate::str::contains(
            "both day-of-month and day-of-week",
        ));

    write(&base("30 2 * * *"));
    vaultline()
        .args(["validate", "--config"])
        .arg(&config)
        .assert()
        .success();
}

/// The release surfaces: `version` reports the binary version, the
/// state-file schema version, and the orchestrated engine — human and
/// machine forms (the release-checklist contract).
#[test]
fn version_reports_the_versioned_surfaces() {
    vaultline()
        .args(["version"])
        .assert()
        .success()
        .stdout(predicate::str::contains(env!("CARGO_PKG_VERSION")))
        .stdout(predicate::str::contains("state schema: v2"))
        .stdout(predicate::str::contains("restic"));

    vaultline()
        .args(["version", "--json"])
        .assert()
        .success()
        .stdout(predicate::str::contains(format!(
            "\"version\":\"{}\"",
            env!("CARGO_PKG_VERSION")
        )))
        .stdout(predicate::str::contains("\"state_schema\":2"))
        .stdout(predicate::str::contains("\"engine\":\"restic\""));
}

// ---- `vaultline backup unlock` (ADR-012) -------------------------------

impl Fixture {
    /// The repository's restic lock files, as restic lists them.
    fn lock_count(&self) -> usize {
        let out = self.restic(&["--no-lock", "list", "locks"]);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).lines().count()
    }

    /// A raw restic process holding a shared repository lock: a stdin
    /// backup waiting for input that never comes. Returns once the lock
    /// exists; the caller kills it (a crash) or lets it live.
    fn hold_restic_lock(&self) -> (std::process::Child, std::process::ChildStdin) {
        let bin = restic_bin().expect("restic present (test is gated)");
        let mut child = Command::new(bin)
            .arg("-r")
            .arg(&self.repo)
            .args(["backup", "--stdin", "--stdin-filename", "held"])
            .env("RESTIC_PASSWORD", "test-password")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("restic holder");
        let stdin = child.stdin.take().expect("holder stdin");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while self.lock_count() == 0 {
            assert!(
                std::time::Instant::now() < deadline,
                "the holder never locked"
            );
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        (child, stdin)
    }

    fn unlock(&self) -> assert_cmd::assert::Assert {
        let mut cmd = vaultline();
        self.envs(&mut cmd);
        cmd.args(["backup", "unlock", "--config"])
            .arg(&self.config)
            .assert()
    }
}

/// A killed operation's stale lock blocks prune — and the failure says
/// "locked", not "wrong password" (the exit-11 regression). `backup
/// unlock` removes it, prune works again, every snapshot stays
/// restorable, and a second unlock (an interrupted one re-run) is a no-op.
#[test]
fn unlock_recovers_from_a_crashed_run_and_prune_works_again() {
    if op_cmd().is_none() {
        skip("restic not available (VAULTLINE_RESTIC_BIN or PATH)");
        return;
    }
    let fixture = Fixture::new();
    for _ in 0..3 {
        fixture.backup();
    }
    let (mut holder, stdin) = fixture.hold_restic_lock();
    // A crash: no chance to release the lock. Reaped and its handle
    // closed, so the pid is gone (an open Windows handle keeps a dead
    // process visible to restic's same-host check).
    holder.kill().expect("kill holder");
    holder.wait().expect("reap holder");
    drop((holder, stdin));
    assert_eq!(fixture.lock_count(), 1, "the crash left its lock");

    let mut prune = vaultline();
    fixture.envs(&mut prune);
    prune
        .args(["backup", "prune", "--apply", "--config"])
        .arg(&fixture.config)
        .assert()
        .failure()
        .code(5) // 3.0 exit-code contract (DECISIONS §4)
        .stderr(predicate::str::contains("locked by another restic process"))
        .stderr(predicate::str::contains("vaultline backup unlock"))
        .stderr(predicate::str::contains("password").not());
    assert_eq!(
        fixture.engine_snapshot_count(),
        3,
        "a refused prune forgot nothing"
    );

    fixture
        .unlock()
        .success()
        .stdout(predicate::str::contains("removed 1 stale lock(s)"))
        .stdout(predicate::str::contains("the repository is not locked"));
    assert_eq!(fixture.lock_count(), 0);

    let mut prune = vaultline();
    fixture.envs(&mut prune);
    prune
        .args(["backup", "prune", "--apply", "--config"])
        .arg(&fixture.config)
        .assert()
        .success()
        .stdout(predicate::str::contains("1 snapshot(s) forgotten, 2 kept"));
    let check = fixture.restic(&["check", "--read-data"]);
    assert!(
        check.status.success(),
        "{}",
        String::from_utf8_lossy(&check.stderr)
    );

    // Idempotent: nothing stale is left, nothing is removed.
    fixture
        .unlock()
        .success()
        .stdout(predicate::str::contains("removed 0 stale lock(s)"));
}

/// A live operation's lock is never removed: unlock reports the holder
/// and fails (exit 1), and the lock is still there afterwards.
#[test]
fn unlock_never_removes_a_live_lock() {
    if op_cmd().is_none() {
        skip("restic not available (VAULTLINE_RESTIC_BIN or PATH)");
        return;
    }
    let fixture = Fixture::new();
    fixture.backup();
    let (mut holder, stdin) = fixture.hold_restic_lock();

    let result = fixture.unlock();
    // Release the holder before asserting, so a failure cannot leak it.
    drop(stdin);
    let _ = holder.kill();
    let _ = holder.wait();
    result
        .failure()
        .code(1)
        .stdout(predicate::str::contains("removed 0 stale lock(s)"))
        .stderr(predicate::str::contains("still locked"))
        .stderr(predicate::str::contains(format!(
            "shared lock by PID {}",
            holder.id()
        )));
}

/// Audit Low: a lock whose record cannot be read (here: `cat lock` fails)
/// was counted as vanished, so unlock printed "not locked" and succeeded
/// while the lock was still there.
#[test]
fn unlock_never_reports_an_unreadable_lock_as_gone() {
    if op_cmd().is_none() {
        skip("restic not available (VAULTLINE_RESTIC_BIN or PATH)");
        return;
    }
    let fixture = Fixture::new();
    fixture.backup();
    let (mut holder, stdin) = fixture.hold_restic_lock();

    let mut cmd = vaultline();
    fixture.envs(&mut cmd);
    let result = cmd
        .env("VAULTLINE_RESTIC_BIN", fixture.restic_failing_on("cat"))
        .args(["backup", "unlock", "--config"])
        .arg(&fixture.config)
        .assert();
    drop(stdin);
    let _ = holder.kill();
    let _ = holder.wait();
    result
        .failure()
        .code(1)
        .stdout(predicate::str::contains("the repository is not locked").not())
        .stderr(predicate::str::contains("still locked"))
        .stderr(predicate::str::contains("could not be read"));
}

/// While another vaultline operation on this host is alive, unlock
/// refuses before touching the repository: even a stale lock stays.
#[test]
fn unlock_refuses_while_a_vaultline_operation_runs() {
    if op_cmd().is_none() {
        skip("restic not available (VAULTLINE_RESTIC_BIN or PATH)");
        return;
    }
    let fixture = Fixture::new();
    fixture.backup();
    let (mut dead, stdin) = fixture.hold_restic_lock();
    dead.kill().expect("kill");
    dead.wait().expect("reap");
    drop((dead, stdin));

    let mut vaultline_run = if cfg!(windows) {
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
    std::fs::write(
        fixture.state_dir().join("lock"),
        format!("pid {}\n", vaultline_run.id()),
    )
    .expect("state lock");

    let result = fixture.unlock();
    let _ = vaultline_run.kill();
    let _ = vaultline_run.wait();
    result
        .failure()
        .code(5) // 3.0 exit-code contract (DECISIONS §4)
        .stderr(predicate::str::contains("another vaultline process"));
    assert_eq!(fixture.lock_count(), 1, "unlock touched the repository");
}

/// A wrong password is a configuration error, and the secret never
/// appears (regression: the error used to print the password VALUE where
/// it meant to name its variable, on every restic command).
#[test]
fn unlock_with_a_wrong_password_never_prints_it() {
    let Some(mut cmd) = op_cmd() else {
        skip("restic not available (VAULTLINE_RESTIC_BIN or PATH)");
        return;
    };
    let fixture = Fixture::new();
    fixture.backup();
    fixture.envs(&mut cmd);
    cmd.env("VAULTLINE_TEST_PASSWORD", "wrong-Secret-UNIQUE-4410")
        .args(["backup", "unlock", "--config"])
        .arg(&fixture.config)
        .assert()
        .failure()
        .code(6) // 3.0 exit-code contract (DECISIONS §4)
        .stderr(predicate::str::contains("password was rejected"))
        .stderr(predicate::str::contains("application.storage.password_env"))
        .stderr(predicate::str::contains("wrong-Secret-UNIQUE-4410").not())
        .stdout(predicate::str::contains("wrong-Secret-UNIQUE-4410").not());
}

/// Unlock never initializes: a missing repository is an error and stays
/// missing.
#[test]
fn unlock_never_creates_a_missing_repository() {
    if op_cmd().is_none() {
        skip("restic not available (VAULTLINE_RESTIC_BIN or PATH)");
        return;
    }
    let fixture = Fixture::new();
    fixture
        .unlock()
        .failure()
        .code(7) // 3.0 exit-code contract (DECISIONS §4)
        .stderr(predicate::str::contains("repository does not exist"));
    assert!(!fixture.repo.exists(), "unlock created the repository");
}

// ---- prune: reclamation that did not finish (ADR-012) -------------------

impl Fixture {
    /// Back up once with 2 MiB of incompressible content unique to this
    /// run, so forgetting the snapshot leaves measurable unreferenced data.
    fn backup_unique(&self, seed: u64) {
        let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        let bytes: Vec<u8> = (0..2 * 1024 * 1024)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                x as u8
            })
            .collect();
        let uploads = self._dir.path().join("uploads");
        std::fs::write(uploads.join("unique.bin"), bytes).expect("unique file");
        self.backup();
    }

    /// Bytes stored under the repository's data/ (packs).
    fn data_bytes(&self) -> u64 {
        fn walk(dir: &Path) -> u64 {
            std::fs::read_dir(dir)
                .map(|entries| {
                    entries
                        .flatten()
                        .map(|e| {
                            let meta = e.metadata().expect("metadata");
                            if meta.is_dir() {
                                walk(&e.path())
                            } else {
                                meta.len()
                            }
                        })
                        .sum()
                })
                .unwrap_or(0)
        }
        walk(&self.repo.join("data"))
    }

    fn prunes(&self) -> Vec<serde_json::Value> {
        let state: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(self.state_dir().join("state.json")).expect("state"),
        )
        .expect("json");
        state["applications"]["thornwa"]["operations"]["prunes"]
            .as_array()
            .cloned()
            .unwrap_or_default()
    }

    /// A restic stand-in that behaves exactly like restic, except that
    /// `prune` fails as a dropped connection would.
    fn restic_failing_prune(&self) -> PathBuf {
        self.restic_failing_on("prune")
    }

    /// A restic shim that fails any invocation naming `word` (e.g. `prune`,
    /// `cat`) with a simulated connection loss, and runs the real restic
    /// otherwise.
    fn restic_failing_on(&self, word: &str) -> PathBuf {
        let real = restic_bin().expect("restic present (test is gated)");
        let real = if real.is_absolute() {
            real
        } else {
            PathBuf::from("restic")
        };
        #[cfg(windows)]
        {
            let shim = self._dir.path().join(format!("restic-failing-{word}.cmd"));
            std::fs::write(
                &shim,
                format!(
                    "@echo off\r\nfor %%a in (%*) do if \"%%~a\"==\"{word}\" (echo Fatal: simulated connection loss during {word} 1>&2 & exit /b 1)\r\n\"{}\" %*\r\nexit /b %ERRORLEVEL%\r\n",
                    real.display()
                ),
            )
            .expect("shim");
            shim
        }
        #[cfg(unix)]
        {
            let shim = self._dir.path().join(format!("restic-failing-{word}"));
            std::fs::write(
                &shim,
                format!(
                    "#!/bin/sh\nfor a in \"$@\"; do [ \"$a\" = {word} ] && {{ echo 'Fatal: simulated connection loss during {word}' >&2; exit 1; }}; done\nexec '{}' \"$@\"\n",
                    real.display()
                ),
            )
            .expect("shim");
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o755)).expect("chmod");
            shim
        }
    }

    fn prune(&self, args: &[&str]) -> assert_cmd::assert::Assert {
        let mut cmd = vaultline();
        self.envs(&mut cmd);
        cmd.args(["backup", "prune", "--config"])
            .arg(&self.config)
            .args(args)
            .assert()
    }
}

/// Audit Low: `--json` printed `"applied": true` before anything ran, so a
/// failed apply still claimed success on stdout. And an empty state put a
/// plain-text line on the machine channel.
#[test]
fn prune_json_reports_the_real_outcome_and_stays_json() {
    if op_cmd().is_none() {
        skip("restic not available (VAULTLINE_RESTIC_BIN or PATH)");
        return;
    }
    let fixture = Fixture::new();
    let empty = fixture.prune(&["--json"]).success();
    let payload: serde_json::Value =
        serde_json::from_slice(&empty.get_output().stdout).expect("stdout is one JSON document");
    assert_eq!(payload["applied"], false);
    assert_eq!(payload["kept"], 0);

    for seed in 1..=3 {
        fixture.backup_unique(seed);
    }
    let mut failing = vaultline();
    fixture.envs(&mut failing);
    let failed = failing
        .env("VAULTLINE_RESTIC_BIN", fixture.restic_failing_prune())
        .args(["backup", "prune", "--apply", "--json", "--config"])
        .arg(&fixture.config)
        .assert()
        .failure();
    let payload: serde_json::Value =
        serde_json::from_slice(&failed.get_output().stdout).expect("stdout is one JSON document");
    assert_eq!(payload["applied"], false, "the apply failed");
    assert_eq!(payload["to_forget"], 1);

    let applied = fixture.prune(&["--apply", "--json"]).success();
    let payload: serde_json::Value =
        serde_json::from_slice(&applied.get_output().stdout).expect("stdout is one JSON document");
    assert_eq!(payload["applied"], true);
}

/// The forget succeeds, the reclamation fails: the failure says exactly
/// that, the forget is recorded with the reclamation pending, a dry run
/// mentions it and changes nothing, and the next apply — with nothing new
/// to forget — reclaims the orphaned data. Kept snapshots stay intact, and
/// a further apply does not run `restic prune` for nothing.
#[test]
fn a_failed_reclamation_is_reported_recorded_and_retried() {
    if op_cmd().is_none() {
        skip("restic not available (VAULTLINE_RESTIC_BIN or PATH)");
        return;
    }
    let fixture = Fixture::new();
    for seed in 1..=3 {
        fixture.backup_unique(seed);
    }
    let before = fixture.data_bytes();

    let mut failing = vaultline();
    fixture.envs(&mut failing);
    failing
        .env("VAULTLINE_RESTIC_BIN", fixture.restic_failing_prune())
        .args(["backup", "prune", "--apply", "--config"])
        .arg(&fixture.config)
        .assert()
        .failure()
        .code(1)
        .stderr(predicate::str::contains("1 snapshot(s) forgotten"))
        .stderr(predicate::str::contains(
            "reclaiming repository space failed",
        ))
        .stderr(predicate::str::contains("simulated connection loss"))
        .stderr(predicate::str::contains("retries the reclamation"));
    assert_eq!(fixture.engine_snapshot_count(), 2, "the forget happened");
    assert_eq!(fixture.data_bytes(), before, "nothing was reclaimed");
    let prunes = fixture.prunes();
    assert_eq!(prunes.len(), 1);
    assert_eq!(prunes[0]["forgotten"].as_array().expect("ids").len(), 1);
    assert_eq!(prunes[0]["reclaimed"], false);

    fixture
        .prune(&[])
        .success()
        .stdout(predicate::str::contains("did not finish reclaiming space"));
    assert_eq!(
        fixture.data_bytes(),
        before,
        "a dry run changed the repository"
    );

    fixture
        .prune(&["--apply"])
        .success()
        .stdout(predicate::str::contains("0 snapshot(s) forgotten, 2 kept"))
        .stdout(predicate::str::contains(
            "repository space reclaimed (including space an earlier interrupted prune left behind)",
        ));
    let after = fixture.data_bytes();
    assert!(
        after + 1024 * 1024 < before,
        "the orphaned data was not reclaimed: {before} -> {after} bytes"
    );
    assert!(fixture.prunes().iter().all(|p| p["reclaimed"] == true));
    assert_eq!(fixture.engine_snapshot_count(), 2);
    let check = fixture.restic(&["check", "--read-data"]);
    assert!(
        check.status.success(),
        "{}",
        String::from_utf8_lossy(&check.stderr)
    );

    // Nothing forgotten, nothing pending: no full-repository prune.
    fixture
        .prune(&["--apply"])
        .success()
        .stdout(predicate::str::contains(
            "nothing to reclaim (restic prune not run)",
        ));
    assert_eq!(fixture.data_bytes(), after);
}

/// A run killed between `restic forget` and its state record (here: the
/// forget done by hand) leaves a snapshot the engine no longer holds but
/// the state never recorded as forgotten. The next apply records it and
/// reclaims its space instead of skipping it forever.
#[test]
fn a_forget_without_a_record_is_recorded_and_reclaimed() {
    if op_cmd().is_none() {
        skip("restic not available (VAULTLINE_RESTIC_BIN or PATH)");
        return;
    }
    let fixture = Fixture::new();
    for seed in 1..=3 {
        fixture.backup_unique(seed);
    }
    let state: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(fixture.state_dir().join("state.json")).expect("state"),
    )
    .expect("json");
    let oldest = state["applications"]["thornwa"]["snapshots"][0]["engine_snapshot"]["snapshot_id"]
        .as_str()
        .expect("engine id")
        .to_string();
    let forget = fixture.restic(&["forget", &oldest]);
    assert!(
        forget.status.success(),
        "{}",
        String::from_utf8_lossy(&forget.stderr)
    );
    let before = fixture.data_bytes();

    fixture
        .prune(&["--apply"])
        .success()
        .stdout(predicate::str::contains("1 snapshot(s) forgotten, 2 kept"))
        .stdout(predicate::str::contains("repository space reclaimed"));
    assert!(fixture.data_bytes() + 1024 * 1024 < before, "not reclaimed");
    let prunes = fixture.prunes();
    assert_eq!(prunes[0]["forgotten"].as_array().expect("ids").len(), 1);
    assert_eq!(prunes[0]["reclaimed"], true);

    // Recorded now: the next apply has nothing to forget or reclaim.
    fixture
        .prune(&["--apply"])
        .success()
        .stdout(predicate::str::contains("0 snapshot(s) forgotten, 2 kept"))
        .stdout(predicate::str::contains("restic prune not run"));
}

impl Fixture {
    /// The recorded snapshots, oldest first: (vaultline id, engine id).
    fn recorded(&self) -> Vec<(String, String)> {
        let state: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(self.state_dir().join("state.json")).expect("state"),
        )
        .expect("json");
        state["applications"]["thornwa"]["snapshots"]
            .as_array()
            .expect("snapshots")
            .iter()
            .map(|s| {
                (
                    s["id"].as_str().expect("id").to_string(),
                    s["engine_snapshot"]["snapshot_id"]
                        .as_str()
                        .expect("engine id")
                        .to_string(),
                )
            })
            .collect()
    }

    fn engine_ids(&self) -> Vec<String> {
        let out = self.restic(&["--json", "snapshots"]);
        let values: Vec<serde_json::Value> =
            serde_json::from_slice(&out.stdout).expect("snapshots json");
        values
            .iter()
            .map(|v| v["id"].as_str().expect("id").to_string())
            .collect()
    }
}

/// Audit H2 (reproduced 2026-12-24): with `keep_last: 2`, the newest
/// snapshot forgotten outside Vaultline still held a KEEP slot, so
/// `--apply` forgot the oldest real one and a single snapshot remained.
/// A vanished snapshot now holds no slot — in the dry run and the apply
/// alike — and is recorded as forgotten.
#[test]
fn an_out_of_band_forget_never_costs_a_kept_snapshot() {
    if restic_bin().is_none() {
        skip("restic not available (VAULTLINE_RESTIC_BIN or PATH)");
        return;
    }
    let fixture = Fixture::new();
    for _ in 0..3 {
        fixture.backup();
    }
    let recorded = fixture.recorded();
    let (newest_id, newest_engine) = recorded.last().expect("three recorded").clone();
    let forget = fixture.restic(&["forget", &newest_engine]);
    assert!(
        forget.status.success(),
        "{}",
        String::from_utf8_lossy(&forget.stderr)
    );

    let dry = fixture.prune(&["--json"]).success();
    let payload: serde_json::Value =
        serde_json::from_slice(&dry.get_output().stdout).expect("json plan");
    assert_eq!(payload["kept"], 2, "{payload}");
    assert_eq!(payload["to_forget"], 0, "{payload}");
    assert_eq!(payload["missing"][0], newest_id.as_str(), "{payload}");
    fixture
        .prune(&[])
        .success()
        .stdout(predicate::str::contains(format!("GONE\t{newest_id}")))
        .stdout(predicate::str::contains(format!("KEEP\t{newest_id}")).not());

    fixture
        .prune(&["--apply"])
        .success()
        .stdout(predicate::str::contains("1 snapshot(s) forgotten, 2 kept"));
    assert_eq!(
        fixture.engine_snapshot_count(),
        2,
        "keep_last 2 keeps both real snapshots"
    );
    let prunes = fixture.prunes();
    assert_eq!(prunes[0]["forgotten"][0], newest_id.as_str());
}

/// A policy change must not resurrect snapshots an earlier prune forgot:
/// they neither reappear in the plan (no stale KEEP/FORGET lines) nor hold
/// a slot that a real snapshot needs.
#[test]
fn already_forgotten_snapshots_never_reenter_the_plan() {
    if restic_bin().is_none() {
        skip("restic not available (VAULTLINE_RESTIC_BIN or PATH)");
        return;
    }
    let fixture = Fixture::new();
    for _ in 0..3 {
        fixture.backup();
    }
    let forgotten_id = fixture.recorded()[0].0.clone();
    fixture
        .prune(&["--apply"])
        .success()
        .stdout(predicate::str::contains("1 snapshot(s) forgotten, 2 kept"));

    // keep_last 2 → 3, then one more backup: the plan holds exactly the
    // three snapshots that exist, and keeps all of them.
    let config = std::fs::read_to_string(&fixture.config).expect("config");
    std::fs::write(
        &fixture.config,
        config.replace("keep_last: 2", "keep_last: 3"),
    )
    .expect("policy change");
    fixture.backup();

    fixture
        .prune(&[])
        .success()
        .stdout(predicate::str::contains(&forgotten_id).not())
        .stdout(predicate::str::contains("policy keeps 3 of 3"));
    fixture
        .prune(&["--apply"])
        .success()
        .stdout(predicate::str::contains("0 snapshot(s) forgotten, 3 kept"));
    assert_eq!(fixture.engine_snapshot_count(), 3);
}

/// An engine snapshot Vaultline never recorded (another tool, a partial
/// run before 2.0.1) is never forgotten and never counted.
#[test]
fn unrecorded_engine_snapshots_are_never_forgotten() {
    if restic_bin().is_none() {
        skip("restic not available (VAULTLINE_RESTIC_BIN or PATH)");
        return;
    }
    let fixture = Fixture::new();
    fixture.backup(); // creates the repository
    let outside = fixture._dir.path().join("outside.txt");
    std::fs::write(&outside, "not vaultline's").expect("file");
    let made = fixture.restic(&["backup", outside.to_str().expect("utf8")]);
    assert!(
        made.status.success(),
        "{}",
        String::from_utf8_lossy(&made.stderr)
    );
    let foreign: Vec<String> = fixture
        .engine_ids()
        .into_iter()
        .filter(|id| !fixture.recorded().iter().any(|(_, e)| e == id))
        .collect();
    assert_eq!(foreign.len(), 1, "fixture: one unrecorded snapshot");
    for _ in 0..2 {
        fixture.backup();
    }

    fixture
        .prune(&["--apply"])
        .success()
        .stdout(predicate::str::contains("1 snapshot(s) forgotten, 2 kept"));
    let left = fixture.engine_ids();
    assert!(
        left.contains(&foreign[0]),
        "the unrecorded snapshot survives"
    );
    assert_eq!(left.len(), 3, "two kept + the unrecorded one: {left:?}");
}

/// Stage-2 regression (audit C1): no command prints the repository
/// password — neither the correct one nor a wrong one — on any failure
/// path restic can produce: a wrong password, a locked repository, a
/// corrupted repository. Both log formats; stdout, stderr, and every file
/// vaultline writes into its state directory.
#[test]
fn no_failure_path_ever_prints_a_password() {
    if op_cmd().is_none() {
        skip("restic not available (VAULTLINE_RESTIC_BIN or PATH)");
        return;
    }
    const CORRECT: &str = "correct-Secret-UNIQUE-3317";
    const WRONG: &str = "wrong-Secret-UNIQUE-8842";
    let fixture = Fixture::new();
    let target = fixture._dir.path().join("restore-target");
    let run = |password: &str, args: &[&std::ffi::OsStr], format: &str| {
        let mut cmd = vaultline();
        fixture.envs(&mut cmd);
        cmd.env("VAULTLINE_TEST_PASSWORD", password)
            .env("VAULTLINE_LOG_FORMAT", format)
            .args(args)
            .arg("--config")
            .arg(&fixture.config);
        cmd.output().expect("vaultline runs")
    };
    let commands: Vec<Vec<&std::ffi::OsStr>> = vec![
        vec!["backup".as_ref(), "run".as_ref()],
        vec!["backup".as_ref(), "prune".as_ref(), "--apply".as_ref()],
        vec!["backup".as_ref(), "verify".as_ref(), "latest".as_ref()],
        vec!["backup".as_ref(), "unlock".as_ref()],
        vec![
            "restore".as_ref(),
            "latest".as_ref(),
            "--target".as_ref(),
            target.as_os_str(),
        ],
        vec!["status".as_ref()],
    ];
    let assert_clean = |scenario: &str, password: &str| {
        for format in ["json", "pretty"] {
            for args in &commands {
                let out = run(password, args, format);
                for (stream, bytes) in [("stdout", &out.stdout), ("stderr", &out.stderr)] {
                    let text = String::from_utf8_lossy(bytes);
                    for secret in [CORRECT, WRONG] {
                        assert!(
                            !text.contains(secret),
                            "{scenario}/{format}: {args:?} printed a password on {stream}:\n{text}"
                        );
                    }
                }
            }
        }
    };

    // A real repository and snapshot under the distinctive password.
    let out = run(CORRECT, &["backup".as_ref(), "run".as_ref()], "json");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    assert_clean("wrong password", WRONG);

    // Locked: a live restic holds a lock (prune needs it exclusively; the
    // C1 leak printed the CORRECT password on exactly this contention).
    let mut holder = Command::new(restic_bin().expect("gated"))
        .arg("-r")
        .arg(&fixture.repo)
        .args(["backup", "--stdin", "--stdin-filename", "held"])
        .env("RESTIC_PASSWORD", CORRECT)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("restic holder");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    // (Counted on disk: lock_count() speaks the fixture's own password.)
    let locks = fixture.repo.join("locks");
    while std::fs::read_dir(&locks).map_or(0, |d| d.count()) == 0 {
        assert!(
            std::time::Instant::now() < deadline,
            "the holder never locked"
        );
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let locked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        assert_clean("locked", CORRECT)
    }));
    let _ = holder.kill();
    let _ = holder.wait();
    if let Err(panic) = locked {
        std::panic::resume_unwind(panic);
    }

    // Corrupted: restic cannot even read the repository config.
    let config_file = fixture.repo.join("config");
    let mut perms = std::fs::metadata(&config_file)
        .expect("repo config")
        .permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    perms.set_readonly(false);
    std::fs::set_permissions(&config_file, perms).expect("writable");
    std::fs::write(&config_file, b"not a restic config").expect("corrupt");
    assert_clean("corrupted repository", CORRECT);

    // Nothing vaultline persisted holds either password.
    for entry in walk(&fixture.state_dir()) {
        let bytes = std::fs::read(&entry).expect("read state file");
        let text = String::from_utf8_lossy(&bytes);
        for secret in [CORRECT, WRONG] {
            assert!(
                !text.contains(secret),
                "{} holds a password",
                entry.display()
            );
        }
    }
}

fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            files.extend(walk(&path));
        } else {
            files.push(path);
        }
    }
    files
}
