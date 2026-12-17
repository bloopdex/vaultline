//! End-to-end CLI tests: the real binary, real files, the documented exit
//! codes. These pin the contract in docs/cli.md.

use assert_cmd::Command;
use predicates::prelude::*;

/// The valid configuration the template promises to be (mirrors the core
/// crate's fixture).
const VALID: &str = r#"
application:
  name: thornwa
  sources:
    files:
      - name: uploads
        paths: ["/srv/thornwa/uploads"]
    config_refs:
      - name: env
        path: /srv/thornwa/.env
  storage:
    kind: local
    path: /var/backups/thornwa
    password_env: RESTIC_PASSWORD_THORNWA
  retention:
    keep_last: 14
  verification:
    level: 3
  restore:
    steps:
      - restore_files: { source: uploads, target: /srv/thornwa/uploads }
"#;

fn vaultline() -> Command {
    Command::cargo_bin("vaultline").expect("binary built by cargo")
}

#[test]
fn version_reports_the_crate_version() {
    vaultline()
        .arg("--version")
        .assert()
        .success()
        .stdout(predicate::str::contains(env!("CARGO_PKG_VERSION")));
}

#[test]
fn init_writes_a_template_that_validate_accepts() {
    let dir = tempfile::tempdir().expect("tempdir");
    let config = dir.path().join("vaultline.yml");

    vaultline()
        .args([
            "init",
            "--name",
            "thornwa-test",
            "--template",
            "local",
            "--config",
        ])
        .arg(&config)
        .assert()
        .success()
        .stdout(predicate::str::contains("configuration valid"));

    vaultline()
        .args(["validate", "--config"])
        .arg(&config)
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "configuration valid: thornwa-test",
        ));
}

#[test]
fn init_refuses_to_overwrite() {
    let dir = tempfile::tempdir().expect("tempdir");
    let config = dir.path().join("vaultline.yml");
    std::fs::write(&config, VALID).expect("seed file");

    vaultline()
        .args([
            "init",
            "--name",
            "other-app",
            "--template",
            "local",
            "--config",
        ])
        .arg(&config)
        .assert()
        .code(2)
        .stderr(predicate::str::contains("refusing to overwrite"));

    // The original file is untouched.
    assert_eq!(std::fs::read_to_string(&config).expect("read"), VALID);
}

#[test]
fn init_rejects_an_invalid_name() {
    let dir = tempfile::tempdir().expect("tempdir");
    let config = dir.path().join("vaultline.yml");

    vaultline()
        .args(["init", "--name", "Bad Name!", "--config"])
        .arg(&config)
        .assert()
        .code(2)
        .stderr(predicate::str::contains("application.name"));

    assert!(!config.exists(), "no file may be written for a bad name");
}

#[test]
fn validate_missing_file_is_operational() {
    let dir = tempfile::tempdir().expect("tempdir");
    vaultline()
        .args(["validate", "--config"])
        .arg(dir.path().join("nope.yml"))
        .assert()
        .code(1)
        .stderr(predicate::str::contains("cannot read configuration file"));
}

#[test]
fn validate_reports_every_error_not_just_the_first() {
    let dir = tempfile::tempdir().expect("tempdir");
    let config = dir.path().join("bad.yml");
    std::fs::write(&config, VALID.replace("keep_last: 14", "keep_last: 0")).expect("write fixture");

    vaultline()
        .args(["validate", "--config"])
        .arg(&config)
        .assert()
        .code(2)
        .stderr(predicate::str::contains("delete everything"));
}

#[test]
fn validate_rejects_unknown_fields() {
    let dir = tempfile::tempdir().expect("tempdir");
    let config = dir.path().join("bad.yml");
    std::fs::write(
        &config,
        VALID.replace("name: thornwa", "name: thornwa\n  colour: blue"),
    )
    .expect("write fixture");

    vaultline()
        .args(["validate", "--config"])
        .arg(&config)
        .assert()
        .code(2)
        .stderr(predicate::str::contains("unknown field"));
}

#[test]
fn validate_json_output_is_machine_readable() {
    let dir = tempfile::tempdir().expect("tempdir");
    let config = dir.path().join("vaultline.yml");
    std::fs::write(&config, VALID).expect("write fixture");

    let output = vaultline()
        .args(["validate", "--config"])
        .arg(&config)
        .arg("--json")
        .output()
        .expect("run");
    assert_eq!(output.status.code(), Some(0));

    let value: serde_json::Value = serde_json::from_slice(&output.stdout).expect("valid JSON");
    assert_eq!(value["valid"], true);
    assert_eq!(value["application"], "thornwa");
    assert_eq!(value["summary"]["verification_level"], 3);
}

#[test]
fn validate_json_output_reports_invalid_with_errors() {
    let dir = tempfile::tempdir().expect("tempdir");
    let config = dir.path().join("bad.yml");
    std::fs::write(&config, VALID.replace("level: 3", "level: 9")).expect("write fixture");

    let output = vaultline()
        .args(["validate", "--config"])
        .arg(&config)
        .arg("--json")
        .output()
        .expect("run");
    assert_eq!(output.status.code(), Some(2));

    let value: serde_json::Value = serde_json::from_slice(&output.stdout).expect("valid JSON");
    assert_eq!(value["valid"], false);
    assert!(
        value["errors"]
            .as_array()
            .is_some_and(|errors| !errors.is_empty())
    );
}

// -- The v2 init/template surface (ADR-010) -------------------------------

/// Every selectable template writes a file `validate` accepts.
#[test]
fn init_s3_template_validates() {
    let dir = tempfile::tempdir().expect("tempdir");
    let config = dir.path().join("vaultline.yml");

    vaultline()
        .args([
            "init",
            "--name",
            "thornwa-test",
            "--template",
            "s3",
            "--config",
        ])
        .arg(&config)
        .assert()
        .success();

    vaultline()
        .args(["validate", "--config"])
        .arg(&config)
        .assert()
        .success()
        .stdout(predicate::str::contains("storage s3"));
}

#[test]
fn init_sftp_template_validates() {
    let dir = tempfile::tempdir().expect("tempdir");
    let config = dir.path().join("vaultline.yml");

    vaultline()
        .args([
            "init",
            "--name",
            "thornwa-test",
            "--template",
            "sftp",
            "--config",
        ])
        .arg(&config)
        .assert()
        .success();

    vaultline()
        .args(["validate", "--config"])
        .arg(&config)
        .assert()
        .success()
        .stdout(predicate::str::contains("storage sftp"));
}

/// The ftp template (ADR-011) writes a valid FTPS configuration whose
/// `validate` summary names the transport security.
#[test]
fn init_ftp_template_writes_a_valid_ftps_config() {
    let dir = tempfile::tempdir().expect("tempdir");
    let config = dir.path().join("vaultline.yml");

    vaultline()
        .args(["init", "--name", "my-app", "--template", "ftp", "--config"])
        .arg(&config)
        .assert()
        .success();
    let written = std::fs::read_to_string(&config).expect("written");
    assert!(written.contains("tls: explicit"), "{written}");

    vaultline()
        .args(["validate", "--config"])
        .arg(&config)
        .assert()
        .success()
        .stdout(predicate::str::contains("storage ftp (FTPS, explicit TLS)"));
}

/// Plaintext FTP validates only with a visible warning and a label that
/// says PLAINTEXT — never presented as a secure transport (ADR-011).
#[test]
fn validate_flags_plaintext_ftp() {
    let dir = tempfile::tempdir().expect("tempdir");
    let config = dir.path().join("vaultline.yml");
    vaultline()
        .args(["init", "--name", "my-app", "--template", "ftp", "--config"])
        .arg(&config)
        .assert()
        .success();
    let plaintext = std::fs::read_to_string(&config)
        .expect("written")
        .replace("tls: explicit", "tls: none");
    std::fs::write(&config, plaintext).expect("rewrite");

    let output = vaultline()
        .args(["validate", "--config"])
        .arg(&config)
        .output()
        .expect("runs");
    assert!(output.status.success());
    let all = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(all.contains("PLAINTEXT"), "{all}");
    assert!(all.contains("unencrypted"), "{all}");
}

/// An unsupported backend (gcs — not implemented, ADR-009) is a usage error.
#[test]
fn init_unknown_template_is_usage_error() {
    let dir = tempfile::tempdir().expect("tempdir");
    let config = dir.path().join("vaultline.yml");

    vaultline()
        .args(["init", "--name", "x", "--template", "gcs", "--config"])
        .arg(&config)
        .assert()
        .code(2)
        .stderr(predicate::str::contains("gcs"));
    assert!(
        !config.exists(),
        "no file may be written for an unknown template"
    );
}

/// Without a terminal and without --template, init fails safely naming
/// the kinds — nothing is guessed.
#[test]
fn init_non_tty_without_template_fails_safely() {
    let dir = tempfile::tempdir().expect("tempdir");
    let config = dir.path().join("vaultline.yml");

    vaultline()
        .args(["init", "--name", "x", "--config"])
        .arg(&config)
        .assert()
        .code(2)
        .stderr(predicate::str::contains("--template is required"))
        .stderr(predicate::str::contains("local, s3, sftp"));
    assert!(
        !config.exists(),
        "no file may be written without a chosen template"
    );
}

/// The removed v1 TOML format is refused by name at every entry point.
#[test]
fn init_refuses_v1_toml_config_path() {
    let dir = tempfile::tempdir().expect("tempdir");
    let config = dir.path().join("vaultline.toml");

    vaultline()
        .args(["init", "--name", "x", "--template", "local", "--config"])
        .arg(&config)
        .assert()
        .code(2)
        .stderr(predicate::str::contains("removed v1 TOML"));
}

#[test]
fn validate_refuses_v1_toml_config_path() {
    let dir = tempfile::tempdir().expect("tempdir");
    let config = dir.path().join("vaultline.toml");
    std::fs::write(&config, "legacy").expect("write fixture");

    vaultline()
        .args(["validate", "--config"])
        .arg(&config)
        .assert()
        .code(2)
        .stderr(predicate::str::contains("removed v1 TOML"));
}

/// The refusal also holds on the command path that goes through
/// `config::load` (every backup/restore/… command) — not just validate.
#[test]
fn backup_run_refuses_v1_toml_config_path() {
    let dir = tempfile::tempdir().expect("tempdir");
    let config = dir.path().join("vaultline.toml");
    std::fs::write(&config, "legacy").expect("write fixture");

    vaultline()
        .args(["backup", "run", "--config"])
        .arg(&config)
        .assert()
        .code(2)
        .stderr(predicate::str::contains("removed v1 TOML"));
}

/// `validate` enforces the same 10 MiB cap as every other command
/// (the hardening closure in ADR-010).
#[test]
fn validate_enforces_the_size_cap() {
    let dir = tempfile::tempdir().expect("tempdir");
    let config = dir.path().join("huge.yml");
    let mut contents = String::from("# ");
    contents.push_str(&"x".repeat(10 * 1024 * 1024));
    std::fs::write(&config, contents).expect("write fixture");

    vaultline()
        .args(["validate", "--config"])
        .arg(&config)
        .assert()
        .code(2)
        .stderr(predicate::str::contains("limit"));
}
