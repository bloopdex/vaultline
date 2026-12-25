//! The upgrade test (DECISIONS §11.5, roadmap Phase 8): an installation
//! made by the released 2.0.3 binary is upgraded to 3.0, used, and rolled
//! back with the steps in docs/migration-3.0.md ("Rolling back to 2.x").
//! Real restic, real binaries; CI pins 2.0.3 as VAULTLINE_2X_BIN.

mod support;
use support::skip;

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::Value;

const PASSWORD: &str = "upgrade-test-password";

/// A 2.x (version 1) configuration: no `version:` line, top-level
/// schedule, retention and verification.
const CONFIG_V1: &str = r#"application:
  name: shop
  schedule: "0 3 * * *"
  sources:
    files:
      - name: uploads
        paths: ["{uploads}"]
  storage:
    kind: local
    path: "{repos}"
    password_env: VAULTLINE_TEST_PASSWORD
  retention:
    keep_last: 5
  verification:
    level: 1
  restore:
    steps:
      - restore_files: { source: uploads, target: "{restore}/uploads" }
"#;

fn yaml_path(p: &Path) -> String {
    p.display().to_string().replace('\\', "/")
}

fn text(out: &Output) -> String {
    format!(
        "exit {:?}\nstdout: {}\nstderr: {}",
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

struct Install {
    dir: tempfile::TempDir,
    config: PathBuf,
    v2x: PathBuf,
}

impl Install {
    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn run(&self, bin: &Path, args: &[&str]) -> Output {
        Command::new(bin)
            .args(args)
            .arg("--config")
            .arg(&self.config)
            .env("VAULTLINE_TEST_PASSWORD", PASSWORD)
            .env("VAULTLINE_STATE_DIR", self.path("state"))
            .output()
            .expect("runs")
    }

    fn v2(&self, args: &[&str]) -> Output {
        self.run(&self.v2x, args)
    }

    fn v3(&self, args: &[&str]) -> Output {
        self.run(Path::new(env!("CARGO_BIN_EXE_vaultline")), args)
    }

    fn ok(out: Output, what: &str) -> Value {
        assert_eq!(out.status.code(), Some(0), "{what}: {}", text(&out));
        serde_json::from_slice(&out.stdout).unwrap_or(Value::Null)
    }

    fn snapshots(doc: &Value) -> Vec<Value> {
        // 2.0.3 prints a bare array; 3.0 one document with `snapshots`.
        doc.as_array()
            .or_else(|| doc["snapshots"].as_array())
            .expect("snapshots")
            .clone()
    }
}

fn find_file(dir: &Path, name: &str) -> Option<PathBuf> {
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if let Some(found) = find_file(&path, name) {
                return Some(found);
            }
        } else if path.file_name().is_some_and(|n| n == name) {
            return Some(path);
        }
    }
    None
}

#[test]
#[ignore = "needs the released 2.0.3 binary (VAULTLINE_2X_BIN); the Linux CI jobs run it"]
fn a_2x_install_upgrades_to_3_and_rolls_back() {
    let v2x = PathBuf::from(
        std::env::var_os("VAULTLINE_2X_BIN").expect("VAULTLINE_2X_BIN names the 2.0.3 binary"),
    );
    if Command::new("restic").arg("version").output().is_err() {
        skip("restic is not installed");
        return;
    }
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir_all(dir.path().join("uploads")).expect("dir");
    let photo = dir.path().join("uploads").join("photo.txt");
    std::fs::write(&photo, "made by 2.0.3").expect("file");
    let config = dir.path().join("vaultline.yml");
    let original = CONFIG_V1
        .replace("{uploads}", &yaml_path(&dir.path().join("uploads")))
        .replace("{repos}", &yaml_path(&dir.path().join("repos")))
        .replace("{restore}", &yaml_path(&dir.path().join("restored")));
    std::fs::write(&config, &original).expect("config");
    let i = Install { dir, config, v2x };
    let state = i.path("state").join("state.json");

    // 1. The 2.0.3 installation: one backup.
    let version = i.v2x.clone();
    let out = Command::new(&version)
        .arg("--version")
        .output()
        .expect("2.0.3 runs");
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("2.0.3"),
        "{}",
        text(&out)
    );
    Install::ok(i.v2(&["backup", "run", "--json"]), "2.0.3 backup run");
    let old_list = Install::ok(i.v2(&["backup", "list", "--json"]), "2.0.3 backup list");
    let old_snapshots = Install::snapshots(&old_list);
    assert_eq!(old_snapshots.len(), 1);
    let state_v1 = std::fs::read_to_string(&state).expect("2.x state");

    // 2. Replace the binary: 3.0 reads the 2.x files unchanged.
    let list = Install::ok(
        i.v3(&["backup", "list", "--json"]),
        "3.0 reads the 2.x state",
    );
    assert_eq!(Install::snapshots(&list).len(), 1);
    let warned = i.v3(&["validate"]);
    assert!(
        String::from_utf8_lossy(&warned.stderr).contains("version 1"),
        "{}",
        text(&warned)
    );

    // 3. 3.0 restores the snapshot 2.0.3 made.
    let restore = i.v3(&[
        "restore",
        "latest",
        "--json",
        "--target",
        &yaml_path(&i.path("staging")),
    ]);
    Install::ok(restore, "3.0 restores a 2.0.3 snapshot");
    assert_eq!(
        std::fs::read_to_string(i.path("restored").join("uploads").join("photo.txt"))
            .expect("restored"),
        "made by 2.0.3"
    );

    // 4. Migrate the configuration and back up with 3.0.
    Install::ok(
        i.v3(&["config", "migrate", "--write"]),
        "config migrate --write",
    );
    let migrated = std::fs::read_to_string(&i.config).expect("config");
    assert!(migrated.contains("version: 2"), "{migrated}");
    let mut config_backup = i.config.as_os_str().to_owned();
    config_backup.push(".v1.bak");
    assert_eq!(
        std::fs::read_to_string(PathBuf::from(&config_backup)).expect(".v1.bak"),
        original
    );
    std::fs::write(&photo, "made by 3.0").expect("file");
    Install::ok(i.v3(&["backup", "run", "--json"]), "3.0 backup run");
    let state_backup = i.path("state").join("state.json.v1.bak");
    assert_eq!(
        std::fs::read_to_string(&state_backup).expect("state.json.v1.bak"),
        state_v1,
        "the 2.x state is kept byte for byte"
    );
    let list = Install::ok(i.v3(&["backup", "list", "--json"]), "3.0 backup list");
    let snapshots = Install::snapshots(&list);
    assert_eq!(snapshots.len(), 2);
    let engine_id = snapshots[1]["engine_snapshot"]["snapshot_id"]
        .as_str()
        .expect("engine id")
        .to_string();
    let history = Install::ok(i.v3(&["history", "--json"]), "3.0 history");
    let records = history["operations"].as_array().expect("operations");
    assert!(
        records.iter().any(|r| r["imported"] == true),
        "the 2.x snapshot is imported: {history}"
    );
    let status = i.v3(&["status", "--json", "--offline"]);
    let doc: Value = serde_json::from_slice(&status.stdout).expect("status json");
    assert!(doc["health"].is_object(), "{}", text(&status));

    // 5. 2.0.3 refuses the 3.0 files rather than misreading them.
    let refused = i.v2(&["backup", "list"]);
    assert_ne!(refused.status.code(), Some(0), "{}", text(&refused));

    // 6. Roll back as docs/migration-3.0.md says.
    std::fs::rename(PathBuf::from(&config_backup), &i.config).expect("mv config");
    std::fs::rename(&state_backup, &state).expect("mv state");
    let list = Install::ok(i.v2(&["backup", "list", "--json"]), "2.0.3 after rollback");
    assert_eq!(
        Install::snapshots(&list).len(),
        1,
        "the 3.0 snapshot is not in the 2.x state"
    );
    Install::ok(
        i.v2(&["backup", "run", "--json"]),
        "2.0.3 backs up after rollback",
    );

    // 7. 2.0.3 restores the snapshot 3.0 made, from the engine.
    let raw = i.path("raw");
    Install::ok(
        i.v2(&[
            "restore",
            "--from-engine",
            "--json",
            "--target",
            &yaml_path(&raw),
            &engine_id,
        ]),
        "2.0.3 restore --from-engine of a 3.0 snapshot",
    );
    let restored = find_file(&raw, "photo.txt").expect("photo.txt in the raw restore");
    assert_eq!(
        std::fs::read_to_string(restored).expect("raw"),
        "made by 3.0"
    );
}
