//! Config v2 and named policies (D-3, D-4), against the real restic
//! binary: one snapshot per policy group, per-policy retention, policy
//! selection for verify and restore, schedules and timers per policy, and
//! `vaultline config migrate`.

mod support;
use support::skip;

use std::path::{Path, PathBuf};
use std::process::Command;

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

/// Two policies: `uploads` nightly (the default, first declared) and the
/// `db` directory hourly.
const V2: &str = r#"
version: 2
application:
  name: shop
  sources:
    files:
      - name: uploads
        paths: ["{uploads}"]
      - name: db
        paths: ["{db}"]
        policy: hourly
  storage:
    kind: local
    path: "{repos}"
    password_env: VAULTLINE_TEST_PASSWORD
  policies:
    - name: nightly
      schedule: "0 3 * * *"
      retention: { keep_last: 1 }
      verification: { level: 1 }
    - name: hourly
      schedule: "0 * * * *"
      retention: { keep_last: 2 }
      verification: { level: 1 }
  restore:
    steps:
      - restore_files: { source: uploads, target: "{restore}/uploads" }
      - restore_files: { source: db, target: "{restore}/db" }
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
        for (sub, file) in [("uploads", "photo.txt"), ("db", "rows.txt")] {
            std::fs::create_dir_all(dir.path().join(sub)).expect("dir");
            std::fs::write(dir.path().join(sub).join(file), sub).expect("file");
        }
        let config = dir.path().join("vaultline.yml");
        let contents = V2
            .replace("{uploads}", &yaml_path(&dir.path().join("uploads")))
            .replace("{db}", &yaml_path(&dir.path().join("db")))
            .replace("{repos}", &yaml_path(&dir.path().join("repos")))
            .replace("{restore}", &yaml_path(&dir.path().join("restored")));
        std::fs::write(&config, contents).expect("config");
        Self { dir, config }
    }

    fn cmd(&self, args: &[&str]) -> assert_cmd::Command {
        let mut cmd = vaultline();
        cmd.env("VAULTLINE_TEST_PASSWORD", "test-password")
            .env("VAULTLINE_STATE_DIR", self.dir.path().join("state"))
            .args(args)
            .arg("--config")
            .arg(&self.config);
        cmd
    }

    fn json(&self, args: &[&str], code: i32) -> serde_json::Value {
        let out = self.cmd(args).arg("--json").output().expect("runs");
        assert_eq!(
            out.status.code(),
            Some(code),
            "{args:?}\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).expect("one JSON document")
    }

    /// The engine snapshots carrying `tag`.
    fn tagged(&self, tag: &str) -> Vec<serde_json::Value> {
        let out = Command::new(restic_bin().expect("gated"))
            .arg("-r")
            .arg(self.dir.path().join("repos").join("shop"))
            .args(["--json", "snapshots", "--tag", tag])
            .env("RESTIC_PASSWORD", "test-password")
            .output()
            .expect("restic runs");
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).expect("snapshot list")
    }

    fn state(&self) -> serde_json::Value {
        let text = std::fs::read_to_string(self.dir.path().join("state").join("state.json"))
            .expect("state");
        serde_json::from_str(&text).expect("state json")
    }
}

fn gated() -> Option<Fixture> {
    if restic_bin().is_none() {
        skip("restic is not installed");
        return None;
    }
    Some(Fixture::new())
}

#[test]
fn each_policy_is_backed_up_into_its_own_snapshot() {
    let Some(f) = gated() else { return };
    let doc = f.json(&["backup", "run"], 0);
    let snapshots = doc["snapshots"].as_array().expect("snapshots");
    let policies: Vec<&str> = snapshots
        .iter()
        .map(|s| s["policy"].as_str().expect("policy"))
        .collect();
    assert_eq!(
        policies,
        ["nightly", "hourly"],
        "the default policy runs first"
    );
    assert_eq!(doc["failed"], serde_json::json!([]));
    for s in snapshots {
        assert_eq!(s["manifest"]["verified"], true);
    }
    assert_eq!(f.tagged("vl-policy=nightly").len(), 1);
    assert_eq!(f.tagged("vl-policy=hourly").len(), 1);
    let nightly = &snapshots[0]["source_manifest"]["entries"];
    assert_eq!(nightly.as_array().expect("entries").len(), 1);
    assert_eq!(
        nightly[0]["name"], "uploads",
        "a group holds only its own components"
    );
    let recorded = f.state()["applications"]["shop"]["snapshots"]
        .as_array()
        .expect("recorded")
        .len();
    assert_eq!(recorded, 2);
}

#[test]
fn backup_policy_runs_only_that_group() {
    let Some(f) = gated() else { return };
    let doc = f.json(&["backup", "run", "--policy", "hourly"], 0);
    assert_eq!(
        doc["policy"], "hourly",
        "one group keeps the single-snapshot document"
    );
    assert_eq!(f.tagged("vaultline").len(), 1);
    let doc = f.json(&["backup", "run", "--policy", "weekly"], 2);
    assert_eq!(doc["category"], "usage");
    assert!(
        doc["message"]
            .as_str()
            .expect("message")
            .contains("no policy \"weekly\"")
    );
}

/// D-4: one group failing does not stop the others, and the run is
/// partial with the failed group named.
#[test]
fn a_failed_policy_group_makes_the_run_partial() {
    let Some(f) = gated() else { return };
    std::fs::remove_dir_all(f.dir.path().join("db")).expect("remove db");
    let doc = f.json(&["backup", "run"], 3);
    assert_eq!(doc["category"], "partial");
    assert_eq!(doc["snapshots"].as_array().expect("snapshots").len(), 1);
    assert_eq!(doc["snapshots"][0]["policy"], "nightly");
    assert_eq!(doc["failed"][0]["policy"], "hourly");
    assert!(doc["message"].as_str().expect("message").contains("hourly"));
    assert_eq!(f.tagged("vl-policy=nightly").len(), 1);
}

/// Retention per policy, and the ADR-005 invariant made executable: the
/// snapshots an apply forgets are exactly the ones the dry run named.
#[test]
fn prune_plans_each_policy_and_apply_forgets_exactly_the_preview() {
    let Some(f) = gated() else { return };
    for _ in 0..3 {
        f.json(&["backup", "run"], 0);
    }
    assert_eq!(f.tagged("vaultline").len(), 6);
    let preview = f.json(&["backup", "prune"], 0);
    let forget: Vec<String> = preview["plan"]
        .as_array()
        .expect("plan")
        .iter()
        .filter(|d| d["action"] != "keep")
        .map(|d| d["snapshot_id"].as_str().expect("id").to_string())
        .collect();
    assert_eq!(
        preview["to_forget"], 3,
        "nightly keeps 1 of 3, hourly 2 of 3: {preview}"
    );
    assert!(
        preview["plan"][0]["reasons"][0]
            .as_str()
            .expect("reason")
            .starts_with("policy ")
    );
    // Each decision names its policy, and the preview names the rules.
    for decision in preview["plan"].as_array().expect("plan") {
        let policy = decision["policy"].as_str().expect("policy");
        assert!(policy == "nightly" || policy == "hourly", "{decision}");
    }
    assert_eq!(preview["policies"].as_array().expect("policies").len(), 2);

    let applied = f.json(&["backup", "prune", "--apply"], 0);
    assert_eq!(applied["applied"], true);
    let mut forgotten: Vec<String> =
        f.state()["applications"]["shop"]["operations"]["prunes"][0]["forgotten"]
            .as_array()
            .expect("forgotten")
            .iter()
            .map(|v| v.as_str().expect("id").to_string())
            .collect();
    let mut expected = forget.clone();
    forgotten.sort();
    expected.sort();
    assert_eq!(
        forgotten, expected,
        "apply forgot exactly the previewed set"
    );
    // The history records both sides: the preview's set equals the apply's.
    let history = std::fs::read_to_string(
        f.dir
            .path()
            .join("state")
            .join("history")
            .join("shop.jsonl"),
    )
    .expect("history");
    let ids_of = |kind: &str| -> Vec<String> {
        let line = history
            .lines()
            .rev()
            .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
            .find(|l| l["event"] == "finished" && l["kind"] == kind)
            .unwrap_or_else(|| panic!("a finished {kind}"));
        let mut ids: Vec<String> = line["snapshot_ids"]
            .as_array()
            .expect("snapshot_ids")
            .iter()
            .map(|v| v.as_str().expect("id").to_string())
            .collect();
        ids.sort();
        ids
    };
    assert_eq!(ids_of("prune-preview"), expected);
    assert_eq!(ids_of("prune"), expected);
    assert_eq!(f.tagged("vl-policy=nightly").len(), 1);
    assert_eq!(f.tagged("vl-policy=hourly").len(), 2);
}

#[test]
fn latest_names_a_policy_when_there_are_several() {
    let Some(f) = gated() else { return };
    f.json(&["backup", "run"], 0);
    let doc = f.json(&["restore", "latest"], 2);
    assert!(
        doc["message"]
            .as_str()
            .expect("message")
            .contains("--policy"),
        "{doc}"
    );
    let doc = f.json(&["backup", "verify", "latest"], 2);
    assert!(
        doc["message"]
            .as_str()
            .expect("message")
            .contains("--policy"),
        "{doc}"
    );

    f.json(&["backup", "verify", "latest", "--policy", "hourly"], 0);
    let restored = f.dir.path().join("restored");
    let staging = f.dir.path().join("staging").display().to_string();
    f.cmd(&[
        "restore", "latest", "--policy", "hourly", "--target", &staging,
    ])
    .assert()
    .success();
    assert!(restored.join("db").exists(), "the hourly group is restored");
    assert!(
        !restored.join("uploads").exists(),
        "the other group is not touched"
    );

    let nightly_id = f.state()["applications"]["shop"]["snapshots"][0]["id"]
        .as_str()
        .expect("id")
        .to_string();
    let doc = f.json(&["backup", "inspect", &nightly_id, "--policy", "hourly"], 2);
    assert!(
        doc["message"]
            .as_str()
            .expect("message")
            .contains("belongs to policy \"nightly\""),
        "{doc}"
    );
}

#[test]
fn schedule_run_runs_each_due_policy() {
    let Some(f) = gated() else { return };
    let doc = f.json(&["schedule", "run"], 0);
    let policies = doc["policies"].as_array().expect("policies");
    assert_eq!(policies.len(), 2);
    for (p, name) in policies.iter().zip(["nightly", "hourly"]) {
        assert_eq!(p["policy"], name);
        assert_eq!(p["ran"], serde_json::json!(["backup"]), "{p}");
        assert_eq!(p["jobs"]["backup"]["policy"], name);
    }
    let doc = f.json(&["schedule", "run"], 0);
    for p in doc["policies"].as_array().expect("policies") {
        assert_eq!(
            p["ran"],
            serde_json::json!([]),
            "nothing is due right after: {p}"
        );
    }
}

#[test]
fn timers_are_generated_per_policy() {
    let f = Fixture::new();
    let out = f.dir.path().join("units");
    let mut cmd = vaultline();
    cmd.args(["timer", "generate", "--config"])
        .arg(&f.config)
        .arg("--out")
        .arg(&out)
        .assert()
        .success();
    for unit in ["vaultline-shop-nightly", "vaultline-shop-hourly"] {
        let service = std::fs::read_to_string(out.join(format!("{unit}.service"))).expect(unit);
        let policy = unit.rsplit('-').next().expect("policy");
        assert!(
            service.contains(&format!(" backup run --policy {policy} --config ")),
            "{service}"
        );
        assert!(out.join(format!("{unit}.timer")).exists());
    }
    assert!(!out.join("vaultline-shop.service").exists());
}

// --- config migrate (DECISIONS §5) -------------------------------------

fn v1_fixture(dir: &Path) -> PathBuf {
    let src = format!(
        "{}/tests/fixtures/config-v1/init-local.yml",
        env!("CARGO_MANIFEST_DIR")
    );
    let path = dir.join("vaultline.yml");
    std::fs::copy(src, &path).expect("copy");
    path
}

#[test]
fn config_migrate_previews_and_writes_nothing() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = v1_fixture(dir.path());
    let before = std::fs::read(&path).expect("read");
    let out = vaultline()
        .args(["config", "migrate", "--config"])
        .arg(&path)
        .output()
        .expect("runs");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("version: 2") && stdout.contains("policies:"),
        "{stdout}"
    );
    assert!(stdout.contains("# - "), "the diff is printed: {stdout}");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("comments"),
        "the preview warns about comments"
    );
    assert_eq!(
        std::fs::read(&path).expect("read"),
        before,
        "the preview writes nothing"
    );
    assert!(!dir.path().join("vaultline.yml.v1.bak").exists());

    let doc: serde_json::Value = serde_json::from_slice(
        &vaultline()
            .args(["config", "migrate", "--json", "--config"])
            .arg(&path)
            .output()
            .expect("runs")
            .stdout,
    )
    .expect("json");
    assert_eq!(doc["schema"], "vaultline.config-migrate/1");
    assert_eq!(doc["lossless"], true);
    assert_eq!(doc["written"], false);
    assert!(
        doc["diff"]
            .as_array()
            .expect("diff")
            .iter()
            .any(|l| l == "+ version: 2")
    );
}

#[test]
fn config_migrate_check_passes_for_a_lossless_migration() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = v1_fixture(dir.path());
    vaultline()
        .args(["config", "migrate", "--check", "--config"])
        .arg(&path)
        .assert()
        .success();
    std::fs::write(&path, "application:\n  name: Bad\n").expect("write");
    vaultline()
        .args(["config", "migrate", "--check", "--config"])
        .arg(&path)
        .assert()
        .code(2);
}

#[test]
fn config_migrate_write_keeps_the_original_and_never_overwrites_a_backup() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = v1_fixture(dir.path());
    let original = std::fs::read_to_string(&path).expect("read");
    let backup = dir.path().join("vaultline.yml.v1.bak");

    // An existing backup is never overwritten, and the file is untouched.
    std::fs::write(&backup, "earlier").expect("write");
    let out = vaultline()
        .args(["config", "migrate", "--write", "--config"])
        .arg(&path)
        .output()
        .expect("runs");
    assert_eq!(
        out.status.code(),
        Some(2),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stderr).contains("already exists"));
    assert_eq!(std::fs::read_to_string(&path).expect("read"), original);
    assert_eq!(std::fs::read_to_string(&backup).expect("read"), "earlier");
    std::fs::remove_file(&backup).expect("remove");

    vaultline()
        .args(["config", "migrate", "--write", "--config"])
        .arg(&path)
        .assert()
        .success();
    assert_eq!(
        std::fs::read_to_string(&backup).expect("backup"),
        original,
        "the original is kept"
    );
    let migrated = std::fs::read_to_string(&path).expect("read");
    assert!(migrated.starts_with("version: 2"), "{migrated}");
    let out = vaultline()
        .args(["validate", "--json", "--config"])
        .arg(&path)
        .output()
        .expect("runs");
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).expect("json");
    assert_eq!(doc["valid"], true);
    assert_eq!(doc["config_version"], 2);
    // Migrating again is a no-op.
    let out = vaultline()
        .args(["config", "migrate", "--write", "--config"])
        .arg(&path)
        .output()
        .expect("runs");
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("already version 2"));
}

#[test]
fn a_v1_config_still_runs_and_warns_to_migrate() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = v1_fixture(dir.path());
    let out = vaultline()
        .args(["validate", "--config"])
        .arg(&path)
        .output()
        .expect("runs");
    assert!(out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("version 1") && stderr.contains("vaultline config migrate"),
        "{stderr}"
    );
    let out = vaultline()
        .args(["config", "validate", "--config"])
        .arg(&path)
        .output()
        .expect("runs");
    assert!(out.status.success(), "config validate is validate");
}

/// DECISIONS §5: downgrade is refused, not silently wrong. The released
/// 2.0.3 binary (CI pins it as VAULTLINE_2X_BIN) must reject a version 2
/// configuration.
#[test]
#[ignore = "needs the released 2.0.3 binary (VAULTLINE_2X_BIN); the Linux CI jobs run it"]
fn v2_config_is_refused_by_the_2x_parser() {
    let bin =
        std::env::var_os("VAULTLINE_2X_BIN").expect("VAULTLINE_2X_BIN names the 2.0.3 binary");
    let f = Fixture::new();
    let version = Command::new(&bin)
        .arg("--version")
        .output()
        .expect("2.0.3 runs");
    assert!(
        String::from_utf8_lossy(&version.stdout).contains("2.0.3"),
        "{version:?}"
    );
    let out = Command::new(&bin)
        .args(["validate", "--config"])
        .arg(&f.config)
        .output()
        .expect("runs");
    assert_eq!(
        out.status.code(),
        Some(2),
        "2.x refuses a v2 config: {out:?}"
    );
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("version"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}
