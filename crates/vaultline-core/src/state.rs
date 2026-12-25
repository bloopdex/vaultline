//! Plain-file state (ADR-V0-3: a JSON state file + lockfile first; embedded
//! SQLite only on evidence, not by default).
//!
//! The state file is the durable record of backup snapshots per application.
//! Writes are atomic and durable (write a per-process temp file, fsync it,
//! rename it over the target, fsync the directory); the lockfile prevents two
//! vaultline processes from mutating the state concurrently (create-new
//! semantics — a held lock is an explicit, documented error, never a race).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::error::{ErrorKind, Result, VaultlineError};
use crate::model::BackupSnapshot;

/// The state-file schema version this build writes. Version 2 (3.0) has
/// the same fields as version 1; the bump makes 2.x refuse a state that
/// 3.0 wrote (DECISIONS §5). A version 1 file is read, and copied once to
/// `state.json.v1.bak` before the first write.
pub const STATE_VERSION: u32 = 2;
/// The 2.x state version, still read.
pub const STATE_V1: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct State {
    pub version: u32,
    /// Application name → its recorded state (deterministic order).
    pub applications: BTreeMap<String, AppState>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            version: STATE_VERSION,
            applications: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AppState {
    pub snapshots: Vec<BackupSnapshot>,
    /// Operations bookkeeping (Phase 5): schedule runs and prune outcomes.
    /// Optional for backward compatibility with state files written before
    /// the operations phase.
    #[serde(default)]
    pub operations: Operations,
}

/// The operations record: what the schedule executor and the prune command
/// have done, and when. Snapshots themselves stay immutable — pruning
/// records which ids were forgotten, never rewrites a snapshot's record.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Operations {
    /// When the verification schedule last ran (the `schedule run`
    /// executor's bookkeeping — manual `backup verify` does not count).
    pub last_verify_at: Option<DateTime<Utc>>,
    /// The same, for policies other than `default` (D-4).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub last_verify_by_policy: BTreeMap<String, DateTime<Utc>>,
    /// When a prune last executed (dry-runs do not count).
    pub last_prune_at: Option<DateTime<Utc>>,
    /// The applied prune outcomes, oldest first.
    #[serde(default)]
    pub prunes: Vec<PruneRecord>,
}

/// One applied prune: which recorded snapshots were forgotten from the
/// engine, and how many were kept.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PruneRecord {
    pub at: DateTime<Utc>,
    /// Recorded snapshot ids forgotten from the engine.
    #[serde(default)]
    pub forgotten: Vec<String>,
    /// How many recorded snapshots the retention plan kept.
    pub kept: usize,
    /// Whether the repository space was reclaimed (`restic prune`
    /// completed, or there was nothing to reclaim). `false` means the
    /// forget happened but the reclamation did not: the next applied prune
    /// retries it. Records from before this field only ever followed a
    /// completed reclamation.
    #[serde(default = "reclaimed_by_default")]
    pub reclaimed: bool,
}

fn reclaimed_by_default() -> bool {
    true
}

impl Operations {
    /// When `policy`'s verification schedule last ran. The `default`
    /// policy keeps the 2.x field.
    pub fn last_verify(&self, policy: &str) -> Option<DateTime<Utc>> {
        if policy == crate::model::DEFAULT_POLICY {
            self.last_verify_at
        } else {
            self.last_verify_by_policy.get(policy).copied()
        }
    }

    pub fn set_last_verify(&mut self, policy: &str, at: DateTime<Utc>) {
        if policy == crate::model::DEFAULT_POLICY {
            self.last_verify_at = Some(at);
        } else {
            self.last_verify_by_policy.insert(policy.to_string(), at);
        }
    }

    /// Whether an earlier applied prune forgot snapshots but did not finish
    /// reclaiming their space.
    pub fn reclaim_pending(&self) -> bool {
        self.prunes.iter().any(|p| !p.reclaimed)
    }

    /// Whether any prune has forgotten this snapshot id.
    pub fn is_pruned(&self, snapshot_id: &str) -> bool {
        self.prunes
            .iter()
            .any(|record| record.forgotten.iter().any(|id| id == snapshot_id))
    }
}

impl AppState {
    /// The recorded snapshots no prune has forgotten — the only snapshots
    /// retention may count. Records stay in the state file after a forget
    /// (snapshots are immutable history); counting them let a vanished
    /// snapshot hold a keep slot, so a real one was forgotten instead
    /// (audit H2).
    pub fn live_snapshots(&self) -> Vec<BackupSnapshot> {
        self.snapshots
            .iter()
            .filter(|s| !self.operations.is_pruned(&s.id))
            .cloned()
            .collect()
    }
}

impl State {
    pub fn new() -> Self {
        Self::default()
    }

    /// Load a state file; a missing file is an empty state (first run).
    /// `version` keeps the version read, so a caller can tell a 2.x state.
    pub fn load(path: &Path) -> Result<Self> {
        let contents = match std::fs::read_to_string(path) {
            Ok(contents) => contents,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(State::new()),
            Err(e) => {
                return Err(VaultlineError::with_source(
                    ErrorKind::Io,
                    format!("cannot read state file {}", path.display()),
                    e,
                ));
            }
        };
        let state: State = serde_json::from_str(&contents).map_err(|e| {
            VaultlineError::with_source(
                ErrorKind::Io,
                format!("state file {} is corrupt", path.display()),
                e,
            )
        })?;
        if state.version != STATE_VERSION && state.version != STATE_V1 {
            return Err(VaultlineError::new(
                ErrorKind::Unsupported,
                format!(
                    "state file {} has version {}, this build supports versions {STATE_V1} and {STATE_VERSION}",
                    path.display(),
                    state.version,
                ),
            ));
        }
        Ok(state)
    }

    /// Save atomically and durably: write `state.json.<pid>.tmp` (unique
    /// per process, so concurrent writers never clobber one temp file),
    /// fsync it, rename it over the target (`std::fs::rename` replaces an
    /// existing destination on both platforms), then fsync the directory
    /// on unix so the rename itself survives a power loss (audit H7).
    ///
    /// The file is always written as [`STATE_VERSION`]. A version 1 file
    /// on disk is first copied to `<file>.v1.bak`, once: the rollback to
    /// 2.x restores it (docs/migration-3.0.md).
    pub fn save(&self, path: &Path) -> Result<()> {
        backup_v1(path)?;
        let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
        let current = State {
            version: STATE_VERSION,
            applications: self.applications.clone(),
        };
        let contents = serde_json::to_string_pretty(&current).map_err(|e| {
            VaultlineError::with_source(
                ErrorKind::Internal,
                "cannot serialize the state file — this is a bug",
                e,
            )
        })?;
        let write = || -> std::io::Result<()> {
            use std::io::Write;
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create(true).truncate(true);
            // Owner-only (DECISIONS §6.8): the rename makes this the file.
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
            let mut file = options.open(&tmp)?;
            file.write_all(contents.as_bytes())?;
            file.sync_all()
        };
        if let Err(e) = write() {
            let _ = std::fs::remove_file(&tmp);
            return Err(VaultlineError::with_source(
                ErrorKind::Io,
                format!("cannot write state file {}", tmp.display()),
                e,
            ));
        }
        if let Err(e) = std::fs::rename(&tmp, path) {
            let _ = std::fs::remove_file(&tmp);
            return Err(VaultlineError::with_source(
                ErrorKind::Io,
                format!("cannot replace state file {}", path.display()),
                e,
            ));
        }
        // Windows cannot open a directory for fsync; NTFS journals the
        // rename's metadata itself.
        #[cfg(unix)]
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::File::open(dir)
                .and_then(|d| d.sync_all())
                .map_err(|e| {
                    VaultlineError::with_source(
                        ErrorKind::Io,
                        format!("cannot sync state directory {}", dir.display()),
                        e,
                    )
                })?;
        }
        Ok(())
    }

    /// Whether this state was read from a 2.x (version 1) file.
    pub fn is_v1(&self) -> bool {
        self.version == STATE_V1
    }

    /// Append a snapshot to an application's record.
    pub fn record_snapshot(&mut self, application: &str, snapshot: BackupSnapshot) {
        self.applications
            .entry(application.to_string())
            .or_default()
            .snapshots
            .push(snapshot);
    }
}

/// Create a directory (and its missing parents) owner-only on unix (0700,
/// DECISIONS §6.8). An existing directory keeps its mode; `doctor` warns
/// when the state directory is open to others.
pub fn create_owner_only_dir(dir: &Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)
}

/// The backup a 2.x state gets before 3.0 first rewrites it.
pub fn v1_backup_path(path: &Path) -> PathBuf {
    path.with_extension("json.v1.bak")
}

/// Copy a version 1 state file to `<file>.v1.bak` unless that backup
/// exists (it is the original 2.x file; never overwritten).
fn backup_v1(path: &Path) -> Result<()> {
    #[derive(Deserialize)]
    struct Version {
        version: u32,
    }
    let Ok(contents) = std::fs::read(path) else {
        return Ok(());
    };
    let is_v1 = serde_json::from_slice::<Version>(&contents).is_ok_and(|v| v.version == STATE_V1);
    let backup = v1_backup_path(path);
    if !is_v1 || backup.exists() {
        return Ok(());
    }
    let write = || -> std::io::Result<()> {
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&backup)?;
        file.write_all(&contents)?;
        file.sync_all()
    };
    write().map_err(|e| {
        VaultlineError::with_source(
            ErrorKind::Io,
            format!("cannot back up the 2.x state file to {}", backup.display()),
            e,
        )
    })
}

/// An exclusive lock on the state directory, held for the duration of a
/// mutating command. Released on drop.
#[derive(Debug)]
pub struct StateLock {
    path: PathBuf,
    started: Option<String>,
}

/// What a lock file says about its holder.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LockHolder {
    pub pid: Option<u32>,
    pub started: Option<String>,
    /// The operation the holder is recording (DECISIONS §12.7).
    pub op: Option<String>,
    pub app: Option<String>,
}

/// Read the state lock of `state_dir` without taking it. `None` when
/// no lock is held (or it cannot be read).
pub fn lock_holder(state_dir: &Path) -> Option<LockHolder> {
    let contents = std::fs::read_to_string(state_dir.join("lock")).ok()?;
    let mut holder = LockHolder::default();
    for line in contents.lines() {
        let Some((key, value)) = line.split_once(' ') else {
            continue;
        };
        let value = value.trim().to_string();
        match key {
            "pid" => holder.pid = value.parse().ok(),
            "started" => holder.started = Some(value),
            "op" => holder.op = Some(value),
            "app" => holder.app = Some(value),
            _ => {}
        }
    }
    Some(holder)
}

impl StateLock {
    /// Acquire the lock with the strict contract: a held lock is an
    /// explicit error, never reclaimed (a stale lock is removed manually
    /// — the error message says which file and why).
    pub fn acquire(state_dir: &Path) -> Result<Self> {
        Self::acquire_with(state_dir, &|| None, &|_, _| true)
    }

    /// Name the operation this holder is recording, so readers can tell
    /// `running` from `interrupted (unclosed)` (DECISIONS §12.7).
    pub fn record_op(&self, app: &str, op: &str) -> std::io::Result<()> {
        let mut contents = format!("pid {}\n", std::process::id());
        if let Some(started) = &self.started {
            contents.push_str(&format!("started {started}\n"));
        }
        contents.push_str(&format!("op {op}\napp {app}\n"));
        std::fs::write(&self.path, contents)
    }

    /// Acquire the lock with stale-lock recovery (ADR-007): on
    /// contention, the lock's recorded holder is tested with
    /// `holder_alive(pid, started)`. A DEAD holder (a crashed run) is
    /// reclaimed with a warning; an ALIVE holder errors as before. When
    /// the lock records the holder's process start time (written at
    /// acquisition through the `own_started` probe), the checker can
    /// also detect a REUSED pid — a new process that inherited the
    /// crashed holder's pid reads as a different start time and is
    /// reclaimed. Locks without a recorded start time (written by
    /// earlier builds) fall back to liveness alone. An unreadable or
    /// unparsable lock file is never reclaimed — without evidence of the
    /// holder's death, the strict contract stands.
    pub fn acquire_with(
        state_dir: &Path,
        own_started: &dyn Fn() -> Option<String>,
        holder_alive: &dyn Fn(u32, Option<&str>) -> bool,
    ) -> Result<Self> {
        create_owner_only_dir(state_dir).map_err(|e| {
            VaultlineError::with_source(
                ErrorKind::Io,
                format!("cannot create state directory {}", state_dir.display()),
                e,
            )
        })?;
        let path = state_dir.join("lock");
        let started = own_started();
        match Self::try_create(&path, started.as_deref()) {
            Ok(lock) => Ok(lock),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let (holder_pid, holder_started) = read_lock(&path);
                match holder_pid {
                    Some(pid) if !holder_alive(pid, holder_started.as_deref()) => {
                        // Evidence of death (or of a reused pid): reclaim
                        // and retry once.
                        tracing::warn!(
                            pid,
                            lock = %path.display(),
                            "reclaiming the stale lock of a dead process"
                        );
                        // Reclaim under a guard (audit M3): two processes
                        // that both saw the dead holder must not both
                        // remove-and-recreate — the second would delete
                        // the first one's fresh lock. Only the guard
                        // holder reclaims, and only after re-reading that
                        // the lock still names a dead holder.
                        let guard_path = state_dir.join("lock.reclaim");
                        let Ok(guard) = Self::try_create(&guard_path, None) else {
                            return Err(VaultlineError::categorized(
                                ErrorKind::Operational,
                                crate::error::Category::LockBusy,
                                format!(
                                    "another vaultline process is reclaiming the stale lock {}; retry shortly (if none is running, remove {})",
                                    path.display(),
                                    guard_path.display()
                                ),
                            ));
                        };
                        let (pid_now, started_now) = read_lock(&path);
                        let still_stale = pid_now == Some(pid)
                            && started_now == holder_started
                            && !holder_alive(pid, started_now.as_deref());
                        if !still_stale {
                            drop(guard);
                            return Err(held_error(&path));
                        }
                        if let Err(remove_err) = std::fs::remove_file(&path) {
                            return Err(VaultlineError::with_source(
                                ErrorKind::Io,
                                format!(
                                    "the lock {} is stale (holder pid {pid} is dead) but cannot be removed",
                                    path.display()
                                ),
                                remove_err,
                            ));
                        }
                        let created = Self::try_create(&path, started.as_deref());
                        drop(guard);
                        match created {
                            Ok(lock) => Ok(lock),
                            Err(again) if again.kind() == std::io::ErrorKind::AlreadyExists => {
                                Err(held_error(&path))
                            }
                            Err(again) => Err(VaultlineError::with_source(
                                ErrorKind::Io,
                                format!("cannot create lock file {}", path.display()),
                                again,
                            )),
                        }
                    }
                    _ => Err(held_error(&path)),
                }
            }
            Err(e) => Err(VaultlineError::with_source(
                ErrorKind::Io,
                format!("cannot create lock file {}", path.display()),
                e,
            )),
        }
    }

    fn try_create(path: &Path, started: Option<&str>) -> std::io::Result<Self> {
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
        {
            Ok(mut file) => {
                use std::io::Write;
                let _ = writeln!(file, "pid {}", std::process::id());
                if let Some(started) = started {
                    let _ = writeln!(file, "started {started}");
                }
                Ok(Self {
                    path: path.to_path_buf(),
                    started: started.map(str::to_string),
                })
            }
            Err(e) => Err(e),
        }
    }
}

fn held_error(path: &Path) -> VaultlineError {
    VaultlineError::categorized(
        ErrorKind::Operational,
        crate::error::Category::LockBusy,
        format!(
            "another vaultline process is running (lock held: {}); if no process is running, remove the stale lock file",
            path.display()
        ),
    )
}

/// The holder record from the lock file: the pid ("pid <n>") and the
/// optionally recorded process start time ("started <s>" — written by
/// builds that run the probe; earlier builds wrote the pid alone).
/// (None, None) when the file is unreadable or malformed.
fn read_lock(path: &Path) -> (Option<u32>, Option<String>) {
    let Ok(contents) = std::fs::read_to_string(path) else {
        return (None, None);
    };
    let mut lines = contents.lines();
    let Some(pid_line) = lines.next() else {
        return (None, None);
    };
    let Some(pid) = pid_line
        .strip_prefix("pid ")
        .and_then(|p| p.trim().parse().ok())
    else {
        return (None, None);
    };
    let started = lines
        .next()
        .and_then(|line| line.strip_prefix("started "))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    (Some(pid), started)
}

impl Drop for StateLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

#[cfg(test)]
mod tests {
    /// DECISIONS §6.8 (security review, Phase 8): a state directory
    /// Vaultline creates is 0700 and the state file 0600, whatever the
    /// umask.
    #[cfg(unix)]
    #[test]
    fn a_new_state_directory_and_the_state_file_are_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().expect("tempdir");
        let dir = root.path().join("nested").join("state");
        let mode =
            |p: &std::path::Path| std::fs::metadata(p).expect("meta").permissions().mode() & 0o777;
        let lock = super::StateLock::acquire(&dir).expect("lock");
        assert_eq!(mode(&dir), 0o700);
        super::State::default()
            .save(&dir.join("state.json"))
            .expect("saved");
        assert_eq!(mode(&dir.join("state.json")), 0o600);
        drop(lock);
    }

    use super::*;
    use crate::model::{
        ConfigMetadata, DatabaseSnapshotMeta, DatabaseType, DumpFormat, EngineSnapshotRef,
        IntegrityInfo, RestoreMetadata, SourceManifest, SourceManifestEntry, VerificationLevel,
    };
    use chrono::DateTime;

    #[test]
    fn prune_records_without_the_reclaimed_field_are_complete() {
        // A state file written before the field existed.
        let old: Operations = serde_json::from_str(
            r#"{"last_verify_at":null,"last_prune_at":null,"prunes":[{"at":"2026-09-07T10:00:00Z","forgotten":["a"],"kept":2}]}"#,
        )
        .unwrap();
        assert!(old.prunes[0].reclaimed);
        assert!(!old.reclaim_pending());

        let mut pending = old.clone();
        pending.prunes[0].reclaimed = false;
        assert!(pending.reclaim_pending());
    }

    fn sample_snapshot(id: &str) -> BackupSnapshot {
        BackupSnapshot {
            id: id.to_string(),
            application: "thornwa".to_string(),
            timestamp: DateTime::parse_from_rfc3339("2026-09-07T10:00:00Z")
                .expect("rfc3339")
                .to_utc(),
            source_manifest: SourceManifest {
                entries: vec![SourceManifestEntry {
                    name: "uploads".to_string(),
                    kind: "files".to_string(),
                    path: Some("/srv/thornwa/uploads".to_string()),
                }],
            },
            database_metadata: vec![DatabaseSnapshotMeta {
                name: "main".to_string(),
                engine: DatabaseType::PostgreSql,
                mechanism: "pg_dump -Fc".to_string(),
                dump_format: DumpFormat::Custom,
                snapshot_path: None,
            }],
            configuration_metadata: ConfigMetadata {
                note: "env references recorded, no values".to_string(),
            },
            engine_snapshot: EngineSnapshotRef {
                engine: "restic".to_string(),
                snapshot_id: "abc123".to_string(),
            },
            integrity: IntegrityInfo {
                engine_verified: true,
                highest_verified_level: VerificationLevel::L3,
                verified_at: Some(
                    DateTime::parse_from_rfc3339("2026-09-07T10:01:00Z")
                        .expect("rfc3339")
                        .to_utc(),
                ),
            },
            restore_metadata: RestoreMetadata {
                reconstructs: vec!["uploads".to_string()],
            },
            incomplete: Vec::new(),
            completeness_unknown: false,
            policy: "default".to_string(),
        }
    }

    #[test]
    fn missing_state_file_loads_empty() {
        let dir = tempfile::tempdir().expect("tempdir");
        let state = State::load(&dir.path().join("state.json")).expect("missing = empty");
        assert_eq!(state, State::new());
    }

    #[test]
    fn state_round_trips_through_disk() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("state.json");

        let mut state = State::new();
        state.record_snapshot("thornwa", sample_snapshot("snap-1"));
        state.save(&path).expect("save");
        state.record_snapshot("thornwa", sample_snapshot("snap-2"));
        state.save(&path).expect("save replaces");

        let loaded = State::load(&path).expect("load");
        assert_eq!(loaded.applications["thornwa"].snapshots.len(), 2);
        assert_eq!(loaded.version, STATE_VERSION);
        let leftovers: Vec<_> = std::fs::read_dir(dir.path())
            .expect("read dir")
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "tmp cleaned: {leftovers:?}");
    }

    #[test]
    fn unsupported_state_version_is_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("state.json");
        std::fs::write(&path, r#"{"version": 99, "applications": {}}"#).expect("write");
        let err = State::load(&path).expect_err("version mismatch");
        assert!(err.to_string().contains("version 99"));
    }

    #[test]
    fn a_v1_state_is_read_and_backed_up_once_before_the_first_v2_write() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("state.json");
        let v1 = r#"{"version": 1, "applications": {"a": {"snapshots": []}}}"#;
        std::fs::write(&path, v1).expect("write");
        let state = State::load(&path).expect("a 2.x state is read");
        assert!(state.is_v1());
        state.save(&path).expect("save");
        let backup = v1_backup_path(&path);
        assert_eq!(std::fs::read_to_string(&backup).expect("backup"), v1);
        let saved = State::load(&path).expect("load");
        assert_eq!(saved.version, STATE_VERSION);
        assert!(saved.applications.contains_key("a"));
        // The backup is the original 2.x file: never overwritten.
        std::fs::write(&path, r#"{"version": 1, "applications": {}}"#).expect("write");
        State::load(&path).expect("load").save(&path).expect("save");
        assert_eq!(std::fs::read_to_string(&backup).expect("backup"), v1);
    }

    #[test]
    fn corrupt_state_is_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("state.json");
        std::fs::write(&path, "not json").expect("write");
        assert!(State::load(&path).is_err());
    }

    #[test]
    fn a_failed_save_leaves_the_previous_state_intact() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("state.json");
        let mut state = State::new();
        state.record_snapshot("thornwa", sample_snapshot("snap-1"));
        state.save(&path).expect("first save");
        state.record_snapshot("thornwa", sample_snapshot("snap-2"));

        // Sabotage the atomic-write path: the tmp file cannot be written
        // (a directory sits at its name). The save must fail — and the
        // previous state must survive byte-for-byte.
        let tmp = format!("state.json.{}.tmp", std::process::id());
        std::fs::create_dir(dir.path().join(tmp)).expect("sabotage");
        assert!(state.save(&path).is_err(), "the save must fail");

        let loaded = State::load(&path).expect("the old state survives");
        assert_eq!(loaded.applications["thornwa"].snapshots.len(), 1);
        assert_eq!(loaded.applications["thornwa"].snapshots[0].id, "snap-1");
    }

    #[test]
    fn lock_is_exclusive_and_released_on_drop() {
        let dir = tempfile::tempdir().expect("tempdir");
        let lock = StateLock::acquire(dir.path()).expect("first acquire");
        let second = StateLock::acquire(dir.path());
        assert!(
            second.is_err(),
            "a second acquisition must fail while the lock is held"
        );
        drop(lock);
        let again = StateLock::acquire(dir.path()).expect("acquire after drop");
        drop(again);
    }

    #[test]
    fn lock_error_message_points_at_the_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let lock = StateLock::acquire(dir.path()).expect("acquire");
        let err = StateLock::acquire(dir.path()).expect_err("second");
        assert!(err.to_string().contains("lock"));
        assert!(err.to_string().contains("stale"));
        drop(lock);
    }

    fn write_lock_with_pid(dir: &Path, pid: u32) {
        std::fs::create_dir_all(dir).expect("state dir");
        std::fs::write(dir.join("lock"), format!("pid {pid}\n")).expect("lock file");
    }

    fn write_lock_with_pid_and_started(dir: &Path, pid: u32, started: &str) {
        std::fs::create_dir_all(dir).expect("state dir");
        std::fs::write(dir.join("lock"), format!("pid {pid}\nstarted {started}\n"))
            .expect("lock file");
    }

    #[test]
    fn dead_holder_is_reclaimed_by_evidence() {
        let dir = tempfile::tempdir().expect("tempdir");
        write_lock_with_pid(dir.path(), 999_999_999);
        // The checker reports the holder dead: the lock is reclaimed and
        // the acquisition succeeds.
        let lock = StateLock::acquire_with(dir.path(), &|| None, &|_, _| false).expect("reclaimed");
        assert!(dir.path().join("lock").exists(), "reacquired");
        drop(lock);
    }

    #[test]
    fn a_lock_reclaimed_by_another_process_meanwhile_is_never_removed() {
        // Regression (audit M3): A and B both read dead holder 999999999.
        // A reclaims first and writes its own lock; B, arriving second,
        // must re-read under the guard, see A's live lock, and refuse.
        let dir = tempfile::tempdir().expect("tempdir");
        write_lock_with_pid(dir.path(), 999_999_999);
        let lock_path = dir.path().join("lock");
        let first_probe = std::cell::Cell::new(true);
        let alive = |pid: u32, _: Option<&str>| {
            if first_probe.replace(false) {
                // Between B's first read and its reclaim, A took the lock.
                std::fs::write(&lock_path, "pid 4242\n").expect("A's lock");
                false
            } else {
                pid == 4242
            }
        };
        let err = StateLock::acquire_with(dir.path(), &|| None, &alive).expect_err("refused");
        assert!(
            err.to_string().contains("another vaultline process"),
            "{err}"
        );
        assert_eq!(
            std::fs::read_to_string(&lock_path).expect("lock"),
            "pid 4242\n",
            "A's lock must survive"
        );
        assert!(!dir.path().join("lock.reclaim").exists(), "guard released");
    }

    #[test]
    fn a_concurrent_reclaimer_blocks_a_second_reclaim() {
        let dir = tempfile::tempdir().expect("tempdir");
        write_lock_with_pid(dir.path(), 999_999_999);
        std::fs::write(dir.path().join("lock.reclaim"), "pid 7\n").expect("guard");
        let err =
            StateLock::acquire_with(dir.path(), &|| None, &|_, _| false).expect_err("guarded");
        assert!(
            err.to_string().contains("reclaiming the stale lock"),
            "{err}"
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("lock")).expect("lock"),
            "pid 999999999\n",
            "the stale lock is left to the reclaimer"
        );
    }

    #[test]
    fn alive_holder_is_never_reclaimed() {
        let dir = tempfile::tempdir().expect("tempdir");
        write_lock_with_pid(dir.path(), 42);
        let err = StateLock::acquire_with(dir.path(), &|| None, &|_, _| true).expect_err("alive");
        assert!(
            err.to_string().contains("another vaultline process"),
            "{err}"
        );
        assert!(
            dir.path().join("lock").exists(),
            "the held lock must survive"
        );
    }

    #[test]
    fn lock_records_the_holder_start_time_when_the_probe_answers() {
        let dir = tempfile::tempdir().expect("tempdir");
        let lock = StateLock::acquire_with(dir.path(), &|| Some("42.17".to_string()), &|_, _| true)
            .expect("acquire");
        let contents = std::fs::read_to_string(dir.path().join("lock")).expect("lock file");
        assert!(
            contents.contains(&format!("pid {}", std::process::id())),
            "{contents}"
        );
        assert!(contents.contains("started 42.17"), "{contents}");
        drop(lock);
    }

    #[test]
    fn a_reused_pid_with_a_different_start_time_is_reclaimed() {
        let dir = tempfile::tempdir().expect("tempdir");
        // The lock records a holder that started at 111; the checker sees
        // the pid ALIVE but its current start time is 222 — the pid was
        // reused by an unrelated process. Reclaimed.
        write_lock_with_pid_and_started(dir.path(), 42, "111");
        let lock = StateLock::acquire_with(dir.path(), &|| None, &|pid, started| {
            assert_eq!(pid, 42);
            assert_eq!(
                started,
                Some("111"),
                "the recorded start time reaches the checker"
            );
            false
        })
        .expect("reclaimed");
        drop(lock);
    }

    #[test]
    fn an_alive_holder_with_the_matching_start_time_is_never_reclaimed() {
        let dir = tempfile::tempdir().expect("tempdir");
        write_lock_with_pid_and_started(dir.path(), 42, "111");
        let err = StateLock::acquire_with(dir.path(), &|| None, &|_, _| true).expect_err("alive");
        assert!(
            err.to_string().contains("another vaultline process"),
            "{err}"
        );
        assert!(dir.path().join("lock").exists());
    }

    #[test]
    fn a_pid_only_lock_falls_back_to_liveness() {
        let dir = tempfile::tempdir().expect("tempdir");
        write_lock_with_pid(dir.path(), 42);
        // The recorded start time is absent (an earlier build's lock):
        // the checker receives None and decides by liveness alone.
        let err = StateLock::acquire_with(dir.path(), &|| None, &|pid, started| {
            assert_eq!(pid, 42);
            assert_eq!(started, None, "no start time recorded");
            true
        })
        .expect_err("alive");
        assert!(err.to_string().contains("another vaultline process"));
    }

    #[test]
    fn unparsable_lock_is_never_reclaimed() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir_all(dir.path()).expect("state dir");
        std::fs::write(dir.path().join("lock"), "garbage").expect("lock file");
        // Even with the checker saying dead, an unreadable pid is no
        // evidence — the strict contract stands.
        let err =
            StateLock::acquire_with(dir.path(), &|| None, &|_, _| false).expect_err("unparsable");
        assert!(
            err.to_string().contains("another vaultline process"),
            "{err}"
        );
        assert!(dir.path().join("lock").exists());
    }
}
