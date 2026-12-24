//! Operation history: one JSON Lines file per application,
//! `<state_dir>/history/<app>.jsonl` (DECISIONS §3).
//!
//! - Every line is one [`Event`]. Field names are fixed by this type.
//! - Only a holder of the [`StateLock`] writes: [`HistoryWriter::open`]
//!   takes the lock, so the type cannot be built without it.
//! - Readers ([`read`]) never take the lock. They skip a torn last line
//!   and malformed lines, and count them.
//! - The writer repairs a torn tail, closes operations an earlier process
//!   left open, and rotates the file at 2000 lines or 4 MiB.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};

use chrono::{DateTime, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};

use crate::error::{Category, ErrorKind, Result, VaultlineError};
use crate::state::{AppState, State, StateLock};

pub const HISTORY_SCHEMA: &str = "vaultline.history/1";
/// The longest line written (§3.2).
pub const MAX_LINE: usize = 16 * 1024;
pub const MAX_MESSAGE: usize = 2 * 1024;
pub const MAX_REASON: usize = 256;
/// Rotation (§3.5): checked before each `started` line.
pub const ROTATE_LINES: usize = 2000;
pub const ROTATE_BYTES: u64 = 4 * 1024 * 1024;
pub const KEEP_LINES: usize = 1000;
/// The `message` of a `closed` event.
pub const CLOSED_MESSAGE: &str =
    "closed by a later run: the process ended without recording a result";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EventKind {
    Started,
    Finished,
    Closed,
    Imported,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Outcome {
    Success,
    Partial,
    Failed,
    Interrupted,
    Skipped,
}

impl Outcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Outcome::Success => "success",
            Outcome::Partial => "partial",
            Outcome::Failed => "failed",
            Outcome::Interrupted => "interrupted",
            Outcome::Skipped => "skipped",
        }
    }

    /// The outcome of a process exit code (DECISIONS §4).
    pub fn of_exit_code(code: i32) -> Outcome {
        match code {
            0 => Outcome::Success,
            3 => Outcome::Partial,
            130 => Outcome::Interrupted,
            _ => Outcome::Failed,
        }
    }
}

/// One history line. Optional fields are absent when unset; readers
/// ignore fields they do not know (§3.1).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Event {
    pub schema: String,
    pub seq: u64,
    pub event: EventKind,
    pub op: String,
    pub kind: String,
    pub app: String,
    #[serde(serialize_with = "millis")]
    pub at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vaultline_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restic_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repaired_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<Outcome>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level_reached: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_ids: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub counts: Option<BTreeMap<String, u64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasons: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closed_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub truncated: Option<bool>,
}

fn millis<S: serde::Serializer>(at: &DateTime<Utc>, s: S) -> std::result::Result<S::Ok, S::Error> {
    s.serialize_str(&at.to_rfc3339_opts(SecondsFormat::Millis, true))
}

impl Event {
    fn new(event: EventKind, op: &str, kind: &str, app: &str, at: DateTime<Utc>) -> Self {
        Event {
            schema: HISTORY_SCHEMA.to_string(),
            seq: 0,
            event,
            op: op.to_string(),
            kind: kind.to_string(),
            app: app.to_string(),
            at,
            policy: None,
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

    /// The line as written: bounded to [`MAX_LINE`] (§3.2). `message` is
    /// cut to 2 KiB and each reason to 256 bytes; a line still too long
    /// loses its optional detail and says `truncated`.
    pub fn to_line(&self) -> String {
        let mut e = self.clone();
        e.message = e.message.map(|m| truncate(&m, MAX_MESSAGE));
        e.reasons = e
            .reasons
            .map(|r| r.iter().map(|s| truncate(s, MAX_REASON)).collect());
        let mut line = serde_json::to_string(&e).expect("an event serializes");
        if line.len() + 1 > MAX_LINE {
            e.reasons = None;
            e.counts = None;
            e.message = None;
            e.snapshot_ids = None;
            e.truncated = Some(true);
            line = serde_json::to_string(&e).expect("an event serializes");
        }
        line.push('\n');
        line
    }
}

/// Cut `text` to at most `max` bytes on a character boundary.
fn truncate(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_string();
    }
    let mut end = max.saturating_sub(3);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}...", &text[..end])
}

/// A new operation id: `<UTC yyyymmddThhmmss.mmmZ>-<pid>-<4 hex>` (§3.1).
pub fn new_op_id(now: DateTime<Utc>) -> String {
    let nanos = Utc::now().timestamp_subsec_nanos();
    format!(
        "{}-{}-{:04x}",
        now.format("%Y%m%dT%H%M%S%.3fZ"),
        std::process::id(),
        (nanos ^ (nanos >> 16)) & 0xffff
    )
}

pub fn history_dir(state_dir: &Path) -> PathBuf {
    state_dir.join("history")
}

pub fn history_path(state_dir: &Path, app: &str) -> PathBuf {
    history_dir(state_dir).join(format!("{app}.jsonl"))
}

pub fn archive_path(state_dir: &Path, app: &str) -> PathBuf {
    history_dir(state_dir).join(format!("{app}.1.jsonl"))
}

// ---------------------------------------------------------------------------
// Reading
// ---------------------------------------------------------------------------

/// What a reader found. Problems are counted, never fatal (§3.4, §3.6).
#[derive(Debug, Default, Clone, PartialEq)]
pub struct HistoryRead {
    /// The events, archive first, de-duplicated by `seq`, in `seq` order.
    pub events: Vec<Event>,
    /// Lines that are not valid events (non-UTF-8 or unparsable).
    pub malformed: usize,
    /// The last line had no newline: an interrupted write.
    pub torn_tail: bool,
    /// Lines of a newer schema than this build reads.
    pub newer_schema: usize,
    /// Whether the history file exists.
    pub exists: bool,
    /// A history file that could not be read at all.
    pub unreadable: Option<String>,
}

/// Read an application's history (archive, then the current file).
pub fn read(state_dir: &Path, app: &str) -> HistoryRead {
    let mut out = HistoryRead::default();
    let mut seen = HashSet::new();
    let main = history_path(state_dir, app);
    for path in [archive_path(state_dir, app), main.clone()] {
        let is_main = path == main;
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => {
                out.unreadable = Some(format!("cannot read {}: {e}", path.display()));
                continue;
            }
        };
        if is_main {
            out.exists = true;
        }
        let (lines, torn) = split_lines(&bytes);
        if torn && is_main {
            out.torn_tail = true;
        }
        for line in lines {
            match parse_line(line) {
                Parsed::Event(event) => {
                    if seen.insert(event.seq) {
                        out.events.push(*event);
                    }
                }
                Parsed::Newer => out.newer_schema += 1,
                Parsed::Malformed => out.malformed += 1,
            }
        }
    }
    out.events.sort_by_key(|e| e.seq);
    out
}

/// The complete lines (each without its `\n`) and whether a torn tail
/// followed them.
fn split_lines(bytes: &[u8]) -> (Vec<&[u8]>, bool) {
    let mut lines: Vec<&[u8]> = bytes.split(|b| *b == b'\n').collect();
    let tail = lines.pop().unwrap_or_default();
    lines.retain(|l| !l.is_empty());
    (lines, !tail.is_empty())
}

enum Parsed {
    Event(Box<Event>),
    Newer,
    Malformed,
}

fn parse_line(line: &[u8]) -> Parsed {
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(line) else {
        return Parsed::Malformed;
    };
    let schema = value.get("schema").and_then(|s| s.as_str()).unwrap_or("");
    if schema == HISTORY_SCHEMA {
        return match serde_json::from_value::<Event>(value) {
            Ok(event) => Parsed::Event(Box::new(event)),
            Err(_) => Parsed::Malformed,
        };
    }
    match schema
        .strip_prefix("vaultline.history/")
        .and_then(|n| n.parse::<u32>().ok())
    {
        Some(n) if n > 1 => Parsed::Newer,
        _ => Parsed::Malformed,
    }
}

/// One operation as readers present it: its `started` event (absent for
/// an imported record) and its end (`finished`, `closed` or `imported`).
#[derive(Debug, Clone, PartialEq)]
pub struct OpRecord {
    pub op: String,
    pub kind: String,
    pub started: Option<Event>,
    pub end: Option<Event>,
}

impl OpRecord {
    pub fn outcome(&self) -> Option<Outcome> {
        self.end.as_ref().and_then(|e| e.outcome)
    }

    pub fn policy(&self) -> Option<&str> {
        self.started
            .as_ref()
            .or(self.end.as_ref())
            .and_then(|e| e.policy.as_deref())
    }

    /// When it began (an imported record: when it happened).
    pub fn at(&self) -> DateTime<Utc> {
        self.started
            .as_ref()
            .or(self.end.as_ref())
            .map(|e| e.at)
            .expect("a record has an event")
    }
}

/// Group events into operations, oldest first.
pub fn operations(events: &[Event]) -> Vec<OpRecord> {
    let mut order: Vec<String> = Vec::new();
    let mut records: HashMap<String, OpRecord> = HashMap::new();
    for event in events {
        let record = records.entry(event.op.clone()).or_insert_with(|| {
            order.push(event.op.clone());
            OpRecord {
                op: event.op.clone(),
                kind: event.kind.clone(),
                started: None,
                end: None,
            }
        });
        match event.event {
            EventKind::Started => record.started = Some(event.clone()),
            // The first end wins: a `finished` is never replaced by a
            // later `closed`.
            _ if record.end.is_none() => record.end = Some(event.clone()),
            _ => {}
        }
    }
    order
        .into_iter()
        .map(|op| records.remove(&op).expect("recorded"))
        .collect()
}

// ---------------------------------------------------------------------------
// Writing
// ---------------------------------------------------------------------------

/// An operation being recorded.
#[derive(Debug, Clone)]
pub struct Op {
    pub id: String,
    pub kind: String,
    pub policy: Option<String>,
    pub started_at: DateTime<Utc>,
}

/// What a `finished` line says.
#[derive(Debug, Clone, Default)]
pub struct Finish {
    pub exit_code: i32,
    pub category: Option<String>,
    pub message: Option<String>,
    pub level_reached: Option<u8>,
    pub snapshot_ids: Vec<String>,
    pub counts: BTreeMap<String, u64>,
    pub reasons: Vec<String>,
}

/// The history writer for one application. Built only from a held
/// [`StateLock`] (§3.3): there is no other constructor.
///
/// ```compile_fail
/// // Without the lock, no writer.
/// let w = vaultline_core::history::HistoryWriter::open(std::path::Path::new("."), "app");
/// ```
pub struct HistoryWriter<'lock> {
    lock: &'lock StateLock,
    state_dir: PathBuf,
    app: String,
    next_seq: u64,
    repaired_bytes: Option<u64>,
    /// Operations this writer started and has not finished.
    open: Vec<String>,
    /// Earlier processes' unclosed operations were closed. Once per
    /// writer: nobody else writes while the lock is held.
    closed_earlier: bool,
}

fn io_error(what: String) -> impl FnOnce(std::io::Error) -> VaultlineError {
    move |e| VaultlineError::categorized(ErrorKind::Io, Category::HistoryIo, format!("{what}: {e}"))
}

impl<'lock> HistoryWriter<'lock> {
    /// Open (creating the directory when absent) and repair: a torn tail
    /// is cut back to the last complete line, and the cut is reported in
    /// the next `started` line.
    pub fn open(lock: &'lock StateLock, state_dir: &Path, app: &str) -> Result<Self> {
        let dir = history_dir(state_dir);
        if !dir.exists() {
            std::fs::create_dir_all(&dir)
                .map_err(io_error(format!("cannot create {}", dir.display())))?;
            restrict(&dir, 0o700);
            sync_dir(state_dir);
        }
        let path = history_path(state_dir, app);
        let mut repaired_bytes = None;
        let mut next_seq = 1;
        match std::fs::read(&path) {
            Ok(bytes) => {
                let keep = bytes.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
                if keep < bytes.len() {
                    std::fs::OpenOptions::new()
                        .write(true)
                        .open(&path)
                        .and_then(|f| {
                            f.set_len(keep as u64)?;
                            f.sync_data()
                        })
                        .map_err(io_error(format!("cannot repair {}", path.display())))?;
                    repaired_bytes = Some((bytes.len() - keep) as u64);
                }
                next_seq = max_seq(&bytes[..keep]) + 1;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(io_error(format!("cannot read {}", path.display()))(e)),
        }
        if let Ok(archive) = std::fs::read(archive_path(state_dir, app)) {
            next_seq = next_seq.max(max_seq(&archive) + 1);
        }
        Ok(HistoryWriter {
            lock,
            state_dir: state_dir.to_path_buf(),
            app: app.to_string(),
            next_seq,
            repaired_bytes,
            open: Vec::new(),
            closed_earlier: false,
        })
    }

    pub fn path(&self) -> PathBuf {
        history_path(&self.state_dir, &self.app)
    }

    fn append(&mut self, mut event: Event, sync: bool) -> Result<()> {
        event.seq = self.next_seq;
        let line = event.to_line();
        let path = self.path();
        let created = !path.exists();
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .map_err(io_error(format!("cannot open {}", path.display())))?;
        if created {
            restrict(&path, 0o600);
            sync_dir(&history_dir(&self.state_dir));
        }
        // One write per line: with one writer under the lock, appends
        // cannot interleave (§3.2).
        file.write_all(line.as_bytes())
            .map_err(io_error(format!("cannot write {}", path.display())))?;
        if sync {
            file.sync_data()
                .map_err(io_error(format!("cannot sync {}", path.display())))?;
        }
        self.next_seq += 1;
        Ok(())
    }

    /// Begin an operation: close what an earlier process left open,
    /// rotate when the file is at its cap, then write `started`.
    pub fn start(
        &mut self,
        kind: &str,
        policy: Option<&str>,
        restic_version: Option<&str>,
    ) -> Result<Op> {
        self.start_attempt(kind, policy, restic_version, 1)
    }

    /// [`HistoryWriter::start`] for a retry: `attempt` counts from 1.
    pub fn start_attempt(
        &mut self,
        kind: &str,
        policy: Option<&str>,
        restic_version: Option<&str>,
        attempt: u32,
    ) -> Result<Op> {
        let now = Utc::now();
        let op = Op {
            id: new_op_id(now),
            kind: kind.to_string(),
            policy: policy.map(str::to_string),
            started_at: now,
        };
        if !self.closed_earlier {
            self.close_unclosed(&op.id)?;
            self.closed_earlier = true;
        }
        self.rotate_if_needed()?;
        let mut event = Event::new(EventKind::Started, &op.id, kind, &self.app, now);
        event.policy = op.policy.clone();
        event.vaultline_version = Some(env!("CARGO_PKG_VERSION").to_string());
        event.restic_version = restic_version.map(str::to_string);
        event.attempt = Some(attempt);
        event.repaired_bytes = self.repaired_bytes.take();
        self.append(event, false)?;
        self.open.push(op.id.clone());
        self.lock.record_op(&self.app, &op.id).map_err(io_error(
            "cannot record the operation in the state lock".into(),
        ))?;
        Ok(op)
    }

    /// Record the end of an operation. The line is synced: it is the
    /// durability point (§3.2).
    pub fn finish(&mut self, op: &Op, finish: Finish) -> Result<()> {
        let now = Utc::now();
        let mut event = Event::new(EventKind::Finished, &op.id, &op.kind, &self.app, now);
        event.policy = op.policy.clone();
        event.outcome = Some(Outcome::of_exit_code(finish.exit_code));
        event.exit_code = Some(finish.exit_code);
        event.category = finish.category;
        event.message = finish.message;
        event.duration_ms = Some((now - op.started_at).num_milliseconds().max(0) as u64);
        event.level_reached = finish.level_reached;
        event.snapshot_ids = Some(finish.snapshot_ids);
        event.counts = (!finish.counts.is_empty()).then_some(finish.counts);
        event.reasons = (!finish.reasons.is_empty()).then_some(finish.reasons);
        self.open.retain(|id| *id != op.id);
        self.append(event, true)
    }

    /// Seed a record imported from a 2.x state (DECISIONS §5).
    pub fn import(
        &mut self,
        kind: &str,
        at: DateTime<Utc>,
        snapshot_ids: Vec<String>,
    ) -> Result<()> {
        let mut event = Event::new(
            EventKind::Imported,
            &new_op_id(Utc::now()),
            kind,
            &self.app,
            at,
        );
        event.outcome = Some(Outcome::Success);
        event.snapshot_ids = Some(snapshot_ids);
        event.source = Some("state-v1".to_string());
        self.append(event, true)
    }

    /// Seed what a 2.x state knows: the newest backup of each policy,
    /// the last scheduled verification, the last applied prune.
    fn import_state(&mut self, app: &AppState) -> Result<()> {
        let mut newest: BTreeMap<&str, &crate::model::BackupSnapshot> = BTreeMap::new();
        for snapshot in &app.snapshots {
            let slot = newest.entry(snapshot.policy.as_str()).or_insert(snapshot);
            if snapshot.timestamp > slot.timestamp {
                *slot = snapshot;
            }
        }
        let mut backups: Vec<_> = newest.into_values().collect();
        backups.sort_by_key(|s| s.timestamp);
        for snapshot in backups {
            self.import("backup", snapshot.timestamp, vec![snapshot.id.clone()])?;
        }
        if let Some(at) = app.operations.last_verify_at {
            self.import("verify", at, Vec::new())?;
        }
        if let Some(at) = app.operations.last_prune_at {
            self.import("prune", at, Vec::new())?;
        }
        Ok(())
    }

    /// A `started` without an end, written by another process, is closed
    /// as interrupted by this run (§3.4).
    fn close_unclosed(&mut self, closed_by: &str) -> Result<()> {
        let found = read(&self.state_dir, &self.app);
        for record in operations(&found.events) {
            let Some(started) = record.started.as_ref() else {
                continue;
            };
            if record.end.is_some() || self.open.contains(&record.op) {
                continue;
            }
            let mut event = Event::new(
                EventKind::Closed,
                &record.op,
                &record.kind,
                &self.app,
                Utc::now(),
            );
            event.policy = started.policy.clone();
            event.outcome = Some(Outcome::Interrupted);
            event.message = Some(CLOSED_MESSAGE.to_string());
            event.closed_by = Some(closed_by.to_string());
            self.append(event, true)?;
        }
        Ok(())
    }

    fn rotate_if_needed(&mut self) -> Result<()> {
        let path = self.path();
        let Ok(bytes) = std::fs::read(&path) else {
            return Ok(());
        };
        let (lines, _) = split_lines(&bytes);
        if lines.len() < ROTATE_LINES && (bytes.len() as u64) < ROTATE_BYTES {
            return Ok(());
        }
        let (archive, main) = rotation(&lines);
        let write = |target: &Path, lines: &[&[u8]]| -> Result<()> {
            let tmp = target.with_extension("jsonl.tmp");
            let mut file = std::fs::File::create(&tmp)
                .map_err(io_error(format!("cannot write {}", tmp.display())))?;
            for line in lines {
                file.write_all(line)
                    .and_then(|()| file.write_all(b"\n"))
                    .map_err(io_error(format!("cannot write {}", tmp.display())))?;
            }
            file.sync_all()
                .map_err(io_error(format!("cannot sync {}", tmp.display())))?;
            drop(file);
            restrict(&tmp, 0o600);
            std::fs::rename(&tmp, target)
                .map_err(io_error(format!("cannot replace {}", target.display())))
        };
        // The archive first: a crash between the renames duplicates lines,
        // which readers drop by `seq` (§12.11).
        write(&archive_path(&self.state_dir, &self.app), &archive)?;
        write(&path, &main)?;
        sync_dir(&history_dir(&self.state_dir));
        Ok(())
    }
}

/// Seed `imported` events from a 2.x (version 1) state, once: for each
/// application that has no history yet (DECISIONS §5). A no-op for a
/// version 2 state.
pub fn seed_from_v1(lock: &StateLock, state_dir: &Path, state: &State) -> Result<()> {
    if !state.is_v1() {
        return Ok(());
    }
    for (name, app) in &state.applications {
        if history_path(state_dir, name).exists() || archive_path(state_dir, name).exists() {
            continue;
        }
        HistoryWriter::open(lock, state_dir, name)?.import_state(app)?;
    }
    Ok(())
}

/// Split a full file into (archive, new main) per §3.5 and §12.11: keep
/// the newest [`KEEP_LINES`], move the cut earlier so no operation is
/// split, and carry forward the newest `finished` of every kind, the
/// newest success of every kind, the newest successful `verify` per
/// level, and the newest `imported` of every kind.
fn rotation<'a>(lines: &[&'a [u8]]) -> (Vec<&'a [u8]>, Vec<&'a [u8]>) {
    let events: Vec<Option<Event>> = lines
        .iter()
        .map(|l| match parse_line(l) {
            Parsed::Event(e) => Some(*e),
            _ => None,
        })
        .collect();
    let mut first_line: HashMap<&str, usize> = HashMap::new();
    for (i, e) in events.iter().enumerate() {
        if let Some(e) = e {
            first_line.entry(e.op.as_str()).or_insert(i);
        }
    }
    let mut cut = lines.len().saturating_sub(KEEP_LINES);
    loop {
        let earliest = events[cut..]
            .iter()
            .flatten()
            .filter_map(|e| first_line.get(e.op.as_str()).copied())
            .min()
            .unwrap_or(cut);
        if earliest >= cut {
            break;
        }
        cut = earliest;
    }
    let mut carry: BTreeMap<String, usize> = BTreeMap::new();
    for (i, e) in events[..cut].iter().enumerate() {
        let Some(e) = e else { continue };
        let success = e.outcome == Some(Outcome::Success);
        match e.event {
            EventKind::Finished => {
                carry.insert(format!("finished/{}", e.kind), i);
                if success {
                    carry.insert(format!("success/{}", e.kind), i);
                    if e.kind == "verify" {
                        carry.insert(format!("verify/{:?}", e.level_reached), i);
                    }
                }
            }
            EventKind::Imported => {
                carry.insert(format!("imported/{}", e.kind), i);
            }
            _ => {}
        }
    }
    let mut carried: Vec<usize> = carry.into_values().collect();
    carried.sort_unstable();
    carried.dedup();
    let mut main: Vec<&[u8]> = carried.iter().map(|&i| lines[i]).collect();
    main.extend_from_slice(&lines[cut..]);
    (lines[..cut].to_vec(), main)
}

fn max_seq(bytes: &[u8]) -> u64 {
    split_lines(bytes)
        .0
        .iter()
        .filter_map(|l| serde_json::from_slice::<serde_json::Value>(l).ok())
        .filter_map(|v| v.get("seq").and_then(|s| s.as_u64()))
        .max()
        .unwrap_or(0)
}

#[cfg(unix)]
fn restrict(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode));
}

#[cfg(not(unix))]
fn restrict(_path: &Path, _mode: u32) {}

/// Sync a directory so a created or renamed entry survives a power loss
/// (unix; Windows has no directory fsync).
fn sync_dir(dir: &Path) {
    #[cfg(unix)]
    {
        let _ = std::fs::File::open(dir).and_then(|d| d.sync_all());
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lock(dir: &Path) -> StateLock {
        StateLock::acquire(dir).expect("lock")
    }

    fn finish(code: i32) -> Finish {
        Finish {
            exit_code: code,
            ..Finish::default()
        }
    }

    fn lines(dir: &Path, app: &str) -> Vec<String> {
        std::fs::read_to_string(history_path(dir, app))
            .expect("history")
            .lines()
            .map(str::to_string)
            .collect()
    }

    fn append_raw(dir: &Path, app: &str, bytes: &[u8]) {
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(history_path(dir, app))
            .expect("open");
        file.write_all(bytes).expect("write");
    }

    #[test]
    fn history_schema_round_trip() {
        let dir = tempfile::tempdir().expect("tempdir");
        let lock = lock(dir.path());
        let mut writer = HistoryWriter::open(&lock, dir.path(), "shop").expect("open");
        let op = writer
            .start("backup", Some("nightly"), Some("0.20.0"))
            .expect("start");
        writer
            .finish(
                &op,
                Finish {
                    exit_code: 3,
                    category: Some("partial".into()),
                    message: Some("one item unreadable".into()),
                    level_reached: Some(1),
                    snapshot_ids: vec!["shop-1".into()],
                    counts: BTreeMap::from([("files_new".to_string(), 4)]),
                    reasons: vec!["r".into()],
                },
            )
            .expect("finish");
        let found = read(dir.path(), "shop");
        assert_eq!(found.events.len(), 2);
        assert_eq!(
            (found.malformed, found.torn_tail, found.newer_schema),
            (0, false, 0)
        );
        let started = &found.events[0];
        assert_eq!(started.event, EventKind::Started);
        assert_eq!(started.seq, 1);
        assert_eq!(started.policy.as_deref(), Some("nightly"));
        assert_eq!(started.attempt, Some(1));
        let end = &found.events[1];
        assert_eq!(end.seq, 2);
        assert_eq!(end.outcome, Some(Outcome::Partial));
        assert_eq!(end.snapshot_ids, Some(vec!["shop-1".to_string()]));
        let first: serde_json::Value =
            serde_json::from_str(&lines(dir.path(), "shop")[0]).expect("json");
        let at = first["at"].as_str().expect("at");
        assert!(
            at.ends_with('Z') && at.len() == "2026-12-24T10:00:00.000Z".len(),
            "{at}"
        );
        let records = operations(&found.events);
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].outcome(), Some(Outcome::Partial));
        // The op id: <yyyymmddThhmmss.mmmZ>-<pid>-<4 hex>.
        let parts: Vec<&str> = op.id.split('-').collect();
        assert_eq!(parts.len(), 3, "{}", op.id);
        assert_eq!(parts[0].len(), "20261224T100000.000Z".len());
        assert_eq!(parts[2].len(), 4);
    }

    #[test]
    fn history_reader_ignores_unknown_fields() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir_all(history_dir(dir.path())).expect("dir");
        std::fs::write(
            history_path(dir.path(), "a"),
            "{\"schema\":\"vaultline.history/1\",\"seq\":1,\"event\":\"started\",\"op\":\"o\",\"kind\":\"backup\",\"app\":\"a\",\"at\":\"2026-12-24T10:00:00.000Z\",\"future_field\":42}\n",
        )
        .expect("write");
        let found = read(dir.path(), "a");
        assert_eq!(found.events.len(), 1);
        assert_eq!(found.malformed, 0);
    }

    #[test]
    fn history_reader_refuses_newer_schema_line() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir_all(history_dir(dir.path())).expect("dir");
        std::fs::write(
            history_path(dir.path(), "a"),
            "{\"schema\":\"vaultline.history/2\",\"seq\":1}\n{\"schema\":\"vaultline.history/1\",\"seq\":2,\"event\":\"started\",\"op\":\"o\",\"kind\":\"backup\",\"app\":\"a\",\"at\":\"2026-12-24T10:00:00.000Z\"}\n",
        )
        .expect("write");
        let found = read(dir.path(), "a");
        assert_eq!(found.newer_schema, 1, "skipped and counted");
        assert_eq!(found.events.len(), 1, "never fatal");
    }

    #[test]
    fn history_line_is_newline_terminated_and_bounded() {
        let mut event = Event::new(EventKind::Finished, "o", "backup", "a", Utc::now());
        event.snapshot_ids = Some((0..2000).map(|i| format!("snapshot-{i:08}")).collect());
        event.message = Some("m".into());
        let line = event.to_line();
        assert!(line.ends_with('\n') && line.matches('\n').count() == 1);
        assert!(line.len() <= MAX_LINE, "{}", line.len());
        let parsed: Event = serde_json::from_str(line.trim_end()).expect("parses");
        assert_eq!(parsed.truncated, Some(true));
        assert!(parsed.snapshot_ids.is_none());
    }

    #[test]
    fn history_long_message_is_truncated() {
        let mut event = Event::new(EventKind::Finished, "o", "backup", "a", Utc::now());
        event.message = Some("é".repeat(5000));
        event.reasons = Some(vec!["x".repeat(1000)]);
        let parsed: Event = serde_json::from_str(event.to_line().trim_end()).expect("parses");
        let message = parsed.message.expect("kept");
        assert!(
            message.len() <= MAX_MESSAGE && message.ends_with("..."),
            "{}",
            message.len()
        );
        assert!(parsed.reasons.expect("kept")[0].len() <= MAX_REASON);
        assert_eq!(parsed.truncated, None);
    }

    #[test]
    fn torn_tail_is_skipped_by_readers() {
        let dir = tempfile::tempdir().expect("tempdir");
        let lock = lock(dir.path());
        let mut writer = HistoryWriter::open(&lock, dir.path(), "a").expect("open");
        let op = writer.start("backup", None, None).expect("start");
        writer.finish(&op, finish(0)).expect("finish");
        append_raw(dir.path(), "a", b"{\"schema\":\"vaultline.hist");
        let found = read(dir.path(), "a");
        assert!(found.torn_tail);
        assert_eq!(found.events.len(), 2);
        assert_eq!(found.malformed, 0, "a torn tail is not a malformed line");
    }

    #[test]
    fn torn_tail_is_truncated_by_the_next_writer() {
        let dir = tempfile::tempdir().expect("tempdir");
        let lock = lock(dir.path());
        {
            let mut writer = HistoryWriter::open(&lock, dir.path(), "a").expect("open");
            let op = writer.start("backup", None, None).expect("start");
            writer.finish(&op, finish(0)).expect("finish");
        }
        append_raw(dir.path(), "a", b"{\"torn\":");
        let mut writer = HistoryWriter::open(&lock, dir.path(), "a").expect("open");
        let op = writer.start("verify", None, None).expect("start");
        writer.finish(&op, finish(0)).expect("finish");
        let found = read(dir.path(), "a");
        assert!(!found.torn_tail);
        assert_eq!(found.malformed, 0);
        assert_eq!(found.events.len(), 4);
        assert_eq!(found.events[2].repaired_bytes, Some(8));
        assert_eq!(found.events[2].seq, 3, "seq continues");
    }

    #[test]
    fn malformed_middle_line_is_counted_not_fatal() {
        let dir = tempfile::tempdir().expect("tempdir");
        let lock = lock(dir.path());
        let mut writer = HistoryWriter::open(&lock, dir.path(), "a").expect("open");
        let op = writer.start("backup", None, None).expect("start");
        append_raw(dir.path(), "a", b"not json\n\xff\xfe\n");
        writer.finish(&op, finish(0)).expect("finish");
        let found = read(dir.path(), "a");
        assert_eq!(found.malformed, 2);
        assert_eq!(
            operations(&found.events)[0].outcome(),
            Some(Outcome::Success)
        );
    }

    #[test]
    fn unclosed_start_is_closed_as_interrupted() {
        let dir = tempfile::tempdir().expect("tempdir");
        let lock = lock(dir.path());
        let crashed = {
            let mut writer = HistoryWriter::open(&lock, dir.path(), "a").expect("open");
            // The process "dies" here: no finish.
            writer.start("backup", Some("p"), None).expect("start")
        };
        let mut writer = HistoryWriter::open(&lock, dir.path(), "a").expect("open");
        let op = writer.start("verify", None, None).expect("start");
        let records = operations(&read(dir.path(), "a").events);
        let old = records.iter().find(|r| r.op == crashed.id).expect("old op");
        let end = old.end.as_ref().expect("closed");
        assert_eq!(end.event, EventKind::Closed);
        assert_eq!(end.outcome, Some(Outcome::Interrupted));
        assert_eq!(end.closed_by.as_deref(), Some(op.id.as_str()));
        assert_eq!(end.policy.as_deref(), Some("p"));
        // A writer never closes its own open operation.
        let nested = writer.start("check", None, None).expect("nested");
        writer.finish(&nested, finish(0)).expect("finish");
        writer.finish(&op, finish(0)).expect("finish");
        let records = operations(&read(dir.path(), "a").events);
        let verify = records.iter().find(|r| r.op == op.id).expect("verify");
        assert_eq!(verify.end.as_ref().expect("end").event, EventKind::Finished);
    }

    /// A history with a successful L4 verify and a failed check, then
    /// `ops` backups (every third failed).
    fn synthetic(dir: &Path, app: &str, ops: usize) -> StateLock {
        let lock = lock(dir);
        {
            let mut writer = HistoryWriter::open(&lock, dir, app).expect("open");
            let verify = writer.start("verify", None, None).expect("verify");
            writer
                .finish(
                    &verify,
                    Finish {
                        exit_code: 0,
                        level_reached: Some(4),
                        ..Finish::default()
                    },
                )
                .expect("finish");
            let check = writer.start("check", None, None).expect("check");
            writer.finish(&check, finish(4)).expect("finish");
            for i in 0..ops {
                let op = writer.start("backup", None, None).expect("start");
                writer
                    .finish(&op, finish(if i % 3 == 0 { 1 } else { 0 }))
                    .expect("finish");
            }
        }
        lock
    }

    fn rotate_once(dir: &Path, lock: &StateLock) {
        let mut writer = HistoryWriter::open(lock, dir, "a").expect("open");
        let op = writer.start("backup", None, None).expect("rotates");
        writer.finish(&op, finish(0)).expect("finish");
    }

    #[test]
    fn rotation_keeps_pairs_together() {
        let dir = tempfile::tempdir().expect("tempdir");
        let lock = synthetic(dir.path(), "a", 1000);
        rotate_once(dir.path(), &lock);
        let main = lines(dir.path(), "a");
        assert!(main.len() <= KEEP_LINES + 10, "{}", main.len());
        assert!(archive_path(dir.path(), "a").exists());
        let archived: HashSet<String> = std::fs::read_to_string(archive_path(dir.path(), "a"))
            .expect("archive")
            .lines()
            .map(|l| serde_json::from_str::<Event>(l).expect("event").op)
            .collect();
        for line in &main {
            let e: Event = serde_json::from_str(line).expect("event");
            if e.event == EventKind::Started {
                assert!(
                    !archived.contains(&e.op),
                    "an operation started in the kept part is never split"
                );
            }
        }
        let records = operations(&read(dir.path(), "a").events);
        assert!(
            records
                .iter()
                .all(|r| r.started.is_some() && r.end.is_some())
        );
        let seqs: Vec<u64> = read(dir.path(), "a").events.iter().map(|e| e.seq).collect();
        assert!(seqs.windows(2).all(|w| w[0] < w[1]), "seq continues");
    }

    #[test]
    fn rotation_carries_latest_of_each_kind() {
        let dir = tempfile::tempdir().expect("tempdir");
        let lock = synthetic(dir.path(), "a", 1000);
        rotate_once(dir.path(), &lock);
        let main: Vec<Event> = lines(dir.path(), "a")
            .iter()
            .map(|l| serde_json::from_str(l).expect("event"))
            .collect();
        assert!(
            main.iter()
                .any(|e| e.kind == "verify" && e.level_reached == Some(4)),
            "last verified survives"
        );
        assert!(
            main.iter()
                .any(|e| e.kind == "check" && e.outcome == Some(Outcome::Failed)),
            "last check survives"
        );
    }

    #[test]
    fn rotation_archives_one_generation() {
        let dir = tempfile::tempdir().expect("tempdir");
        let lock = synthetic(dir.path(), "a", 1000);
        rotate_once(dir.path(), &lock);
        {
            let mut writer = HistoryWriter::open(&lock, dir.path(), "a").expect("open");
            for _ in 0..1001 {
                let op = writer.start("backup", None, None).expect("start");
                writer.finish(&op, finish(0)).expect("finish");
            }
        }
        let mut files: Vec<String> = std::fs::read_dir(history_dir(dir.path()))
            .expect("dir")
            .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
            .collect();
        files.sort();
        assert_eq!(files, ["a.1.jsonl", "a.jsonl"], "one archive generation");
        let found = read(dir.path(), "a");
        assert_eq!(found.malformed, 0);
        let seqs: Vec<u64> = found.events.iter().map(|e| e.seq).collect();
        let unique: HashSet<u64> = seqs.iter().copied().collect();
        assert_eq!(unique.len(), seqs.len(), "readers de-duplicate by seq");
    }

    #[test]
    fn history_writer_requires_the_state_lock() {
        // The writer borrows the lock (see the compile_fail example on
        // `HistoryWriter`); while it lives, nobody else can take the lock
        // and write.
        let dir = tempfile::tempdir().expect("tempdir");
        let lock = lock(dir.path());
        let _writer = HistoryWriter::open(&lock, dir.path(), "a").expect("open");
        let err = StateLock::acquire(dir.path()).expect_err("held");
        assert_eq!(err.category(), Category::LockBusy);
    }

    #[test]
    fn the_lock_names_the_running_operation() {
        let dir = tempfile::tempdir().expect("tempdir");
        let lock = lock(dir.path());
        let mut writer = HistoryWriter::open(&lock, dir.path(), "shop").expect("open");
        let op = writer.start("backup", None, None).expect("start");
        let holder = crate::state::lock_holder(dir.path()).expect("held");
        assert_eq!(holder.op.as_deref(), Some(op.id.as_str()));
        assert_eq!(holder.app.as_deref(), Some("shop"));
        assert_eq!(holder.pid, Some(std::process::id()));
        drop(writer);
        drop(lock);
        assert!(crate::state::lock_holder(dir.path()).is_none());
    }

    #[test]
    fn a_v1_state_seeds_imported_events_once() {
        let dir = tempfile::tempdir().expect("tempdir");
        let state_path = dir.path().join("state.json");
        std::fs::write(
            &state_path,
            r#"{"version": 1, "applications": {"shop": {"snapshots": [], "operations": {"last_verify_at": "2026-12-01T00:00:00Z", "last_prune_at": null}}, "blog": {"snapshots": []}}}"#,
        )
        .expect("write");
        let state = State::load(&state_path).expect("load");
        let lock = lock(dir.path());
        seed_from_v1(&lock, dir.path(), &state).expect("seed");
        let shop = read(dir.path(), "shop");
        assert_eq!(shop.events.len(), 1);
        let event = &shop.events[0];
        assert_eq!(event.event, EventKind::Imported);
        assert_eq!(event.kind, "verify");
        assert_eq!(event.outcome, Some(Outcome::Success));
        assert_eq!(event.source.as_deref(), Some("state-v1"));
        assert!(!read(dir.path(), "blog").exists, "nothing to import");
        // Once: a second seeding adds nothing.
        seed_from_v1(&lock, dir.path(), &state).expect("seed");
        assert_eq!(read(dir.path(), "shop").events.len(), 1);
        // A version 2 state never seeds.
        state.save(&state_path).expect("save");
        let v2 = State::load(&state_path).expect("load");
        assert!(!v2.is_v1());
    }

    #[test]
    fn missing_history_reads_as_absent() {
        let dir = tempfile::tempdir().expect("tempdir");
        let found = read(dir.path(), "a");
        assert!(!found.exists);
        assert!(found.events.is_empty());
    }

    #[test]
    fn history_field_names_are_not_secret_like() {
        let mut event = Event::new(EventKind::Finished, "o", "k", "a", Utc::now());
        event.policy = Some(String::new());
        event.vaultline_version = Some(String::new());
        event.restic_version = Some(String::new());
        event.attempt = Some(1);
        event.repaired_bytes = Some(1);
        event.outcome = Some(Outcome::Success);
        event.exit_code = Some(0);
        event.category = Some(String::new());
        event.message = Some(String::new());
        event.duration_ms = Some(1);
        event.level_reached = Some(1);
        event.snapshot_ids = Some(Vec::new());
        event.counts = Some(BTreeMap::new());
        event.reasons = Some(Vec::new());
        event.closed_by = Some(String::new());
        event.source = Some(String::new());
        event.truncated = Some(true);
        let value = serde_json::to_value(&event).expect("json");
        let names: Vec<&String> = value.as_object().expect("object").keys().collect();
        assert_eq!(names.len(), 24, "every field is checked: {names:?}");
        for name in names {
            let lower = name.to_lowercase();
            for word in ["password", "secret", "token", "key"] {
                assert!(
                    !lower.contains(word),
                    "history field {name} looks secret-like"
                );
            }
        }
    }
}
