//! `vaultline backup unlock` — recover from an interrupted run (ADR-012).
//! A killed backup, prune or verification leaves restic's repository lock
//! behind, and later exclusive operations (prune, check) refuse. This
//! command runs restic's own `unlock`, which removes only the locks restic
//! itself judges stale: older than 30 minutes without a refresh, or made on
//! this host by a process that no longer exists. Never `--remove-all`, and
//! never a file deletion of our own: a live lock is never removed. Locks
//! that remain are reported with their holder, and the command fails, so
//! `vaultline backup unlock && vaultline backup prune --apply` is safe.

use std::path::PathBuf;

use serde_json::Value;

use vaultline_core::config;
use vaultline_core::error::{ErrorKind, Result, VaultlineError};

use crate::backup::{
    repo_url, resolve_password, restic_storage_opts, state_dir, state_lock, storage_envs,
};
use crate::engine::Restic;

#[derive(clap::Args)]
pub struct BackupUnlockArgs {
    #[arg(long, default_value = "vaultline.yml")]
    pub config: PathBuf,
}

pub fn run_unlock(args: BackupUnlockArgs) -> Result<()> {
    let app = config::load(&args.config)?;
    // Refuses while another vaultline operation on this host is alive; a
    // crashed one's state lock is reclaimed here as everywhere else.
    let state_dir = state_dir()?;
    let lock = state_lock(&state_dir)?;
    crate::history::recorded(&lock, &state_dir, &app, "unlock", None, |_| unlock(&app))
}

/// The unlock proper, under the state lock.
fn unlock(app: &vaultline_core::model::Application) -> Result<()> {
    let restic = Restic::locate()?;
    let password = resolve_password(app)?;
    let repo = repo_url(app)?;
    let extra_envs = storage_envs(app)?;
    let storage_opts = restic_storage_opts(app)?;

    let removed = restic.unlock(&repo, &password, &extra_envs, &storage_opts)?;
    println!("removed {removed} stale lock(s)");

    let remaining = restic.locks(&repo, &password, &extra_envs, &storage_opts)?;
    if remaining.is_empty() {
        println!("the repository is not locked");
        return Ok(());
    }
    let holders: Vec<String> = remaining.iter().map(describe_lock).collect();
    Err(VaultlineError::new(
        ErrorKind::Operational,
        format!(
            "the repository is still locked by {} lock(s) restic considers live, and they were left in place: {}. \
             Their process is still running on this host, or they were made or refreshed on another host within the last 30 minutes. \
             Wait for that operation to finish. If you are certain nothing uses the repository from any machine, \
             re-run this command once the lock is more than 30 minutes old",
            remaining.len(),
            holders.join("; ")
        ),
    ))
}

/// One line per lock, from restic's own lock record.
fn describe_lock(lock: &Value) -> String {
    if lock.get("unreadable").and_then(Value::as_bool) == Some(true) {
        let id = lock.get("id").and_then(Value::as_str).unwrap_or("?");
        return format!(
            "lock {} (still listed, but its record could not be read)",
            &id[..id.len().min(8)]
        );
    }
    let field = |key: &str| {
        lock.get(key)
            .map(|v| {
                v.as_str()
                    .map(str::to_string)
                    .unwrap_or_else(|| v.to_string())
            })
            .unwrap_or_else(|| "?".to_string())
    };
    let kind = if lock.get("exclusive").and_then(Value::as_bool) == Some(true) {
        "exclusive"
    } else {
        "shared"
    };
    format!(
        "{kind} lock by PID {} on {} since {}",
        field("pid"),
        field("hostname"),
        field("time")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lock_record_is_described_with_its_holder() {
        // restic 0.20's `cat lock` record (probed 2026-12-17).
        let lock: Value = serde_json::from_str(
            r#"{"time":"2026-12-17T13:46:43.1+01:00","exclusive":false,"hostname":"web-1","username":"u","pid":1888}"#,
        )
        .unwrap();
        assert_eq!(
            describe_lock(&lock),
            "shared lock by PID 1888 on web-1 since 2026-12-17T13:46:43.1+01:00"
        );
        let unreadable = serde_json::json!({"id": "0123456789abcdef", "unreadable": true});
        assert_eq!(
            describe_lock(&unreadable),
            "lock 01234567 (still listed, but its record could not be read)"
        );
        let exclusive: Value = serde_json::from_str(r#"{"exclusive":true}"#).unwrap();
        assert_eq!(
            describe_lock(&exclusive),
            "exclusive lock by PID ? on ? since ?"
        );
    }
}
