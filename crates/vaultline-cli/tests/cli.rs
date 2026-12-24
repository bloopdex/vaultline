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

// -- The 3.0 automation contract (DECISIONS §4, §9) -----------------------

/// stdout of a `--json` command parses as exactly one JSON value, which
/// carries the contract fields matching the process exit status.
fn one_document(output: &std::process::Output, schema: &str) -> serde_json::Value {
    let mut stream =
        serde_json::Deserializer::from_slice(&output.stdout).into_iter::<serde_json::Value>();
    let doc = stream
        .next()
        .expect("one document")
        .expect("stdout is JSON");
    assert!(
        stream.next().is_none(),
        "stdout holds more than one document"
    );
    assert_eq!(doc["schema"], schema);
    assert_eq!(
        doc["exit_code"].as_i64(),
        output.status.code().map(i64::from),
        "{doc}"
    );
    doc
}

#[test]
fn json_stdout_is_one_document() {
    let dir = tempfile::tempdir().expect("tempdir");
    let good = dir.path().join("vaultline.yml");
    std::fs::write(&good, VALID).expect("write fixture");
    let bad = dir.path().join("bad.yml");
    std::fs::write(&bad, VALID.replace("level: 3", "level: 9")).expect("write fixture");

    let output = vaultline()
        .args(["validate", "--json", "--config"])
        .arg(&good)
        .output()
        .expect("run");
    let doc = one_document(&output, "vaultline.validate/1");
    assert_eq!(doc["outcome"], "success");
    assert_eq!(doc["valid"], true);

    let output = vaultline()
        .args(["validate", "--json", "--config"])
        .arg(&bad)
        .output()
        .expect("run");
    let doc = one_document(&output, "vaultline.validate/1");
    assert_eq!(doc["outcome"], "failed");
    assert_eq!(doc["category"], "config");
    assert_eq!(doc["valid"], false);

    let output = vaultline()
        .args(["version", "--json"])
        .output()
        .expect("run");
    let doc = one_document(&output, "vaultline.version/1");
    assert_eq!(doc["version"], env!("CARGO_PKG_VERSION"));

    // A failure before any data exists still prints the document.
    let output = vaultline()
        .args(["validate", "--json", "--config"])
        .arg(dir.path().join("missing.yml"))
        .output()
        .expect("run");
    let doc = one_document(&output, "vaultline.validate/1");
    assert_eq!(doc["outcome"], "failed");
    assert!(doc["message"].as_str().is_some_and(|m| !m.is_empty()));
}

/// A fake restic that reports the given version (and nothing else).
fn fake_restic(dir: &std::path::Path, version_line: &str) -> std::path::PathBuf {
    #[cfg(windows)]
    {
        let path = dir.join("restic.cmd");
        std::fs::write(
            &path,
            format!("@echo off\r\necho {version_line}\r\nexit /b 0\r\n"),
        )
        .expect("write fake restic");
        path
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join("restic");
        std::fs::write(&path, format!("#!/bin/sh\necho '{version_line}'\nexit 0\n"))
            .expect("write fake restic");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        path
    }
}

/// The restic floor (DECISIONS §9): restic below 0.17.1 is refused before
/// any use, with exit 8 and the upgrade path; at the floor it is accepted
/// (the fake then fails later, for an unrelated reason, never with 8).
#[test]
fn restic_below_the_floor_is_refused_with_exit_8() {
    let dir = tempfile::tempdir().expect("tempdir");
    let config = dir.path().join("vaultline.yml");
    std::fs::write(&config, VALID).expect("write fixture");
    for (version, refused) in [
        ("restic 0.16.4 compiled with go1.21.6 on linux/amd64", true),
        ("restic 0.17.0 compiled with go1.22.5 on linux/amd64", true),
        ("restic 0.17.1 compiled with go1.22.5 on linux/amd64", false),
    ] {
        let bin_dir = tempfile::tempdir().expect("tempdir");
        let fake = fake_restic(bin_dir.path(), version);
        let output = vaultline()
            .args(["backup", "unlock", "--config"])
            .arg(&config)
            .env("VAULTLINE_RESTIC_BIN", &fake)
            .env("VAULTLINE_STATE_DIR", dir.path().join("state"))
            .env("RESTIC_PASSWORD_THORNWA", "pw")
            .output()
            .expect("run");
        let stderr = String::from_utf8_lossy(&output.stderr);
        if refused {
            assert_eq!(output.status.code(), Some(8), "{version}: {stderr}");
            assert!(stderr.contains("0.17.1 or newer"), "{stderr}");
        } else {
            assert_ne!(output.status.code(), Some(8), "{version}: {stderr}");
        }
    }
}

/// Run by the restic 0.16.4 CI job only: the REAL Ubuntu 24.04 engine on
/// PATH is refused with exit 8 (the other jobs run the full suite).
#[test]
#[ignore = "needs restic < 0.17.1 on PATH: the CI 0.16.4 refusal job runs it"]
fn installed_restic_below_the_floor_is_refused() {
    let dir = tempfile::tempdir().expect("tempdir");
    let config = dir.path().join("vaultline.yml");
    std::fs::write(&config, VALID).expect("write fixture");
    let output = vaultline()
        .args(["backup", "unlock", "--config"])
        .arg(&config)
        .env_remove("VAULTLINE_RESTIC_BIN")
        .env("VAULTLINE_STATE_DIR", dir.path().join("state"))
        .env("RESTIC_PASSWORD_THORNWA", "pw")
        .output()
        .expect("run");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(8), "{stderr}");
    assert!(stderr.contains("is too old"), "{stderr}");
}
