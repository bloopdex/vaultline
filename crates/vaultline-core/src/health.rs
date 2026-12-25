//! Health (DESIGN D-7, DECISIONS §1 and §12.4): from history, policy,
//! state and the time, a state with its reasons, and whether recovery is
//! possible. Pure: the caller reads the files and lists the repository.

use chrono::{DateTime, Duration, Utc};
use serde::Serialize;

use crate::history::{OpRecord, Outcome};
use crate::model::BackupSnapshot;

/// A scheduled run is missed once it is this late (D-7).
pub const GRACE_MINUTES: i64 = 15;

/// Fires counted at most: enough to tell one from two from "many".
const MAX_COUNTED_FIRES: usize = 100;

/// The health of a policy or an application.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Ok,
    Warn,
    Fail,
    Unknown,
}

impl State {
    /// `status`'s exit code (DECISIONS §4).
    pub fn exit_code(self) -> i32 {
        match self {
            State::Ok => 0,
            State::Warn => 10,
            State::Fail => 11,
            State::Unknown => 12,
        }
    }

    /// FAIL > UNKNOWN > WARN > OK (§12.9).
    fn rank(self) -> u8 {
        match self {
            State::Ok => 0,
            State::Warn => 1,
            State::Unknown => 2,
            State::Fail => 3,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            State::Ok => "OK",
            State::Warn => "WARN",
            State::Fail => "FAIL",
            State::Unknown => "UNKNOWN",
        }
    }
}

/// The worst of several states.
pub fn worst(states: impl IntoIterator<Item = State>) -> State {
    states
        .into_iter()
        .max_by_key(|s| s.rank())
        .unwrap_or(State::Ok)
}

/// One reason, with a stable `code` scripts can match.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Reason {
    pub state: State,
    pub code: &'static str,
    pub message: String,
}

impl Reason {
    pub fn new(state: State, code: &'static str, message: impl Into<String>) -> Self {
        Reason {
            state,
            code,
            message: message.into(),
        }
    }
}

/// What the repository listing said, for `recoverable`.
#[derive(Debug, Clone)]
pub enum Reconciliation {
    /// `--offline`: the repository was not consulted.
    Offline,
    /// The listing failed (redacted message).
    Failed(String),
    /// The engine snapshots: (id, carries the `vaultline` tag).
    Listed(Vec<(String, bool)>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Recoverable {
    Yes,
    No,
    Unknown,
}

/// One operation, as status shows it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct OpSummary {
    pub op: String,
    pub at: DateTime<Utc>,
    pub outcome: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub level: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub level_meaning: Option<&'static str>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub snapshot_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PolicyHealth {
    pub policy: String,
    pub state: State,
    pub reasons: Vec<Reason>,
    /// The latest backup attempt that ended.
    pub last_backup: Option<OpSummary>,
    pub last_successful_backup: Option<OpSummary>,
    /// The latest successful `verify`.
    pub last_verified: Option<OpSummary>,
    /// The latest success that proved L2 (`restic check`), backup or verify.
    pub last_check: Option<OpSummary>,
    /// Scheduled backups missed (capped at 100).
    pub missed_runs: usize,
    pub recoverable: Recoverable,
    pub recoverable_reason: String,
}

/// What each level proves (ADR-V0-3), in the words status uses.
pub fn level_meaning(level: u8) -> Option<&'static str> {
    Some(match level {
        1 => "the backup command succeeded",
        2 => "repository integrity verified (restic check)",
        3 => "snapshot metadata verified",
        4 => "selected files restored and compared",
        5 => "databases restored into a scratch instance and checked",
        6 => "a full recovery rehearsal passed",
        _ => return None,
    })
}

pub struct PolicyInput<'a> {
    pub policy: &'a str,
    /// The backup schedule (cron, UTC), if any.
    pub schedule: Option<&'a str>,
    /// The verification schedule (cron, UTC), if any.
    pub verify_schedule: Option<&'a str>,
    /// Every operation of the application, oldest first.
    pub ops: &'a [OpRecord],
    /// The application's recorded snapshots.
    pub snapshots: &'a [BackupSnapshot],
    /// The op id the live state-lock holder is recording.
    pub running_op: Option<&'a str>,
}

fn ended_at(r: &OpRecord) -> DateTime<Utc> {
    r.end.as_ref().map_or_else(|| r.at(), |e| e.at)
}

fn summary(r: &OpRecord) -> OpSummary {
    let end = r.end.as_ref();
    let level = end.and_then(|e| e.level_reached);
    OpSummary {
        op: r.op.clone(),
        at: ended_at(r),
        outcome: r
            .outcome()
            .map_or("interrupted (unclosed)", Outcome::as_str)
            .to_string(),
        level,
        level_meaning: level.and_then(level_meaning),
        snapshot_ids: end.and_then(|e| e.snapshot_ids.clone()).unwrap_or_default(),
    }
}

/// Scheduled fires in `(after, until]`, capped.
fn fires_between(expr: &str, after: DateTime<Utc>, until: DateTime<Utc>) -> Vec<DateTime<Utc>> {
    let Ok(schedule) = crate::cron::parse_schedule(expr) else {
        return Vec::new();
    };
    let mut fires = Vec::new();
    let mut at = after;
    while fires.len() < MAX_COUNTED_FIRES {
        match crate::cron::next_after(&schedule, at) {
            Some(next) if next <= until => {
                fires.push(next);
                at = next;
            }
            _ => break,
        }
    }
    fires
}

/// The newest operation that ended.
fn finished<'a>(rs: &[&'a OpRecord]) -> Option<&'a OpRecord> {
    rs.iter().rev().find(|r| r.end.is_some()).copied()
}

fn succeeded(r: &OpRecord) -> bool {
    r.outcome() == Some(Outcome::Success)
}

fn message_of(r: &OpRecord) -> String {
    let end = r.end.as_ref();
    match (
        end.and_then(|e| e.category.as_deref()),
        end.and_then(|e| e.message.as_deref()),
    ) {
        (Some(c), Some(m)) => format!(" ({c}: {m})"),
        (Some(c), None) => format!(" ({c})"),
        (None, Some(m)) => format!(" ({m})"),
        (None, None) => String::new(),
    }
}

pub fn policy_health(
    input: &PolicyInput,
    reconciliation: &Reconciliation,
    now: DateTime<Utc>,
) -> PolicyHealth {
    let mine = |kind: &str| -> Vec<&OpRecord> {
        input
            .ops
            .iter()
            .filter(|r| r.kind == kind && r.policy().unwrap_or("default") == input.policy)
            .collect()
    };
    let backups = mine("backup");
    let verifies = mine("verify");

    let last_backup = finished(&backups);
    let last_success = backups.iter().rev().find(|r| succeeded(r)).copied();
    // A partial backup still made a snapshot: it counts for the schedule.
    let last_made = backups
        .iter()
        .rev()
        .find(|r| matches!(r.outcome(), Some(Outcome::Success | Outcome::Partial)))
        .copied();
    let last_verify = finished(&verifies);
    let last_verified = verifies.iter().rev().find(|r| succeeded(r)).copied();
    let last_check = backups
        .iter()
        .chain(verifies.iter())
        .filter(|r| succeeded(r) && r.end.as_ref().and_then(|e| e.level_reached) >= Some(2))
        .max_by_key(|r| ended_at(r))
        .copied();

    let mut reasons = Vec::new();
    if backups.is_empty() {
        reasons.push(Reason::new(
            State::Unknown,
            "no-history",
            format!("no backup of policy {} is recorded", input.policy),
        ));
    }

    if let Some(r) = last_backup {
        match r.outcome() {
            Some(Outcome::Failed) => reasons.push(Reason::new(
                State::Fail,
                "backup-failed",
                format!(
                    "the latest backup failed at {}{}",
                    ended_at(r),
                    message_of(r)
                ),
            )),
            Some(Outcome::Partial) => reasons.push(Reason::new(
                State::Warn,
                "backup-incomplete",
                format!("the latest backup is incomplete{}", message_of(r)),
            )),
            Some(Outcome::Interrupted) => reasons.push(Reason::new(
                State::Warn,
                "backup-interrupted",
                format!("the latest backup was interrupted at {}", ended_at(r)),
            )),
            _ => {}
        }
    }
    if let Some(r) = last_verify.filter(|r| r.outcome() == Some(Outcome::Failed)) {
        reasons.push(Reason::new(
            State::Fail,
            "verification-failed",
            format!(
                "the latest verification failed at {}{}",
                ended_at(r),
                message_of(r)
            ),
        ));
    }

    // The newest snapshot of the policy: rebuilt records have unknown
    // completeness, which is never taken as complete (§12.3).
    if let Some(s) = input
        .snapshots
        .iter()
        .filter(|s| s.policy == input.policy)
        .max_by_key(|s| s.timestamp)
        .filter(|s| s.completeness_unknown)
    {
        reasons.push(Reason::new(
            State::Warn,
            "completeness-unknown",
            format!(
                "snapshot {} was rebuilt from the repository; whether it is complete is unknown",
                s.id
            ),
        ));
    }

    let until = now - Duration::minutes(GRACE_MINUTES);
    let mut missed_runs = 0;
    if let (Some(expr), Some(first)) = (input.schedule, backups.first()) {
        let anchor = last_made.map_or_else(|| first.at(), ended_at);
        let mut fires = fires_between(expr, anchor, until);
        // A backup running now serves the fire before it started.
        if let Some(running) = backups
            .iter()
            .find(|r| r.end.is_none() && input.running_op == Some(r.op.as_str()))
            && fires.last().is_some_and(|f| *f <= running.at())
        {
            fires.pop();
        }
        missed_runs = fires.len();
        if let Some(first_missed) = fires.first() {
            // "No successful backup since two expected fires" (D-7): a
            // fire whose run failed counts as missed too.
            let (state, what) = if fires.len() >= 2 {
                (State::Fail, format!("{} scheduled backups", fires.len()))
            } else {
                (State::Warn, "1 scheduled backup".to_string())
            };
            let since = last_made.map_or_else(
                || "no backup has succeeded yet".to_string(),
                |r| format!("the last backup ended at {}", ended_at(r)),
            );
            reasons.push(Reason::new(
                state,
                "missed-runs",
                format!("{what} produced no backup (first due {first_missed}); {since}"),
            ));
        }
    }

    if let (Some(expr), Some(first_made)) = (
        input.verify_schedule,
        backups
            .iter()
            .find(|r| matches!(r.outcome(), Some(Outcome::Success | Outcome::Partial))),
    ) {
        let anchor = last_verified.map_or_else(|| ended_at(first_made), ended_at);
        let fires = fires_between(expr, anchor, until);
        if let Some(due) = fires.first() {
            let since = last_verified.map_or_else(
                || "no verification has succeeded yet".to_string(),
                |r| format!("the last verification ended at {}", ended_at(r)),
            );
            reasons.push(Reason::new(
                State::Warn,
                "verification-overdue",
                format!("a scheduled verification is overdue (due {due}); {since}"),
            ));
        }
    }

    let (recoverable, recoverable_reason) =
        recoverable(last_success, &verifies, input, reconciliation);

    PolicyHealth {
        policy: input.policy.to_string(),
        state: worst(reasons.iter().map(|r| r.state)),
        reasons,
        last_backup: last_backup.map(summary),
        last_successful_backup: last_success.map(summary),
        last_verified: last_verified.map(summary),
        last_check: last_check.map(summary),
        missed_runs,
        recoverable,
        recoverable_reason,
    }
}

/// `recoverable` (DECISIONS §1, §12.4): yes only when the latest
/// successful backup has a self-describing snapshot that, or a later
/// one, is still in the repository, no verification of it failed since,
/// and the repository was listed in this run.
fn recoverable(
    last_success: Option<&OpRecord>,
    verifies: &[&OpRecord],
    input: &PolicyInput,
    reconciliation: &Reconciliation,
) -> (Recoverable, String) {
    let Some(success) = last_success else {
        return (Recoverable::No, "no successful backup is recorded".into());
    };
    let Some(id) = success
        .end
        .as_ref()
        .and_then(|e| e.snapshot_ids.as_ref())
        .and_then(|ids| ids.first())
    else {
        return (
            Recoverable::Unknown,
            "the latest successful backup names no snapshot".into(),
        );
    };
    let made = ended_at(success);
    if let Some(failed) = verifies.iter().find(|r| {
        r.outcome() == Some(Outcome::Failed)
            && ended_at(r) >= made
            && r.end
                .as_ref()
                .and_then(|e| e.snapshot_ids.as_ref())
                .is_some_and(|ids| ids.contains(id))
    }) {
        return (
            Recoverable::No,
            format!(
                "the verification of snapshot {id} failed at {}",
                ended_at(failed)
            ),
        );
    }
    let Some(recorded) = input.snapshots.iter().find(|s| &s.id == id) else {
        return (
            Recoverable::Unknown,
            format!("snapshot {id} is not in the state file (vaultline state rebuild recovers it)"),
        );
    };
    let listed = match reconciliation {
        Reconciliation::Offline => {
            return (
                Recoverable::Unknown,
                "--offline: the repository was not consulted".into(),
            );
        }
        Reconciliation::Failed(message) => {
            return (
                Recoverable::Unknown,
                format!("the repository could not be listed: {message}"),
            );
        }
        Reconciliation::Listed(listed) => listed,
    };
    // restic lists short ids; state records full ones.
    let present = |s: &BackupSnapshot| {
        listed.iter().find(|(engine, _)| {
            !engine.is_empty() && s.engine_snapshot.snapshot_id.starts_with(engine.as_str())
        })
    };
    let candidates = input
        .snapshots
        .iter()
        .filter(|s| s.policy == input.policy && s.timestamp >= recorded.timestamp);
    let mut legacy = None;
    for s in candidates {
        match present(s) {
            Some((_, true)) => {
                return (
                    Recoverable::Yes,
                    format!(
                        "snapshot {} is in the repository and describes itself",
                        s.id
                    ),
                );
            }
            Some((_, false)) => legacy = legacy.or(Some(s.id.clone())),
            None => {}
        }
    }
    match legacy {
        Some(id) => (
            Recoverable::Unknown,
            format!(
                "snapshot {id} is a 2.x snapshot without a manifest; the next backup makes the policy self-describing"
            ),
        ),
        None => (
            Recoverable::No,
            format!("snapshot {id} and every later one are no longer in the repository"),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::{Event, EventKind};

    fn t(s: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(s).expect("time").to_utc()
    }

    fn event(kind: EventKind, op: &str, op_kind: &str, at: &str) -> Event {
        Event {
            schema: crate::history::HISTORY_SCHEMA.to_string(),
            seq: 0,
            event: kind,
            op: op.into(),
            kind: op_kind.into(),
            app: "shop".into(),
            at: t(at),
            policy: Some("nightly".into()),
            vaultline_version: None,
            restic_version: None,
            attempt: None,
            repaired_bytes: None,
            outcome: None,
            exit_code: None,
            category: None,
            message: None,
            duration_ms: None,
            level_reached: None,
            snapshot_ids: None,
            counts: None,
            reasons: None,
            closed_by: None,
            source: None,
            truncated: None,
        }
    }

    /// One operation: `kind` at `start`, ended `outcome` a minute later.
    fn op(n: usize, kind: &str, start: &str, outcome: Option<Outcome>) -> OpRecord {
        let id = format!("op{n}");
        let started = event(EventKind::Started, &id, kind, start);
        let end = outcome.map(|o| {
            let mut e = event(EventKind::Finished, &id, kind, start);
            e.at = started.at + Duration::minutes(1);
            e.outcome = Some(o);
            e.level_reached = (o == Outcome::Success).then_some(2);
            e.snapshot_ids =
                (kind == "backup" && o == Outcome::Success).then(|| vec![format!("snap{n}")]);
            e
        });
        OpRecord {
            op: id,
            kind: kind.into(),
            started: Some(started),
            end,
        }
    }

    fn health(ops: &[OpRecord], now: &str, schedule: Option<&str>) -> PolicyHealth {
        let input = PolicyInput {
            policy: "nightly",
            schedule,
            verify_schedule: None,
            ops,
            snapshots: &[],
            running_op: None,
        };
        policy_health(&input, &Reconciliation::Offline, t(now))
    }

    fn codes(h: &PolicyHealth) -> Vec<&'static str> {
        h.reasons.iter().map(|r| r.code).collect()
    }

    const DAILY: &str = "0 3 * * *";

    /// The D-7 rules, one row each: history → state and reason codes.
    #[test]
    fn health_rules_table() {
        use Outcome::*;
        let ok = || op(1, "backup", "2026-06-10T03:00:00Z", Some(Success));
        #[allow(clippy::type_complexity)]
        let rows: Vec<(&str, Vec<OpRecord>, &str, Option<&str>, State, Vec<&str>)> = vec![
            (
                "no history",
                vec![],
                "2026-06-10T12:00:00Z",
                Some(DAILY),
                State::Unknown,
                vec!["no-history"],
            ),
            (
                "on schedule",
                vec![ok()],
                "2026-06-10T12:00:00Z",
                Some(DAILY),
                State::Ok,
                vec![],
            ),
            (
                "within the grace",
                vec![ok()],
                "2026-06-11T03:10:00Z",
                Some(DAILY),
                State::Ok,
                vec![],
            ),
            (
                "one missed fire",
                vec![ok()],
                "2026-06-11T03:20:00Z",
                Some(DAILY),
                State::Warn,
                vec!["missed-runs"],
            ),
            (
                "two missed fires",
                vec![ok()],
                "2026-06-12T03:20:00Z",
                Some(DAILY),
                State::Fail,
                vec!["missed-runs"],
            ),
            (
                "no schedule, never missed",
                vec![ok()],
                "2027-06-10T12:00:00Z",
                None,
                State::Ok,
                vec![],
            ),
            (
                "latest attempt failed",
                vec![ok(), op(2, "backup", "2026-06-11T03:00:00Z", Some(Failed))],
                "2026-06-11T04:00:00Z",
                Some(DAILY),
                State::Fail,
                vec!["backup-failed", "missed-runs"],
            ),
            (
                "a failure then a success",
                vec![
                    op(1, "backup", "2026-06-10T03:00:00Z", Some(Failed)),
                    op(2, "backup", "2026-06-10T04:00:00Z", Some(Success)),
                ],
                "2026-06-10T12:00:00Z",
                Some(DAILY),
                State::Ok,
                vec![],
            ),
            (
                "incomplete",
                vec![op(1, "backup", "2026-06-10T03:00:00Z", Some(Partial))],
                "2026-06-10T12:00:00Z",
                Some(DAILY),
                State::Warn,
                vec!["backup-incomplete"],
            ),
            (
                "interrupted",
                vec![
                    ok(),
                    op(2, "backup", "2026-06-10T05:00:00Z", Some(Interrupted)),
                ],
                "2026-06-10T12:00:00Z",
                Some(DAILY),
                State::Warn,
                vec!["backup-interrupted"],
            ),
            (
                "verification failed",
                vec![ok(), op(2, "verify", "2026-06-10T04:00:00Z", Some(Failed))],
                "2026-06-10T12:00:00Z",
                Some(DAILY),
                State::Fail,
                vec!["verification-failed"],
            ),
            (
                "never succeeded, failed twice",
                vec![
                    op(1, "backup", "2026-06-10T03:00:00Z", Some(Failed)),
                    op(2, "backup", "2026-06-11T03:00:00Z", Some(Failed)),
                ],
                "2026-06-12T03:20:00Z",
                Some(DAILY),
                State::Fail,
                vec!["backup-failed", "missed-runs"],
            ),
        ];
        for (name, ops, now, schedule, state, expected) in rows {
            let h = health(&ops, now, schedule);
            assert_eq!(h.state, state, "{name}: {:?}", h.reasons);
            assert_eq!(codes(&h), expected, "{name}");
        }
    }

    /// Schedules are UTC (M2): a European or US daylight-saving change
    /// moves no fire, so a daily backup misses exactly one per day.
    #[test]
    fn missed_runs_are_counted_in_utc_across_dst() {
        use Outcome::Success;
        // Europe 2026-03-29, US 2026-03-08 and 2026-11-01.
        for (made, now, missed) in [
            ("2026-03-28T02:30:00Z", "2026-03-30T02:50:00Z", 2),
            ("2026-03-07T02:30:00Z", "2026-03-08T02:50:00Z", 1),
            ("2026-10-31T02:30:00Z", "2026-11-01T02:40:00Z", 0),
            ("2026-10-31T02:30:00Z", "2026-11-01T02:50:00Z", 1),
        ] {
            let ops = vec![op(1, "backup", made, Some(Success))];
            let h = health(&ops, now, Some("30 2 * * *"));
            assert_eq!(h.missed_runs, missed, "{made} → {now}");
        }
    }

    #[test]
    fn a_running_backup_serves_its_fire() {
        let ops = vec![
            op(1, "backup", "2026-06-10T03:00:00Z", Some(Outcome::Success)),
            op(2, "backup", "2026-06-11T03:00:00Z", None),
        ];
        let input = PolicyInput {
            policy: "nightly",
            schedule: Some(DAILY),
            verify_schedule: None,
            ops: &ops,
            snapshots: &[],
            running_op: Some("op2"),
        };
        let h = policy_health(&input, &Reconciliation::Offline, t("2026-06-11T04:00:00Z"));
        assert_eq!(h.state, State::Ok, "{:?}", h.reasons);
        // Not running (a crash): the fire is missed.
        let input = PolicyInput {
            running_op: None,
            ..input
        };
        let h = policy_health(&input, &Reconciliation::Offline, t("2026-06-11T04:00:00Z"));
        assert_eq!(codes(&h), ["missed-runs"]);
    }

    #[test]
    fn overdue_verification_warns() {
        let ops = vec![op(
            1,
            "backup",
            "2026-06-01T03:00:00Z",
            Some(Outcome::Success),
        )];
        let input = PolicyInput {
            policy: "nightly",
            schedule: None,
            verify_schedule: Some("0 4 * * 0"),
            ops: &ops,
            snapshots: &[],
            running_op: None,
        };
        // 2026-06-07 is a Sunday.
        let h = policy_health(&input, &Reconciliation::Offline, t("2026-06-07T03:00:00Z"));
        assert_eq!(h.state, State::Ok);
        let h = policy_health(&input, &Reconciliation::Offline, t("2026-06-07T05:00:00Z"));
        assert_eq!(codes(&h), ["verification-overdue"]);
    }

    #[test]
    fn last_backup_verified_and_check_are_separate() {
        use Outcome::*;
        let mut ops = vec![
            op(1, "backup", "2026-06-10T03:00:00Z", Some(Success)),
            op(2, "verify", "2026-06-10T04:00:00Z", Some(Success)),
            op(3, "backup", "2026-06-11T03:00:00Z", Some(Success)),
        ];
        // The second backup proved only L1.
        ops[2].end.as_mut().unwrap().level_reached = Some(1);
        let h = health(&ops, "2026-06-11T04:00:00Z", Some(DAILY));
        assert_eq!(h.last_backup.as_ref().unwrap().op, "op3");
        assert_eq!(h.last_verified.as_ref().unwrap().op, "op2");
        assert_eq!(h.last_check.as_ref().unwrap().op, "op2");
        assert_eq!(
            h.last_verified.as_ref().unwrap().level_meaning,
            Some("repository integrity verified (restic check)")
        );
    }

    fn recorded(id: &str, engine: &str, at: &str) -> BackupSnapshot {
        use crate::model::*;
        BackupSnapshot {
            id: id.into(),
            application: "shop".into(),
            timestamp: t(at),
            source_manifest: SourceManifest { entries: vec![] },
            database_metadata: vec![],
            configuration_metadata: ConfigMetadata { note: "t".into() },
            engine_snapshot: EngineSnapshotRef {
                engine: "restic".into(),
                snapshot_id: engine.into(),
            },
            integrity: IntegrityInfo {
                engine_verified: false,
                highest_verified_level: VerificationLevel::L1,
                verified_at: None,
            },
            restore_metadata: RestoreMetadata {
                reconstructs: vec![],
            },
            incomplete: vec![],
            completeness_unknown: false,
            policy: "nightly".into(),
        }
    }

    /// `recoverable` (§1, §12.4): each way to yes, no and unknown.
    #[test]
    fn recoverable_needs_a_listed_self_describing_snapshot() {
        use Outcome::*;
        let ops = vec![op(1, "backup", "2026-06-10T03:00:00Z", Some(Success))];
        let snaps = vec![recorded(
            "snap1",
            "abcdef0123456789",
            "2026-06-10T03:01:00Z",
        )];
        let at = |ops: &[OpRecord], snaps: &[BackupSnapshot], r: &Reconciliation| {
            let input = PolicyInput {
                policy: "nightly",
                schedule: None,
                verify_schedule: None,
                ops,
                snapshots: snaps,
                running_op: None,
            };
            let h = policy_health(&input, r, t("2026-06-10T12:00:00Z"));
            (h.recoverable, h.recoverable_reason)
        };
        let listed = |tagged| Reconciliation::Listed(vec![("abcdef01".into(), tagged)]);

        assert_eq!(at(&ops, &snaps, &listed(true)).0, Recoverable::Yes);
        let (r, why) = at(&ops, &snaps, &listed(false));
        assert_eq!(r, Recoverable::Unknown);
        assert!(why.contains("2.x snapshot"), "{why}");
        let (r, why) = at(&ops, &snaps, &Reconciliation::Listed(vec![]));
        assert_eq!(r, Recoverable::No);
        assert!(why.contains("no longer in the repository"), "{why}");
        assert_eq!(
            at(&ops, &snaps, &Reconciliation::Offline).0,
            Recoverable::Unknown
        );
        let (r, why) = at(&ops, &snaps, &Reconciliation::Failed("refused".into()));
        assert_eq!(r, Recoverable::Unknown);
        assert!(why.contains("refused"), "{why}");
        assert_eq!(
            at(&ops, &[], &listed(true)).0,
            Recoverable::Unknown,
            "not in state"
        );
        assert_eq!(
            at(&[], &snaps, &listed(true)).0,
            Recoverable::No,
            "no backup"
        );

        // A failed verification of that snapshot since it was made.
        let mut failed = op(2, "verify", "2026-06-10T05:00:00Z", Some(Failed));
        failed.end.as_mut().unwrap().snapshot_ids = Some(vec!["snap1".into()]);
        let with_failed = vec![ops[0].clone(), failed];
        let (r, why) = at(&with_failed, &snaps, &listed(true));
        assert_eq!(r, Recoverable::No);
        assert!(
            why.contains("verification of snapshot snap1 failed"),
            "{why}"
        );

        // A later snapshot still listed keeps the policy recoverable.
        let later = vec![
            snaps[0].clone(),
            recorded("snap9", "99999999ffff", "2026-06-10T06:00:00Z"),
        ];
        let r = Reconciliation::Listed(vec![("99999999".into(), true)]);
        assert_eq!(at(&ops, &later, &r).0, Recoverable::Yes);
    }

    #[test]
    fn rebuilt_completeness_is_never_assumed() {
        let ops = vec![op(
            1,
            "backup",
            "2026-06-10T03:00:00Z",
            Some(Outcome::Success),
        )];
        let mut snap = recorded("snap1", "abc", "2026-06-10T03:01:00Z");
        snap.completeness_unknown = true;
        let input = PolicyInput {
            policy: "nightly",
            schedule: None,
            verify_schedule: None,
            ops: &ops,
            snapshots: std::slice::from_ref(&snap),
            running_op: None,
        };
        let h = policy_health(&input, &Reconciliation::Offline, t("2026-06-10T12:00:00Z"));
        assert_eq!(h.state, State::Warn);
        assert_eq!(codes(&h), ["completeness-unknown"]);
    }

    #[test]
    fn worst_state_orders_fail_unknown_warn_ok() {
        assert_eq!(worst([State::Ok, State::Warn]), State::Warn);
        assert_eq!(worst([State::Warn, State::Unknown]), State::Unknown);
        assert_eq!(worst([State::Unknown, State::Fail, State::Ok]), State::Fail);
        assert_eq!(worst([]), State::Ok);
        assert_eq!(
            [State::Ok, State::Warn, State::Fail, State::Unknown].map(State::exit_code),
            [0, 10, 11, 12]
        );
    }
}
