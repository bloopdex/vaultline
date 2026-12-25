//! Recording operations into the history (DECISIONS §3), and the
//! `vaultline history` command that reads it.

use std::path::{Path, PathBuf};

use tracing::warn;
use vaultline_core::config;
use vaultline_core::error::{Category, ErrorKind, Result, VaultlineError};
use vaultline_core::history::{self, Finish, HistoryWriter, OpRecord};
use vaultline_core::model::Application;
use vaultline_core::state::{State, StateLock};

/// Run `f` as one recorded operation of `kind`: a `started` line before,
/// a `finished` line after, with `f`'s exit code and redacted message.
/// `f` fills in what it learns (snapshot ids, the level reached).
///
/// The history never stops the operation. When it cannot be written, a
/// successful operation exits 3 (`history-io`), and a failed one keeps
/// its own error (DECISIONS §3.6).
pub fn recorded(
    lock: &StateLock,
    state_dir: &Path,
    app: &Application,
    kind: &str,
    policy: Option<&str>,
    f: impl FnOnce(&mut Finish) -> Result<()>,
) -> Result<()> {
    recorded_attempt(lock, state_dir, app, kind, policy, 1, |finish, _| f(finish))
}

/// [`recorded`] for one attempt of a retried operation. `f` also gets
/// the operation id (absent when the history cannot be written).
#[allow(clippy::too_many_arguments)]
pub fn recorded_attempt(
    lock: &StateLock,
    state_dir: &Path,
    app: &Application,
    kind: &str,
    policy: Option<&str>,
    attempt: u32,
    f: impl FnOnce(&mut Finish, Option<&str>) -> Result<()>,
) -> Result<()> {
    let mut problem = None;
    let mut writer = open(lock, state_dir, &app.name)
        .map_err(|e| problem = Some(e.to_string()))
        .ok();
    let op = writer.as_mut().and_then(|w| {
        w.start_attempt(kind, policy, None, attempt)
            .map_err(|e| problem = Some(e.to_string()))
            .ok()
    });

    let mut finish = Finish::default();
    let result = f(&mut finish, op.as_ref().map(|op| op.id.as_str()));
    if let Err(e) = &result {
        finish.exit_code = e.exit_code();
        finish.category = Some(e.category().as_str().to_string());
        finish.message = Some(redact(app, &e.to_string()));
    }
    finish.reasons = finish.reasons.iter().map(|r| redact(app, r)).collect();
    if let (Some(writer), Some(op)) = (writer.as_mut(), op.as_ref())
        && let Err(e) = writer.finish(op, finish)
    {
        problem = Some(e.to_string());
    }

    match (result, problem) {
        (Ok(()), Some(problem)) => Err(VaultlineError::categorized(
            ErrorKind::Io,
            Category::HistoryIo,
            format!("the {kind} completed, but its history could not be written: {problem}"),
        )),
        (Err(e), Some(problem)) => {
            warn!(error = %problem, "the operation's history could not be written");
            Err(e)
        }
        (result, None) => result,
    }
}

/// The writer, after seeding a 2.x state's records once.
fn open<'l>(lock: &'l StateLock, state_dir: &Path, app: &str) -> Result<HistoryWriter<'l>> {
    // An unreadable state is the command's error to report, not ours.
    if let Ok(state) = State::load(&state_dir.join("state.json")) {
        history::seed_from_v1(lock, state_dir, &state)?;
    }
    HistoryWriter::open(lock, state_dir, app)
}

/// Remove every credential this application's configuration names from
/// `text`: URL userinfo, and the value of each secret environment
/// variable in its raw, JSON-escaped and percent-encoded forms.
pub fn redact(app: &Application, text: &str) -> String {
    // Environment values even when not read yet (a message may quote the
    // environment), and every value this process read from any source.
    let mut secrets: Vec<String> = crate::timer::secret_env_names(app)
        .iter()
        .filter_map(|name| std::env::var(name).ok())
        .collect();
    secrets.extend(crate::secret::resolved_values());
    redact_values(text, &secrets)
}

pub(crate) fn redact_values(text: &str, secrets: &[String]) -> String {
    let mut out = crate::backup::redact_url_credentials(text);
    for value in secrets.iter().filter(|v| !v.is_empty()) {
        let quoted = serde_json::to_string(value).expect("a string serializes");
        let escaped = &quoted[1..quoted.len() - 1];
        // The longer forms first: the raw value can be part of them.
        for form in [
            percent_encode(value, false),
            percent_encode(value, true),
            escaped.to_string(),
            value.clone(),
        ] {
            out = out.replace(&form, "[redacted]");
        }
    }
    out
}

/// RFC 3986 percent-encoding: every byte but the unreserved characters,
/// with upper- or lowercase hex digits.
fn percent_encode(value: &str, lower: bool) -> String {
    value
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                (b as char).to_string()
            }
            _ if lower => format!("%{b:02x}"),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

#[derive(clap::Args)]
pub struct HistoryArgs {
    #[arg(long, default_value = "vaultline.yml")]
    pub config: PathBuf,
    /// Only operations of this kind (backup, verify, prune, prune-preview,
    /// restore, unlock, rebuild).
    #[arg(long)]
    pub kind: Option<String>,
    /// The newest operations to show.
    #[arg(long, default_value_t = 20)]
    pub limit: usize,
    /// Machine-readable output on stdout.
    #[arg(long)]
    pub json: bool,
}

/// What an operation's record says, as readers show it (DECISIONS §1).
fn status_of(record: &OpRecord, running_op: Option<&str>) -> String {
    match record.outcome() {
        Some(outcome) => outcome.as_str().to_string(),
        None if running_op == Some(record.op.as_str()) => "running".to_string(),
        None => "interrupted (unclosed)".to_string(),
    }
}

/// The op the live holder of the state lock is recording, if any.
pub(crate) fn running_op(state_dir: &Path, app: &str) -> Option<String> {
    let holder = vaultline_core::state::lock_holder(state_dir)?;
    let alive = holder
        .pid
        .is_some_and(|pid| crate::backup::holder_is_alive(pid, holder.started.as_deref()));
    (alive && holder.app.as_deref() == Some(app))
        .then_some(holder.op)
        .flatten()
}

pub fn run_history(args: HistoryArgs) -> Result<()> {
    let app = config::load(&args.config)?;
    let state_dir = crate::backup::state_dir()?;
    let found = history::read(&state_dir, &app.name);
    let running = running_op(&state_dir, &app.name);

    let mut problems = Vec::new();
    if let Some(unreadable) = &found.unreadable {
        problems.push(unreadable.clone());
    }
    if found.malformed > 0 {
        problems.push(format!(
            "{} history line(s) are not valid records and were skipped",
            found.malformed
        ));
    }
    if found.torn_tail {
        problems.push(
            "the last history line is incomplete (an interrupted write); the next operation repairs it"
                .to_string(),
        );
    }
    if found.newer_schema > 0 {
        problems.push(format!(
            "{} history line(s) were written by a newer Vaultline and were skipped",
            found.newer_schema
        ));
    }
    for problem in &problems {
        eprintln!("warning: {problem}");
    }

    let mut records = history::operations(&found.events);
    if let Some(kind) = &args.kind {
        records.retain(|r| &r.kind == kind);
    }
    records.reverse();
    records.truncate(args.limit);

    let rows: Vec<serde_json::Value> = records
        .iter()
        .map(|r| {
            let end = r.end.as_ref();
            serde_json::json!({
                "op": r.op,
                "kind": r.kind,
                "policy": r.policy(),
                "status": status_of(r, running.as_deref()),
                "started_at": r.started.as_ref().map(|e| e.at),
                "ended_at": end.map(|e| e.at),
                "imported": r.started.is_none(),
                "attempt": r.started.as_ref().and_then(|e| e.attempt),
                "exit_code": end.and_then(|e| e.exit_code),
                "category": end.and_then(|e| e.category.clone()),
                "message": end.and_then(|e| e.message.clone()),
                "duration_ms": end.and_then(|e| e.duration_ms),
                "level_reached": end.and_then(|e| e.level_reached),
                "snapshot_ids": end.and_then(|e| e.snapshot_ids.clone()).unwrap_or_default(),
                "reasons": end.and_then(|e| e.reasons.clone()).unwrap_or_default(),
            })
        })
        .collect();

    if args.json {
        crate::output::json(serde_json::json!({
            "application": app.name,
            "exists": found.exists,
            "operations": rows,
            "problems": problems,
            "skipped": {
                "malformed": found.malformed,
                "torn_tail": found.torn_tail,
                "newer_schema": found.newer_schema,
            },
        }));
        return Ok(());
    }
    if !found.exists {
        println!("no history recorded yet for {}", app.name);
        return Ok(());
    }
    if records.is_empty() {
        println!("no matching operations for {}", app.name);
    }
    for (record, row) in records.iter().zip(&rows) {
        let when = record
            .at()
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        let policy = record
            .policy()
            .filter(|p| *p != vaultline_core::model::DEFAULT_POLICY)
            .map(|p| format!(" [{p}]"))
            .unwrap_or_default();
        let imported = if record.started.is_none() {
            " (imported from 2.x state)"
        } else {
            ""
        };
        let mut line = format!(
            "{when}  {}{policy}  {}{imported}",
            record.kind,
            row["status"].as_str().unwrap_or("?")
        );
        if let Some(message) = row["message"].as_str() {
            line.push_str(&format!(": {message}"));
        }
        println!("{line}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_encoding_matches_rfc_3986() {
        assert_eq!(
            percent_encode("a b@c%d:e\"f\\g~", false),
            "a%20b%40c%25d%3Ae%22f%5Cg~"
        );
        assert_eq!(percent_encode(":", true), "%3a");
    }

    /// DECISIONS §12.12: a hostile secret, in every form it can take in
    /// a message, never survives redaction.
    #[test]
    fn hostile_secrets_are_redacted_in_every_form() {
        let secret = "p\"a\\ss@w%rd: x".to_string();
        let quoted = serde_json::to_string(&secret).expect("json");
        let forms = [
            secret.clone(),
            quoted[1..quoted.len() - 1].to_string(),
            percent_encode(&secret, false),
            percent_encode(&secret, true),
        ];
        for form in &forms {
            let message =
                format!("restic failed: password {form} rejected at sftp://user:{form}@host/repo");
            let out = redact_values(&message, std::slice::from_ref(&secret));
            for leaked in &forms {
                assert!(!out.contains(leaked.as_str()), "{leaked} survived in {out}");
            }
            assert!(out.contains("[redacted]"), "{out}");
        }
    }

    #[test]
    fn status_distinguishes_running_from_unclosed() {
        let started: vaultline_core::history::Event = serde_json::from_str(
            r#"{"schema":"vaultline.history/1","seq":1,"event":"started","op":"o1","kind":"backup","app":"a","at":"2026-12-24T10:00:00.000Z"}"#,
        )
        .expect("event");
        let record = OpRecord {
            op: "o1".into(),
            kind: "backup".into(),
            started: Some(started),
            end: None,
        };
        assert_eq!(status_of(&record, Some("o1")), "running");
        assert_eq!(status_of(&record, Some("o2")), "interrupted (unclosed)");
        assert_eq!(status_of(&record, None), "interrupted (unclosed)");
    }
}
