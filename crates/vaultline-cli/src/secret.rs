//! Reading secrets from their source (D-6): an environment variable, a
//! systemd credential, a file or a command. Exactly one source per secret
//! is validated with the configuration.
//!
//! Each secret is read at most once per process. Every value read is
//! remembered here so that [`crate::history::redact`] removes it from any
//! message, whatever its source.

use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use vaultline_core::error::{Category, ErrorKind, Result, VaultlineError};
use vaultline_core::model::Secret;

/// A credential command's time limit.
pub const COMMAND_TIMEOUT: Duration = Duration::from_secs(30);

static RESOLVED: Mutex<Vec<(Secret, String)>> = Mutex::new(Vec::new());

/// Every secret value this process has read.
pub fn resolved_values() -> Vec<String> {
    RESOLVED
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .iter()
        .map(|(_, value)| value.clone())
        .collect()
}

fn failure(message: String) -> VaultlineError {
    VaultlineError::categorized(ErrorKind::Config, Category::Credentials, message)
}

/// The secret's value. `what` names the setting in errors
/// (`application.storage.password`); errors name the source, never the
/// value.
pub fn resolve(secret: &Secret, what: &str) -> Result<String> {
    let cached = RESOLVED
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .iter()
        .find(|(s, _)| s == secret)
        .map(|(_, value)| value.clone());
    if let Some(value) = cached {
        return Ok(value);
    }
    let source = secret.describe();
    let value = match secret {
        Secret::Env(name) => std::env::var(name).map_err(|_| {
            failure(format!(
                "environment variable {name} ({what}) is not set — export it before running vaultline"
            ))
        })?,
        Secret::Credential(name) => {
            let dir = std::env::var_os("CREDENTIALS_DIRECTORY").ok_or_else(|| {
                failure(format!(
                    "systemd credential {name} ({what}): CREDENTIALS_DIRECTORY is not set — credentials exist only in a unit with LoadCredential={name}"
                ))
            })?;
            read_value(&Path::new(&dir).join(name), &source, what)?
        }
        Secret::File(path) => {
            check_owner_only(Path::new(path), what)?;
            read_value(Path::new(path), &source, what)?
        }
        Secret::Command(argv) => run_command(argv, &source, what)?,
    };
    if value.is_empty() {
        return Err(failure(format!("the {source} ({what}) is empty")));
    }
    RESOLVED
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .push((secret.clone(), value.clone()));
    Ok(value)
}

/// A file's content without its final line break (`echo` adds one).
fn read_value(path: &Path, source: &str, what: &str) -> Result<String> {
    let bytes = std::fs::read(path).map_err(|e| {
        failure(format!(
            "cannot read the {source} ({what}) at {}: {}",
            path.display(),
            e.kind()
        ))
    })?;
    let text = String::from_utf8(bytes)
        .map_err(|_| failure(format!("the {source} ({what}) is not UTF-8")))?;
    Ok(strip_newline(text))
}

fn strip_newline(mut text: String) -> String {
    if text.ends_with('\n') {
        text.pop();
        if text.ends_with('\r') {
            text.pop();
        }
    }
    text
}

/// On unix a secret file must belong to the running user and be closed to
/// group and others (DECISIONS §6.8).
#[cfg(unix)]
fn check_owner_only(path: &Path, what: &str) -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::metadata(path).map_err(|e| {
        failure(format!(
            "cannot read the file {} ({what}): {}",
            path.display(),
            e.kind()
        ))
    })?;
    // SAFETY: geteuid has no preconditions and cannot fail.
    let me = unsafe { libc::geteuid() };
    if meta.uid() != me {
        return Err(failure(format!(
            "refusing the secret file {} ({what}): it is owned by uid {}, not by the user running vaultline (uid {me})",
            path.display(),
            meta.uid()
        )));
    }
    if meta.mode() & 0o077 != 0 {
        return Err(failure(format!(
            "refusing the secret file {} ({what}): its mode {:o} lets group or others in; run `chmod 600` on it",
            path.display(),
            meta.mode() & 0o777
        )));
    }
    Ok(())
}

/// shortcut: Windows ACLs are not inspected; the file is trusted as the
/// operating system protects it. Upgrade when Windows hosts need it.
#[cfg(not(unix))]
fn check_owner_only(_path: &Path, _what: &str) -> Result<()> {
    Ok(())
}

/// Run a credential command: its standard output (without the final line
/// break) is the secret. Its standard error is shown only with every
/// secret, including this output, removed.
fn run_command(argv: &[String], source: &str, what: &str) -> Result<String> {
    let output = crate::process::Cmd::new(&argv[0])
        .args(&argv[1..])
        .timeout(Some(COMMAND_TIMEOUT))
        .output_or(|e| failure(format!("cannot start the {source} ({what}): {}", e.kind())))?;
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    if !output.status.success() {
        let mut secrets = resolved_values();
        secrets.push(stdout.trim().to_string());
        let stderr = String::from_utf8_lossy(&output.stderr);
        let tail: Vec<&str> = stderr.lines().rev().take(3).collect();
        let tail = crate::history::redact_values(&tail.join(" | "), &secrets);
        return Err(failure(format!(
            "the {source} ({what}) failed with {}: {tail}",
            output.status
        )));
    }
    String::from_utf8(output.stdout)
        .map(strip_newline)
        .map_err(|_| {
            failure(format!(
                "the {source} ({what}) printed something that is not UTF-8"
            ))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unique(name: &str) -> String {
        format!("VAULTLINE_TEST_SECRET_{name}_{}", std::process::id())
    }

    #[test]
    fn an_environment_secret_is_read_and_remembered() {
        let name = unique("ENV");
        // SAFETY: a test-only variable no other test reads.
        unsafe { std::env::set_var(&name, "s3cr3t-env") };
        let value = resolve(&Secret::Env(name.clone()), "test").unwrap();
        assert_eq!(value, "s3cr3t-env");
        assert!(resolved_values().contains(&value));
        // SAFETY: as above.
        unsafe { std::env::remove_var(&name) };
        // Read once per process: the cached value stays.
        assert_eq!(resolve(&Secret::Env(name), "test").unwrap(), "s3cr3t-env");
    }

    #[test]
    fn a_missing_source_names_the_source_never_a_value() {
        let err = resolve(
            &Secret::Env(unique("UNSET")),
            "application.storage.password",
        )
        .unwrap_err();
        assert_eq!(err.category(), Category::Credentials);
        assert!(
            err.to_string().contains("application.storage.password"),
            "{err}"
        );
        let err = resolve(&Secret::File("/nonexistent/vaultline/secret".into()), "t").unwrap_err();
        assert!(
            err.to_string().contains("/nonexistent/vaultline/secret"),
            "{err}"
        );
    }

    #[test]
    fn a_file_secret_loses_its_final_line_break_only() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pw");
        std::fs::write(&path, "two words \r\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        let secret = Secret::File(path.display().to_string());
        assert_eq!(resolve(&secret, "t").unwrap(), "two words ");
        let empty = dir.path().join("empty");
        std::fs::write(&empty, "\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&empty, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        let err = resolve(&Secret::File(empty.display().to_string()), "t").unwrap_err();
        assert!(err.to_string().contains("is empty"), "{err}");
    }

    #[cfg(unix)]
    #[test]
    fn a_secret_file_open_to_others_is_refused() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pw");
        std::fs::write(&path, "hunter2").unwrap();
        for mode in [0o644, 0o640, 0o604, 0o660] {
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
            let err = resolve(&Secret::File(path.display().to_string()), "t").unwrap_err();
            assert!(err.to_string().contains("chmod 600"), "{mode:o}: {err}");
            assert!(!err.to_string().contains("hunter2"));
        }
    }

    #[test]
    fn a_credential_needs_the_systemd_directory() {
        // The test process never runs under LoadCredential=.
        if std::env::var_os("CREDENTIALS_DIRECTORY").is_some() {
            return;
        }
        let err = resolve(&Secret::Credential("restic-pw".into()), "t").unwrap_err();
        assert!(
            err.to_string().contains("LoadCredential=restic-pw"),
            "{err}"
        );
    }
}
