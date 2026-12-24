//! The operation history (DECISIONS §3) and state v2 (§5), against the
//! real restic binary: what each command records, what readers show,
//! and how the history fails without hiding a result.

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

    fn state_dir(&self) -> PathBuf {
        self.dir.path().join("state")
    }

    fn history_file(&self) -> PathBuf {
        self.state_dir().join("history").join("shop.jsonl")
    }

    fn run(&self, args: &[&str]) -> std::process::Output {
        assert_cmd::Command::cargo_bin("vaultline")
            .expect("binary built by cargo")
            .env("VAULTLINE_TEST_PASSWORD", PASSWORD)
            .env("VAULTLINE_STATE_DIR", self.state_dir())
            .args(args)
            .arg("--config")
            .arg(&self.config)
            .output()
            .expect("runs")
    }

    fn json(&self, args: &[&str], code: i32) -> serde_json::Value {
        let mut all = args.to_vec();
        all.push("--json");
        let out = self.run(&all);
        assert_eq!(
            out.status.code(),
            Some(code),
            "{args:?}\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).expect("one JSON document")
    }

    /// `history --json` operations, newest first.
    fn operations(&self) -> Vec<serde_json::Value> {
        self.json(&["history"], 0)["operations"]
            .as_array()
            .expect("operations")
            .clone()
    }
}

fn gated() -> Option<Fixture> {
    if !restic_installed() {
        skip("restic is not installed");
        return None;
    }
    Some(Fixture::new())
}

#[test]
fn each_operation_is_recorded_with_its_outcome() {
    let Some(f) = gated() else { return };
    let backup = f.json(&["backup", "run"], 0);
    f.json(&["backup", "verify", "latest"], 0);
    f.json(&["backup", "prune"], 0);
    std::fs::remove_dir_all(f.dir.path().join("uploads")).expect("remove");
    f.json(&["backup", "run"], 1);

    let ops = f.operations();
    let kinds: Vec<&str> = ops.iter().map(|o| o["kind"].as_str().unwrap()).collect();
    assert_eq!(kinds, ["backup", "prune-preview", "verify", "backup"]);
    let status: Vec<&str> = ops.iter().map(|o| o["status"].as_str().unwrap()).collect();
    assert_eq!(status, ["failed", "success", "success", "success"]);

    let first = &ops[3];
    assert_eq!(first["snapshot_ids"][0], backup["id"]);
    assert_eq!(first["policy"], "nightly");
    assert_eq!(first["level_reached"], 1);
    assert_eq!(ops[2]["level_reached"], 3, "verify proves L3");
    assert_eq!(ops[2]["snapshot_ids"][0], backup["id"]);
    let failed = &ops[0];
    assert_eq!(failed["exit_code"], 1);
    assert!(
        failed["message"]
            .as_str()
            .unwrap()
            .contains("does not exist"),
        "{failed}"
    );

    // The file itself: one bounded JSON object per line, seq increasing.
    let text = std::fs::read_to_string(f.history_file()).expect("history");
    let seqs: Vec<u64> = text
        .lines()
        .map(|l| {
            serde_json::from_str::<serde_json::Value>(l).expect("line")["seq"]
                .as_u64()
                .unwrap()
        })
        .collect();
    assert_eq!(seqs, (1..=8).collect::<Vec<_>>());
    assert!(text.ends_with('\n'));
}

/// DECISIONS §3.7 / §12.12: the password never reaches the history, the
/// state, the lock or the output, in any form.
#[test]
fn history_leak_test() {
    let Some(f) = gated() else { return };
    let mut output = Vec::new();
    for args in [
        vec!["backup", "run"],
        vec!["backup", "verify", "latest"],
        vec!["history"],
        vec!["history", "--json"],
    ] {
        let out = f.run(&args);
        assert!(out.status.success(), "{args:?}: {out:?}");
        output.push(out);
    }
    std::fs::remove_dir_all(f.dir.path().join("uploads")).expect("remove");
    output.push(f.run(&["backup", "run", "--json"]));

    let quoted = serde_json::to_string(PASSWORD).expect("json");
    let escaped = &quoted[1..quoted.len() - 1];
    let encoded: String = PASSWORD
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect();
    let mut haystacks: Vec<(String, Vec<u8>)> = Vec::new();
    for entry in walk(&f.state_dir()) {
        haystacks.push((
            entry.display().to_string(),
            std::fs::read(&entry).expect("read"),
        ));
    }
    for (i, out) in output.iter().enumerate() {
        haystacks.push((format!("stdout {i}"), out.stdout.clone()));
        haystacks.push((format!("stderr {i}"), out.stderr.clone()));
    }
    assert!(
        haystacks
            .iter()
            .any(|(name, _)| name.ends_with("shop.jsonl"))
    );
    for (name, bytes) in &haystacks {
        let text = String::from_utf8_lossy(bytes);
        for form in [PASSWORD, escaped, encoded.as_str()] {
            assert!(
                !text.contains(form),
                "the password ({form}) leaked into {name}"
            );
        }
    }
}

fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(dir).expect("dir").flatten() {
        let path = entry.path();
        if path.is_dir() {
            files.extend(walk(&path));
        } else {
            files.push(path);
        }
    }
    files
}

#[test]
fn unwritable_history_exits_partial_after_successful_backup() {
    let Some(f) = gated() else { return };
    std::fs::create_dir_all(f.state_dir()).expect("state dir");
    // A file where the history directory belongs: nothing can be written.
    std::fs::write(f.state_dir().join("history"), "not a directory").expect("file");
    let doc = f.json(&["backup", "run"], 3);
    assert_eq!(doc["category"], "history-io");
    assert_eq!(doc["outcome"], "partial");
    assert!(
        doc["message"]
            .as_str()
            .unwrap()
            .contains("the backup completed"),
        "{doc}"
    );
    // The backup itself happened and is recorded in state.
    let state: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(f.state_dir().join("state.json")).expect("state"),
    )
    .expect("json");
    assert_eq!(
        state["applications"]["shop"]["snapshots"][0]["id"],
        doc["id"]
    );
}

#[test]
fn non_utf8_history_warns_and_runs() {
    let Some(f) = gated() else { return };
    f.json(&["backup", "run"], 0);
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(f.history_file())
        .expect("open");
    std::io::Write::write_all(&mut file, b"\xff\xfe not text\n").expect("write");
    drop(file);

    let out = f.run(&["history", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("warning: 1 history line(s)"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).expect("json");
    assert_eq!(doc["skipped"]["malformed"], 1);
    assert_eq!(doc["operations"].as_array().unwrap().len(), 1);
    // A writer appends after the bad line and keeps going.
    f.json(&["backup", "run"], 0);
    assert_eq!(f.operations().len(), 2);
}

#[test]
fn missing_history_is_reported_not_an_error() {
    // No restic needed: nothing has run.
    let f = Fixture::new();
    let doc = f.json(&["history"], 0);
    assert_eq!(doc["exists"], false);
    assert_eq!(doc["operations"].as_array().unwrap().len(), 0);
    let out = f.run(&["history"]);
    assert!(String::from_utf8_lossy(&out.stdout).contains("no history recorded yet"));
}

/// DECISIONS §12.7: an unclosed `started` is `running` only while the
/// live lock holder names it; the next writer closes it as interrupted.
#[test]
fn reader_shows_running_while_locked() {
    let Some(f) = gated() else { return };
    std::fs::create_dir_all(f.history_file().parent().unwrap()).expect("dir");
    std::fs::write(
        f.history_file(),
        "{\"schema\":\"vaultline.history/1\",\"seq\":1,\"event\":\"started\",\"op\":\"20261224T100000.000Z-1-abcd\",\"kind\":\"backup\",\"app\":\"shop\",\"at\":\"2026-12-24T10:00:00.000Z\"}\n",
    )
    .expect("history");
    // This test process is alive: it stands in for the running holder.
    let lock = f.state_dir().join("lock");
    std::fs::write(
        &lock,
        format!(
            "pid {}\nop 20261224T100000.000Z-1-abcd\napp shop\n",
            std::process::id()
        ),
    )
    .expect("lock");
    assert_eq!(f.operations()[0]["status"], "running");

    // The lock names another op: the record is not running.
    std::fs::write(
        &lock,
        format!("pid {}\nop other\napp shop\n", std::process::id()),
    )
    .expect("lock");
    assert_eq!(f.operations()[0]["status"], "interrupted (unclosed)");

    std::fs::remove_file(&lock).expect("unlock");
    assert_eq!(f.operations()[0]["status"], "interrupted (unclosed)");

    // The next writer closes it, naming itself.
    f.json(&["backup", "run"], 0);
    let ops = f.operations();
    assert_eq!(ops.len(), 2);
    assert_eq!(ops[1]["status"], "interrupted");
    let text = std::fs::read_to_string(f.history_file()).expect("history");
    let closed: serde_json::Value = text
        .lines()
        .map(|l| serde_json::from_str::<serde_json::Value>(l).expect("line"))
        .find(|e| e["event"] == "closed")
        .expect("a closed line");
    assert_eq!(closed["closed_by"], ops[0]["op"]);
    assert!(!lock.exists(), "the lock is released");
}

/// DECISIONS §5: a 2.x state is read, copied once to `state.json.v1.bak`,
/// rewritten as version 2, and its records seeded into the history.
#[test]
fn a_2x_state_is_kept_and_seeded_into_history() {
    let Some(f) = gated() else { return };
    let first = f.json(&["backup", "run"], 0);
    // Make it what 2.x would have written: same fields, version 1, and no
    // history directory.
    let state_path = f.state_dir().join("state.json");
    let mut state: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&state_path).expect("state")).expect("json");
    assert_eq!(state["version"], 2);
    state["version"] = 1.into();
    let v1 = serde_json::to_string_pretty(&state).expect("json");
    std::fs::write(&state_path, &v1).expect("write");
    std::fs::remove_dir_all(f.state_dir().join("history")).expect("remove");

    f.json(&["backup", "run"], 0);
    let backup = f.state_dir().join("state.json.v1.bak");
    assert_eq!(std::fs::read_to_string(&backup).expect("backup"), v1);
    let state: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&state_path).expect("state")).expect("json");
    assert_eq!(state["version"], 2);
    assert_eq!(
        state["applications"]["shop"]["snapshots"]
            .as_array()
            .unwrap()
            .len(),
        2
    );

    let ops = f.operations();
    assert_eq!(ops.len(), 2);
    assert_eq!(ops[1]["imported"], true);
    assert_eq!(ops[1]["kind"], "backup");
    assert_eq!(ops[1]["status"], "success");
    assert_eq!(ops[1]["snapshot_ids"][0], first["id"]);
    assert_eq!(ops[0]["imported"], false);

    // Seeded once: a later run imports nothing more.
    f.json(&["backup", "run"], 0);
    assert_eq!(f.operations().len(), 3);
    assert_eq!(
        std::fs::read_to_string(&backup).expect("backup"),
        v1,
        "never overwritten"
    );
}

/// DECISIONS §5: downgrade is refused rather than silently wrong. The
/// released 2.0.3 binary (CI pins it as VAULTLINE_2X_BIN) must reject a
/// version 2 state.
#[test]
#[ignore = "needs the released 2.0.3 binary (VAULTLINE_2X_BIN); the Linux CI jobs run it"]
fn v2_state_is_refused_by_the_2x_binary() {
    let bin =
        std::env::var_os("VAULTLINE_2X_BIN").expect("VAULTLINE_2X_BIN names the 2.0.3 binary");
    let dir = tempfile::tempdir().expect("tempdir");
    let config = dir.path().join("vaultline.yml");
    std::fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/config-v1/init-local.yml"),
        &config,
    )
    .expect("a 2.x config");
    let state_dir = dir.path().join("state");
    std::fs::create_dir_all(&state_dir).expect("dir");
    std::fs::write(
        state_dir.join("state.json"),
        r#"{"version": 2, "applications": {}}"#,
    )
    .expect("state");
    let out = Command::new(&bin)
        .args(["backup", "list", "--config"])
        .arg(&config)
        .env("VAULTLINE_STATE_DIR", &state_dir)
        .output()
        .expect("2.0.3 runs");
    assert_ne!(
        out.status.code(),
        Some(0),
        "2.x refuses a v2 state: {out:?}"
    );
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("version 2"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}
