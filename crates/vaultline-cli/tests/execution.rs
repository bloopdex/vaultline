//! Bounded execution (DECISIONS D-5, roadmap Phase 4): interruption,
//! timeouts, retries and hooks. Real restic makes the repository; a fake
//! restic stands in where restic must hang or fail on cue.

mod support;
use support::skip;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

fn restic_installed() -> bool {
    if let Some(bin) = std::env::var_os("VAULTLINE_RESTIC_BIN") {
        return PathBuf::from(bin).is_file();
    }
    Command::new("restic")
        .arg("version")
        .output()
        .is_ok_and(|o| o.status.success())
}

const PASSWORD: &str = "exec-test-password";

const CONFIG: &str = r#"
version: 2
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
{execution}
  restore:
    steps:
      - restore_files: { source: uploads, target: "{restore}/uploads" }
"#;

/// A restic stand-in, wrapping the real one.
#[derive(Clone, Copy)]
enum Fake {
    /// This subcommand hangs; every other one runs the real restic.
    Hang(&'static str),
    /// Every subcommand but `version` exits with this code.
    Exit(i32),
}

/// The real restic binary the fake wraps.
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

struct Fixture {
    dir: tempfile::TempDir,
    config: PathBuf,
}

fn yaml_path(p: &Path) -> String {
    p.display().to_string().replace('\\', "/")
}

impl Fixture {
    /// `execution` is YAML appended to the policy (6-space indent).
    fn new(execution: &str) -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir_all(dir.path().join("uploads")).expect("dir");
        std::fs::write(dir.path().join("uploads").join("photo.txt"), "photo").expect("file");
        let config = dir.path().join("vaultline.yml");
        let contents = CONFIG
            .replace("{uploads}", &yaml_path(&dir.path().join("uploads")))
            .replace("{repos}", &yaml_path(&dir.path().join("repos")))
            .replace("{restore}", &yaml_path(&dir.path().join("restored")))
            .replace("{execution}", execution);
        std::fs::write(&config, contents).expect("config");
        Self { dir, config }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_vaultline"));
        cmd.env("VAULTLINE_TEST_PASSWORD", PASSWORD)
            .env("VAULTLINE_STATE_DIR", self.path("state"))
            .env("VAULTLINE_STOP_GRACE_SECONDS", "2")
            .args(args)
            .arg("--config")
            .arg(&self.config);
        cmd
    }

    fn run(&self, args: &[&str]) -> std::process::Output {
        self.command(args).output().expect("runs")
    }

    /// Output goes to files: on Windows a stopped fake's own child (ping)
    /// inherits the pipes and would hold `output()` open until it exits.
    fn run_fake(&self, fake: Fake, args: &[&str]) -> std::process::Output {
        let (out, err) = (self.path("fake.out"), self.path("fake.err"));
        let status = self
            .command(args)
            .env("VAULTLINE_RESTIC_BIN", self.fake_restic(fake))
            .stdout(std::fs::File::create(&out).expect("stdout"))
            .stderr(std::fs::File::create(&err).expect("stderr"))
            .status()
            .expect("runs");
        std::process::Output {
            status,
            stdout: std::fs::read(&out).expect("stdout"),
            stderr: std::fs::read(&err).expect("stderr"),
        }
    }

    /// The fake. It writes `<dir>/fake-hung` when it starts to hang.
    fn fake_restic(&self, fake: Fake) -> PathBuf {
        let marker = self.path("fake-hung");
        let real = real_restic();
        let (name, script) = if cfg!(windows) {
            let (hang, otherwise) = match fake {
                Fake::Hang(sub) => (sub, "goto real".to_string()),
                Fake::Exit(code) => ("-", format!("echo fake failure 1>&2\r\nexit /b {code}")),
            };
            let script = format!(
                "@echo off\r\n\
                 for %%a in (%*) do (\r\n\
                 if \"%%~a\"==\"version\" goto real\r\n\
                 if \"%%~a\"==\"{hang}\" goto hang\r\n\
                 )\r\n\
                 {otherwise}\r\n\
                 :hang\r\n\
                 echo hung> \"{marker}\"\r\n\
                 ping -n 30 127.0.0.1 >nul\r\n\
                 exit /b 0\r\n\
                 :real\r\n\
                 \"{real}\" %*\r\n\
                 exit /b %errorlevel%\r\n",
                marker = marker.display(),
                real = real.display(),
            );
            ("restic.cmd", script)
        } else {
            let (hang, otherwise) = match fake {
                Fake::Hang(sub) => (sub, format!("exec '{}' \"$@\"", real.display())),
                Fake::Exit(code) => ("-", format!("echo fake failure >&2; exit {code}")),
            };
            let script = format!(
                "#!/bin/sh\n\
                 for a in \"$@\"; do\n\
                 case \"$a\" in\n\
                 version) exec '{real}' \"$@\" ;;\n\
                 {hang}) echo hung > '{marker}'; exec sleep 600 ;;\n\
                 esac\n\
                 done\n\
                 {otherwise}\n",
                marker = marker.display(),
                real = real.display(),
            );
            ("restic", script)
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

    fn operations(&self) -> Vec<serde_json::Value> {
        let out = self.run(&["history", "--json"]);
        assert_eq!(out.status.code(), Some(0), "{}", text(&out));
        let doc: serde_json::Value = serde_json::from_slice(&out.stdout).expect("json");
        doc["operations"].as_array().expect("operations").clone()
    }
}

fn text(out: &std::process::Output) -> String {
    format!(
        "exit {:?}\nstdout: {}\nstderr: {}",
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn gated(execution: &str) -> Option<Fixture> {
    if !restic_installed() {
        skip("restic is not installed");
        return None;
    }
    Some(Fixture::new(execution))
}

/// SIGTERM while restic hangs: exit 130, `interrupted` in the history,
/// the lock released — the next run succeeds (roadmap Phase 4).
#[cfg(unix)]
fn interrupt(f: &Fixture, args: &[&str], kind: &str, hang: &'static str) {
    let mut child = f
        .command(args)
        .env("VAULTLINE_RESTIC_BIN", f.fake_restic(Fake::Hang(hang)))
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("spawn");
    let marker = f.path("fake-hung");
    let start = Instant::now();
    while !marker.exists() {
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "{kind}: restic never started"
        );
        if let Some(status) = child.try_wait().expect("wait") {
            panic!("{kind} ended before it reached restic: {status}");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let killed = Command::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .status()
        .expect("kill");
    assert!(killed.success());
    let out = child.wait_with_output().expect("wait");
    assert_eq!(out.status.code(), Some(130), "{kind}: {}", text(&out));
    std::fs::remove_file(&marker).expect("marker");

    let ops = f.operations();
    assert_eq!(ops[0]["kind"], kind, "{ops:?}");
    assert_eq!(ops[0]["status"], "interrupted", "{ops:?}");
    assert_eq!(ops[0]["exit_code"], 130);
    assert_eq!(ops[0]["category"], "interrupted");
}

#[test]
#[cfg_attr(not(unix), ignore = "signals are unix-only")]
fn sigterm_during_backup_prune_check_and_restore_is_interrupted() {
    #[cfg(unix)]
    {
        let Some(f) = gated("") else { return };
        // Four snapshots, keep_last 3: prune has one to forget.
        for _ in 0..4 {
            let first = f.run(&["backup", "run"]);
            assert_eq!(first.status.code(), Some(0), "{}", text(&first));
        }

        interrupt(&f, &["backup", "run"], "backup", "backup");
        interrupt(&f, &["backup", "prune", "--apply"], "prune", "forget");
        // Verification up to L3 cross-checks the repository's snapshot list.
        interrupt(&f, &["backup", "verify", "latest"], "verify", "snapshots");
        let target = f.path("target");
        interrupt(
            &f,
            &["restore", "latest", "--target", target.to_str().unwrap()],
            "restore",
            "restore",
        );

        // Every lock was released: real restic runs again.
        let again = f.run(&["backup", "run"]);
        assert_eq!(again.status.code(), Some(0), "{}", text(&again));
        let ops = f.operations();
        assert_eq!(ops[0]["status"], "success");
    }
}

/// A hung restic is stopped at the policy's time limit: exit 9.
#[test]
fn a_hung_backup_is_stopped_at_its_timeout() {
    let Some(f) = gated("      timeout: 2s") else {
        return;
    };
    let start = Instant::now();
    let out = f.run_fake(Fake::Hang("backup"), &["backup", "run", "--json"]);
    assert_eq!(out.status.code(), Some(9), "{}", text(&out));
    assert!(start.elapsed() < Duration::from_secs(25), "stopped late");
    assert!(f.path("fake-hung").exists(), "restic was running");
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).expect("json");
    assert_eq!(doc["category"], "timeout");
    let message = doc["message"].as_str().expect("message");
    assert!(message.contains("time limit of 2s"), "{message}");

    let ops = f.operations();
    assert_eq!(ops[0]["status"], "failed");
    assert_eq!(ops[0]["category"], "timeout");
    assert_eq!(ops[0]["exit_code"], 9);
}

/// lock-busy is transient: retried with backoff, one history line each.
#[test]
fn lock_busy_is_retried_and_each_attempt_recorded() {
    let Some(f) = gated("      retry: { attempts: 2, backoff: 1s }") else {
        return;
    };
    let out = f.run_fake(Fake::Exit(11), &["backup", "run"]);
    assert_eq!(out.status.code(), Some(5), "{}", text(&out));
    let ops = f.operations();
    assert_eq!(ops.len(), 2, "{ops:?}");
    // Newest first.
    assert_eq!(ops[0]["attempt"], 2);
    assert_eq!(ops[1]["attempt"], 1);
    for op in &ops {
        assert_eq!(op["category"], "lock-busy");
        assert_eq!(op["status"], "failed");
    }
}

/// Wrong credentials never improve on a retry.
#[test]
fn credentials_failure_is_not_retried() {
    let Some(f) = gated("      retry: { attempts: 3, backoff: 1s }") else {
        return;
    };
    let out = f.run_fake(Fake::Exit(12), &["backup", "run"]);
    assert_eq!(out.status.code(), Some(6), "{}", text(&out));
    let ops = f.operations();
    assert_eq!(ops.len(), 1, "{ops:?}");
    assert_eq!(ops[0]["category"], "credentials");
}

/// A hook as YAML: a shell line, argv-only (`sh -c` / `cmd /C`).
fn hook(line: &str, extra: &str) -> String {
    let argv = if cfg!(windows) {
        format!("['cmd', '/C', '{line}']")
    } else {
        format!("['sh', '-c', '{line}']")
    };
    format!("        - {{ command: {argv}{extra} }}\n")
}

fn env_dump(path: &Path) -> String {
    if cfg!(windows) {
        format!("set > {}", path.display())
    } else {
        format!("env > {}", path.display())
    }
}

#[test]
fn hooks_run_around_the_backup_without_the_secrets() {
    let dir = tempfile::tempdir().expect("tempdir");
    let pre_env = dir.path().join("pre.env");
    let post_env = dir.path().join("post.env");
    let execution = format!(
        "      hooks:\n        pre:\n{}        post:\n{}",
        hook(&format!("{} && echo pre-ran", env_dump(&pre_env)), ""),
        hook(&env_dump(&post_env), ""),
    );
    let Some(f) = gated(&execution) else { return };
    let out = f.run(&["backup", "run"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));

    let pre = std::fs::read_to_string(&pre_env).expect("pre hook ran");
    assert!(pre.contains("VAULTLINE_OPERATION_ID="), "{pre}");
    assert!(
        !pre.contains(PASSWORD),
        "the repository password reached a hook"
    );
    assert!(!pre.contains("VAULTLINE_TEST_PASSWORD"), "{pre}");
    let post = std::fs::read_to_string(&post_env).expect("post hook ran");
    assert!(post.contains("VAULTLINE_OUTCOME=success"), "{post}");
    assert!(!post.contains(PASSWORD));

    let ops = f.operations();
    let reasons: Vec<&str> = ops[0]["reasons"]
        .as_array()
        .expect("reasons")
        .iter()
        .map(|r| r.as_str().unwrap())
        .collect();
    assert!(
        reasons
            .iter()
            .any(|r| r.starts_with("pre hook") && r.contains(": ok") && r.contains("pre-ran")),
        "{reasons:?}"
    );
    assert!(
        reasons.iter().any(|r| r.starts_with("post hook")),
        "{reasons:?}"
    );
}

#[test]
fn a_failed_pre_hook_aborts_unless_told_to_continue() {
    let abort = format!(
        "      hooks:\n        pre:\n{}",
        hook("echo no-db && exit 4", "")
    );
    let Some(f) = gated(&abort) else { return };
    let out = f.run(&["backup", "run", "--json"]);
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).expect("json");
    assert_eq!(doc["category"], "hook-failed");
    assert!(
        doc["message"]
            .as_str()
            .unwrap()
            .contains("the backup did not run"),
        "{doc}"
    );
    let ops = f.operations();
    assert_eq!(ops[0]["status"], "failed");
    assert_eq!(ops[0]["snapshot_ids"].as_array().unwrap().len(), 0);
    assert!(
        ops[0]["reasons"][0]
            .as_str()
            .unwrap()
            .contains("failed (exit 4)"),
        "{ops:?}"
    );

    let cont = format!(
        "      hooks:\n        pre:\n{}",
        hook("exit 4", ", on_failure: continue")
    );
    let f = Fixture::new(&cont);
    let out = f.run(&["backup", "run"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    let ops = f.operations();
    assert_eq!(ops[0]["snapshot_ids"].as_array().unwrap().len(), 1);
}

#[test]
fn a_failed_post_hook_never_changes_the_outcome() {
    let execution = format!("      hooks:\n        post:\n{}", hook("exit 3", ""));
    let Some(f) = gated(&execution) else { return };
    let out = f.run(&["backup", "run"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    let ops = f.operations();
    assert_eq!(ops[0]["status"], "success");
    assert!(
        ops[0]["reasons"][0].as_str().unwrap().contains("post hook"),
        "{ops:?}"
    );
}

/// A hook never sees a secret of ANY policy: the database connection
/// string of another policy's database is removed too.
#[test]
fn hooks_never_see_another_policys_database_secret() {
    let dir = tempfile::tempdir().expect("tempdir");
    let pre_env = dir.path().join("pre.env");
    let execution = format!(
        "      hooks:\n        pre:\n{}    - name: hourly\n      schedule: \"0 * * * *\"\n      retention: {{ keep_last: 3 }}\n      verification: {{ level: 1 }}\n",
        hook(&env_dump(&pre_env), ""),
    );
    let Some(f) = gated(&execution) else { return };
    let config = std::fs::read_to_string(&f.config).expect("config");
    let config = config.replace(
        "  storage:\n",
        "  databases:\n    - name: orders\n      kind: postgresql\n      url_env: VAULTLINE_TEST_ORDERS_URL\n      consistency: { logical: { format: custom } }\n      policy: hourly\n  storage:\n",
    );
    std::fs::write(&f.config, config).expect("config");
    let secret = "postgresql://app:orders-secret@db/orders";
    let out = f
        .command(&["backup", "run", "--policy", "nightly"])
        .env("VAULTLINE_TEST_ORDERS_URL", secret)
        .output()
        .expect("runs");
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    let pre = std::fs::read_to_string(&pre_env).expect("pre hook ran");
    assert!(
        !pre.contains("orders-secret"),
        "another policy's secret reached a hook"
    );
    assert!(!pre.contains("VAULTLINE_TEST_ORDERS_URL"), "{pre}");
}
