//! `vaultline schedule run` — the due-ness executor. For hosts without
//! systemd (or for testing the same logic the generated timers express):
//! computes what is due from the definition's crons and the state
//! bookkeeping, runs the due jobs, and explains what ran and why.
//!
//! Bookkeeping rules (ADR-V0-5):
//! - a backup is due when `application.schedule` has an occurrence
//!   strictly after the last recorded backup (the newest snapshot
//!   timestamp) that has already arrived;
//! - a verification run is due when `verification.schedule` has an
//!   occurrence strictly after the last recorded verification run that
//!   has already arrived — and a snapshot exists to verify;
//! - the verification attempt time is recorded BEFORE the run: a failing
//!   verification must not hot-loop on every invocation until the next
//!   scheduled occurrence (the failure itself is the signal).
//!
//! Manual `backup run` / `backup verify` do not touch the bookkeeping —
//! they run on demand, not on schedule.

use std::path::PathBuf;

use chrono::{DateTime, Utc};

use vaultline_core::config;
use vaultline_core::error::{ErrorKind, Result, VaultlineError};
use vaultline_core::state::State;

use crate::backup::state_dir;
use crate::metrics;

#[derive(clap::Args)]
pub struct ScheduleArgs {
    #[command(subcommand)]
    pub command: ScheduleCommand,
}

#[derive(clap::Subcommand)]
pub enum ScheduleCommand {
    /// Compute what the schedules make due, run it, and explain what ran
    /// and why.
    Run(ScheduleRunArgs),
}

#[derive(clap::Args)]
pub struct ScheduleRunArgs {
    #[arg(long, default_value = "vaultline.yml")]
    pub config: PathBuf,

    /// Machine-readable result on stdout (exit code unchanged).
    #[arg(long)]
    pub json: bool,
}

/// Is the job due? `last_ran` is the job's bookkeeping anchor.
fn due_for(
    schedule: Option<&str>,
    last_ran: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> Result<bool> {
    let Some(schedule) = schedule else {
        return Ok(false);
    };
    let schedule = vaultline_core::cron::parse_schedule(schedule).map_err(|e| {
        VaultlineError::new(
            ErrorKind::Config,
            format!("the schedule in the configuration is invalid: {e}"),
        )
    })?;
    match last_ran {
        None => Ok(true), // never ran — due immediately
        Some(last) => {
            Ok(vaultline_core::cron::next_after(&schedule, last).is_some_and(|next| next <= now))
        }
    }
}

/// The next occurrence after the anchor, for explanations.
fn next_at(schedule: Option<&str>, anchor: Option<DateTime<Utc>>) -> String {
    match (schedule, anchor) {
        (None, _) => "no schedule declared".to_string(),
        (Some(_), None) => "due immediately (never ran)".to_string(),
        (Some(expr), Some(anchor)) => match vaultline_core::cron::parse_schedule(expr) {
            Ok(schedule) => match vaultline_core::cron::next_after(&schedule, anchor) {
                Some(next) => format!("{} (next occurrence)", next.to_rfc3339()),
                None => "no future occurrence".to_string(),
            },
            Err(_) => "unparsable".to_string(),
        },
    }
}

/// The most recent backup time of one policy: its newest recorded
/// snapshot timestamp.
fn last_backup_at(state: &State, app_name: &str, policy: &str) -> Option<DateTime<Utc>> {
    state.applications.get(app_name).and_then(|app_state| {
        app_state
            .snapshots
            .iter()
            .filter(|s| s.policy == policy)
            .map(|s| s.timestamp)
            .max()
    })
}

pub fn run_schedule(args: ScheduleRunArgs) -> Result<()> {
    let app = config::load(&args.config)?;
    let views = crate::backup::policy_views(&app, None)?;
    let state_dir = state_dir()?;
    let now = Utc::now();
    if let [view] = views.as_slice() {
        let mut doc = serde_json::Map::new();
        let result = run_policy(&args, view, None, &state_dir, now, &mut doc);
        if args.json {
            crate::output::json(serde_json::Value::Object(doc));
        }
        result?;
        metrics::emit_u64("schedule_runs", 1);
        return Ok(());
    }

    // Several policies (D-4): each is due on its own schedule. They run
    // sequentially in policy order; one failing does not stop the others.
    let mut docs = Vec::new();
    let mut failed = Vec::new();
    let mut first_error = None;
    for view in &views {
        let mut doc = serde_json::Map::new();
        doc.insert("policy".into(), view.policy.clone().into());
        let result = run_policy(&args, view, Some(&view.policy), &state_dir, now, &mut doc);
        docs.push(serde_json::Value::Object(doc));
        if let Err(e) = result {
            failed.push(format!("{} ({e})", view.policy));
            first_error.get_or_insert(e);
        }
    }
    if args.json {
        crate::output::json(serde_json::json!({ "policies": docs }));
    }
    metrics::emit_u64("schedule_runs", 1);
    match first_error {
        None => Ok(()),
        Some(e) if failed.len() == views.len() => Err(e),
        Some(_) => Err(VaultlineError::categorized(
            ErrorKind::Operational,
            vaultline_core::error::Category::Partial,
            format!(
                "{} of {} policies failed: {}",
                failed.len(),
                views.len(),
                failed.join("; ")
            ),
        )),
    }
}

/// Run what one policy's schedules make due. `policy` is passed to the
/// jobs when the configuration has several policies. `doc` receives
/// `ran`, `explanation` and `jobs`.
fn run_policy(
    args: &ScheduleRunArgs,
    app: &vaultline_core::model::Application,
    policy: Option<&String>,
    state_dir: &std::path::Path,
    now: DateTime<Utc>,
    doc: &mut serde_json::Map<String, serde_json::Value>,
) -> Result<()> {
    let state_path = state_dir.join("state.json");

    // The due computation is read-only (no lock); the jobs it launches
    // acquire the state lock themselves.
    let state = State::load(&state_path)?;
    let last_backup = last_backup_at(&state, &app.name, &app.policy);
    let has_snapshots = last_backup.is_some();
    let last_verify = state
        .applications
        .get(&app.name)
        .and_then(|app_state| app_state.operations.last_verify(&app.policy));

    let backup_due = due_for(app.schedule.as_deref(), last_backup, now)?;
    let verify_due =
        has_snapshots && due_for(app.verification.schedule.as_deref(), last_verify, now)?;

    let explanation = serde_json::json!({
        "backup": {
            "schedule": app.schedule,
            "last_run": last_backup,
            "next": next_at(app.schedule.as_deref(), last_backup),
            "due": backup_due,
        },
        "verification": {
            "schedule": app.verification.schedule,
            "last_run": last_verify,
            "next": next_at(app.verification.schedule.as_deref(), last_verify),
            "due": verify_due,
            "has_snapshots": has_snapshots,
        },
    });
    // Progress lines go to stderr in --json mode: stdout is one document.
    let say = |line: String| {
        if args.json {
            eprintln!("{line}")
        } else {
            println!("{line}")
        }
    };
    let label = policy.map(|p| format!("policy {p}: ")).unwrap_or_default();
    let mut ran: Vec<&str> = Vec::new();
    let mut nested = serde_json::Map::new();
    let mut record = |ran: &[&str], nested: &serde_json::Map<String, serde_json::Value>| {
        doc.insert("ran".into(), serde_json::json!(ran));
        doc.insert("explanation".into(), explanation.clone());
        if !ran.is_empty() {
            doc.insert("jobs".into(), serde_json::Value::Object(nested.clone()));
        }
    };

    if !backup_due && !verify_due {
        record(&ran, &nested);
        if !args.json {
            println!("{label}nothing due — no jobs ran");
            println!(
                "{label}backup: {}",
                explanation["backup"]["next"].as_str().expect("string")
            );
            println!(
                "{label}verification: {}",
                explanation["verification"]["next"]
                    .as_str()
                    .expect("string")
            );
        }
        return Ok(());
    }

    let backup_ran = backup_due;
    if backup_due {
        say(format!(
            "{label}backup due (schedule \"{}\", last ran {}) — running",
            app.schedule.as_deref().unwrap_or("?"),
            last_backup
                .map(|t| t.to_rfc3339())
                .unwrap_or_else(|| "never".to_string())
        ));
        ran.push("backup");
        let result = crate::backup::run_backup(crate::backup::BackupRunArgs {
            config: args.config.clone(),
            json: args.json,
            policy: policy.cloned(),
        });
        if let Some(job) = crate::output::take() {
            nested.insert("backup".into(), job);
        }
        record(&ran, &nested);
        result?;
        metrics::emit_u64("schedule_backups_due_run", 1);
    }

    let verify_due = verify_due
        || (backup_ran && due_for(app.verification.schedule.as_deref(), last_verify, now)?);
    if verify_due {
        // Record the attempt first — a failing verification must not
        // hot-loop on every invocation until the next occurrence.
        {
            let lock = crate::backup::state_lock(state_dir)?;
            let mut state = State::load(&state_path)?;
            // This save makes a 2.x state version 2: seed its records first.
            if let Err(e) = vaultline_core::history::seed_from_v1(&lock, state_dir, &state) {
                tracing::warn!(error = %e, "cannot seed the history from the 2.x state");
            }
            state
                .applications
                .entry(app.name.clone())
                .or_default()
                .operations
                .set_last_verify(&app.policy, now);
            state.save(&state_path)?;
        }
        say(format!(
            "{label}verification due (schedule \"{}\", last ran {}) — verifying latest",
            app.verification.schedule.as_deref().unwrap_or("?"),
            last_verify
                .map(|t| t.to_rfc3339())
                .unwrap_or_else(|| "never".to_string())
        ));
        ran.push("verification");
        let result = crate::restore::run_verify(crate::restore::BackupVerifyArgs {
            config: args.config.clone(),
            snapshot: "latest".to_string(),
            json: args.json,
            policy: policy.cloned(),
        });
        if let Some(job) = crate::output::take() {
            nested.insert("verification".into(), job);
        }
        record(&ran, &nested);
        result?;
        metrics::emit_u64("schedule_verifications_due_run", 1);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(s: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(s).expect("rfc3339").to_utc()
    }

    #[test]
    fn no_schedule_is_never_due() {
        assert!(!due_for(None, None, at("2026-09-07T10:00:00Z")).expect("ok"));
        assert!(
            !due_for(
                None,
                Some(at("2026-09-01T10:00:00Z")),
                at("2026-09-07T10:00:00Z")
            )
            .expect("ok")
        );
    }

    #[test]
    fn never_ran_is_due_immediately() {
        assert!(due_for(Some("0 3 * * *"), None, at("2026-09-07T10:00:00Z")).expect("ok"));
    }

    #[test]
    fn due_once_the_next_occurrence_arrives() {
        let now = at("2026-09-08T03:00:00Z");
        // Last ran exactly at the previous occurrence: not due at 02:59:59,
        // due at 03:00:00 (the next occurrence).
        assert!(
            !due_for(
                Some("0 3 * * *"),
                Some(at("2026-09-07T03:00:00Z")),
                at("2026-09-08T02:59:59Z")
            )
            .expect("ok")
        );
        assert!(due_for(Some("0 3 * * *"), Some(at("2026-09-07T03:00:00Z")), now).expect("ok"));
    }

    #[test]
    fn an_invalid_schedule_is_a_config_error() {
        let err = due_for(Some("not cron"), None, at("2026-09-07T10:00:00Z")).expect_err("invalid");
        assert_eq!(err.exit_code(), 2);
    }
}
