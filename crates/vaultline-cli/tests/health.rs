//! Health (DESIGN D-7) through the real binary and real restic: what
//! `status` concludes from history, state and the repository, its exit
//! codes, and that neither `status --json` nor `doctor --json` leaks a
//! secret after a failure (DECISIONS §12.12).

mod support;
use support::skip;

use std::path::{Path, PathBuf};
use std::process::Command;

fn restic_installed() -> bool {
    if let Some(bin) = std::env::var_os("VAULTLINE_RESTIC_BIN") {
        return PathBuf::from(bin).is_file();
    }
    Command::new("restic")
        .arg("version")
        .output()
        .is_ok_and(|o| o.status.success())
}

/// A hostile password (DECISIONS §12.12).
const PASSWORD: &str = "p\"a\\ss@w%rd: x";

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
  restore:
    steps:
      - restore_files: { source: uploads, target: "{restore}/uploads" }
"#;

struct Fixture {
    dir: tempfile::TempDir,
    config: PathBuf,
}

fn yaml_path(p: &Path) -> String {
    p.display().to_string().replace('\\', "/")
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

    fn run_with(&self, password: &str, args: &[&str]) -> std::process::Output {
        Command::new(env!("CARGO_BIN_EXE_vaultline"))
            .env("VAULTLINE_TEST_PASSWORD", password)
            .env("VAULTLINE_STATE_DIR", self.dir.path().join("state"))
            .args(args)
            .arg("--config")
            .arg(&self.config)
            .output()
            .expect("runs")
    }

    fn run(&self, args: &[&str]) -> std::process::Output {
        self.run_with(PASSWORD, args)
    }

    /// `status --json` (plus `extra`), asserting its exit code.
    fn status(&self, extra: &[&str], code: i32) -> serde_json::Value {
        let mut args = vec!["status", "--json"];
        args.extend_from_slice(extra);
        let out = self.run(&args);
        assert_eq!(out.status.code(), Some(code), "{}", text(&out));
        let doc: serde_json::Value = serde_json::from_slice(&out.stdout).expect("one document");
        assert_eq!(
            doc["exit_code"], code,
            "the document agrees with the process"
        );
        assert_eq!(doc["outcome"], "success", "status itself ran");
        doc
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

fn gated() -> Option<Fixture> {
    if !restic_installed() {
        skip("restic is not installed");
        return None;
    }
    Some(Fixture::new())
}

fn codes(policy: &serde_json::Value) -> Vec<String> {
    policy["reasons"]
        .as_array()
        .expect("reasons")
        .iter()
        .map(|r| r["code"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn no_history_is_unknown_and_a_fresh_backup_is_ok_and_recoverable() {
    let Some(f) = gated() else { return };
    let doc = f.status(&[], 12);
    assert_eq!(doc["health"]["state"], "unknown");
    assert_eq!(codes(&doc["health"]["policies"][0]), ["no-history"]);

    let out = f.run(&["backup", "run"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    let doc = f.status(&[], 0);
    let policy = &doc["health"]["policies"][0];
    assert_eq!(doc["health"]["state"], "ok", "{doc}");
    assert_eq!(policy["policy"], "nightly");
    assert_eq!(policy["recoverable"], "yes", "{policy}");
    assert_eq!(policy["last_successful_backup"]["level"], 1);
    assert_eq!(
        policy["last_successful_backup"]["level_meaning"],
        "the backup command succeeded"
    );
    assert!(policy["last_verified"].is_null(), "nothing verified yet");
    // The 2.x fields stay (D-9 compatibility).
    assert_eq!(doc["snapshots"]["recorded"], 1);

    // Offline: nothing proves the snapshot is still there.
    let doc = f.status(&["--offline"], 0);
    let policy = &doc["health"]["policies"][0];
    assert_eq!(policy["recoverable"], "unknown");
    assert!(
        policy["recoverable_reason"]
            .as_str()
            .unwrap()
            .contains("--offline")
    );
}

/// The D-7 integration case: a failed verification turns status to FAIL.
#[test]
fn a_failed_verification_turns_status_to_fail() {
    let Some(f) = gated() else { return };
    let out = f.run(&["backup", "run", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    let verified = f.run(&["backup", "verify", "latest"]);
    assert_eq!(verified.status.code(), Some(0), "{}", text(&verified));
    let doc = f.status(&[], 0);
    assert_eq!(doc["health"]["policies"][0]["last_verified"]["level"], 3);

    // Lose the snapshot behind Vaultline's back: L3 then fails.
    let repo = f.dir.path().join("repos").join("shop");
    std::fs::remove_dir_all(repo.join("snapshots")).expect("remove snapshots");
    std::fs::create_dir(repo.join("snapshots")).expect("empty snapshots");
    let failed = f.run(&["backup", "verify", "latest"]);
    assert_eq!(failed.status.code(), Some(4), "{}", text(&failed));

    let doc = f.status(&[], 11);
    let policy = &doc["health"]["policies"][0];
    assert_eq!(doc["health"]["state"], "fail");
    assert!(
        codes(policy).contains(&"verification-failed".to_string()),
        "{policy}"
    );
    assert_eq!(policy["recoverable"], "no", "{policy}");
    // The text form says the same.
    let out = f.run(&["status"]);
    assert_eq!(out.status.code(), Some(11));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("health: FAIL"), "{stdout}");
    assert!(stdout.contains("recoverable: no"), "{stdout}");
}

/// No secret, in any form, in `status --json` or `doctor --json` after
/// each failure fixture (D-7 security, §12.12).
#[test]
fn status_and_doctor_never_print_a_secret() {
    let Some(f) = gated() else { return };
    let forms = [
        PASSWORD.to_string(),
        serde_json::to_string(PASSWORD)
            .unwrap()
            .trim_matches('"')
            .to_string(),
        "p%22a%5Css%40w%25rd%3A%20x".to_string(),
        "p%22a%5css%40w%25rd%3a%20x".to_string(),
    ];
    let check = |scenario: &str, password: &str| {
        for args in [["status", "--json"], ["doctor", "--json"]] {
            let out = f.run_with(password, &args);
            for (stream, bytes) in [("stdout", &out.stdout), ("stderr", &out.stderr)] {
                let shown = String::from_utf8_lossy(bytes);
                for form in &forms {
                    assert!(
                        !shown.contains(form.as_str()),
                        "{scenario}: {args:?} printed a secret form on {stream}: {shown}"
                    );
                }
            }
        }
    };

    check("no repository yet", PASSWORD);
    let out = f.run(&["backup", "run"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    check("after a backup", PASSWORD);
    check("the wrong password", "not-the-password");
    std::fs::remove_dir_all(f.dir.path().join("uploads")).expect("remove");
    let failed = f.run(&["backup", "run"]);
    assert_ne!(failed.status.code(), Some(0));
    check("after a failed backup", PASSWORD);
}
