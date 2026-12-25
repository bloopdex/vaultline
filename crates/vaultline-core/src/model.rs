//! The canonical Application Recovery Model (ADR-V0-3).
//!
//! Everything here is **engine-agnostic**. An [`Application`] declares *what*
//! an application needs to be recreated; engine behavior (restic orchestration,
//! ADR-V0-2) and storage I/O are never executed in this crate. The separation
//! between the recovery definition (WHAT) and the storage backend (WHERE) is
//! ADR-V0-4.
//!
//! Every type derives `Serialize`/`Deserialize` so the model doubles as the
//! snapshot-manifest and state-file format. The TOML *configuration* wire
//! format lives in [`crate::config`] and is converted into these types after
//! validation.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// One declarative, versioned description of everything an application needs
/// to be recreated (ADR-V0-3). This is the product's core unit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Application {
    /// Machine name: lowercase alphanumerics and dashes, at most 63 chars.
    pub name: String,
    pub description: Option<String>,
    /// The backup schedule: a 5-field cron expression (minute hour
    /// day-of-month month day-of-week). Validated at configuration time;
    /// executed by `schedule run` and the generated systemd timer.
    #[serde(default)]
    pub schedule: Option<String>,
    pub sources: Vec<Source>,
    pub databases: Vec<Database>,
    pub volumes: Vec<Volume>,
    pub storage: StorageTarget,
    pub retention: RetentionPolicy,
    pub verification: VerificationPolicy,
    pub restore: RestoreProcedure,
    /// Where a full recovery rehearsal executes (verification L6).
    /// Required by validation when the verification level is L6.
    #[serde(default)]
    pub rehearsal: Option<RehearsalTarget>,
    /// The policy this value describes: `schedule`, `retention` and
    /// `verification` above are that policy's. A loaded configuration
    /// describes its default policy and holds every component; a
    /// [`Application::policy_view`] holds only one policy's components.
    #[serde(default = "default_policy_name")]
    pub policy: String,
    /// Every policy in declared order (config v2). Empty means a single
    /// implicit policy named [`Application::policy`] (config v1).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub policies: Vec<Policy>,
    /// Components assigned to a policy other than the default, keyed by
    /// [`component_key`].
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub component_policies: std::collections::BTreeMap<String, String>,
    /// How this policy's backup runs: limit, retries, hooks (D-5).
    #[serde(default)]
    pub execution: Execution,
}

/// How a policy's backup runs (D-5). The defaults are 2.x behavior: no
/// limit on restic, one attempt, no hooks.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Execution {
    /// The limit on the restic backup step, in seconds.
    #[serde(default)]
    pub timeout_secs: Option<u64>,
    #[serde(default)]
    pub retry: Retry,
    #[serde(default)]
    pub hooks: Hooks,
}

/// Retries of a backup that failed for a transient reason
/// (`lock-busy`, `storage-io`, `network`) before producing a snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Retry {
    /// Attempts in all, the first included.
    pub attempts: u32,
    /// The wait before the second attempt; it doubles for each next one.
    pub backoff_secs: u64,
}

impl Default for Retry {
    fn default() -> Self {
        Self {
            attempts: 1,
            backoff_secs: 30,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Hooks {
    #[serde(default)]
    pub pre: Vec<Hook>,
    #[serde(default)]
    pub post: Vec<Hook>,
}

/// A command run before or after a policy's backup: argv, never a shell
/// string.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Hook {
    pub command: Vec<String>,
    #[serde(default)]
    pub timeout_secs: Option<u64>,
    #[serde(default)]
    pub on_failure: OnFailure,
}

/// What a failed hook does to its backup.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OnFailure {
    /// A failed pre hook stops the backup; a failed post hook is
    /// recorded (the backup already happened).
    #[default]
    Abort,
    /// The failure is recorded and the backup goes on.
    Continue,
}

/// The default limit on hooks, quiesce rules and app checks (D-5).
pub const DEFAULT_HOOK_TIMEOUT_SECS: u64 = 600;

/// The policy name of a v1 configuration and of 2.x snapshots.
pub const DEFAULT_POLICY: &str = "default";

pub fn default_policy_name() -> String {
    DEFAULT_POLICY.to_string()
}

/// A named policy (config v2, D-4): when its components are backed up,
/// how long their snapshots are kept, and how they are verified. Each
/// policy's components are captured into their own snapshot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Policy {
    pub name: String,
    #[serde(default)]
    pub schedule: Option<String>,
    pub retention: RetentionPolicy,
    pub verification: VerificationPolicy,
    #[serde(default)]
    pub execution: Execution,
}

/// The key of a component in [`Application::component_policies`]:
/// `source/<name>`, `database/<name>` or `volume/<name>`.
pub fn component_key(kind: &str, name: &str) -> String {
    format!("{kind}/{name}")
}

impl Application {
    /// The policy names in run order: the default first, then the others
    /// in declared order.
    pub fn policy_names(&self) -> Vec<String> {
        let mut names = vec![self.policy.clone()];
        names.extend(
            self.policies
                .iter()
                .map(|p| p.name.clone())
                .filter(|n| *n != self.policy),
        );
        names
    }

    /// The policy a component belongs to.
    pub fn policy_of(&self, kind: &str, name: &str) -> &str {
        self.component_policies
            .get(&component_key(kind, name))
            .map(String::as_str)
            .unwrap_or(&self.policy)
    }

    /// One policy's part of the application: its components, its
    /// settings, and the restore steps that touch its components. A
    /// `wait_healthy` step belongs to the default policy. `None` when the
    /// policy does not exist.
    pub fn policy_view(&self, name: &str) -> Option<Application> {
        let mut view = self.clone();
        if name != self.policy || !self.policies.is_empty() {
            let policy = self.policies.iter().find(|p| p.name == name)?;
            view.schedule = policy.schedule.clone();
            view.retention = policy.retention;
            view.verification = policy.verification.clone();
            view.execution = policy.execution.clone();
        }
        let is_default = name == self.policy;
        view.policy = name.to_string();
        view.sources
            .retain(|s| self.policy_of("source", &s.name) == name);
        view.databases
            .retain(|d| self.policy_of("database", &d.name) == name);
        view.volumes
            .retain(|v| self.policy_of("volume", &v.name) == name);
        view.restore.steps.retain(|step| match step {
            RestoreStep::RestoreFiles { source, .. } => self.policy_of("source", source) == name,
            RestoreStep::RestoreDatabase { database, .. } => {
                self.policy_of("database", database) == name
            }
            RestoreStep::RestoreVolume { volume } => self.policy_of("volume", volume) == name,
            RestoreStep::WaitHealthy { .. } => is_default,
        });
        view.policies.clear();
        view.component_policies.clear();
        Some(view)
    }

    /// The views to run: every policy, or the one named. A policy with no
    /// components is skipped (validation refuses one in a v2 config).
    pub fn policy_views(&self, only: Option<&str>) -> Result<Vec<Application>, String> {
        if let Some(name) = only {
            return self.policy_view(name).map(|v| vec![v]).ok_or_else(|| {
                format!(
                    "application \"{}\" has no policy \"{name}\" (its policies: {})",
                    self.name,
                    self.policy_names().join(", ")
                )
            });
        }
        Ok(self
            .policy_names()
            .iter()
            .filter_map(|n| self.policy_view(n))
            .filter(|v| !(v.sources.is_empty() && v.databases.is_empty() && v.volumes.is_empty()))
            .collect())
    }

    /// Whether this configuration declares more than one policy.
    pub fn has_policies(&self) -> bool {
        self.policies.len() > 1
    }
}

/// The scratch root for L6 rehearsals: the rehearsal restores into
/// `<target>/.vaultline-rehearsal/<snapshot-id>/` with the procedure's
/// path targets remapped under it — never the live paths.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RehearsalTarget {
    pub target: String,
}

/// A named capture source. Names are unique within an application and are the
/// references used by [`RestoreStep::RestoreFiles`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Source {
    pub name: String,
    pub kind: SourceKind,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum SourceKind {
    Files(FileSource),
    Git(GitSource),
    /// A configuration reference: recorded in manifests but **never copied**
    /// into the backup (secrets stay where they are; the recovery procedure
    /// re-provisions them).
    ConfigRef(ConfigRef),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FileSource {
    /// Paths captured verbatim. Resolved on the target host, not locally.
    pub paths: Vec<String>,
    /// Glob patterns excluded from the capture.
    #[serde(default)]
    pub excludes: Vec<String>,
    /// Optional pre-capture quiesce rule (shell-free argv — see the security
    /// model).
    #[serde(default)]
    pub quiesce: Option<Quiesce>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Quiesce {
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    /// Seconds; [`DEFAULT_HOOK_TIMEOUT_SECS`] when absent.
    #[serde(default)]
    pub timeout_secs: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GitSource {
    pub remote: String,
    /// Branch or tag to capture.
    pub reference: String,
    pub capture: GitCapture,
}

/// How a git source enters the backup: a full clone (mirror) or a shallow
/// reference to the remote (the commit recorded, objects fetched on demand).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GitCapture {
    Mirror,
    Reference,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConfigRef {
    pub path: String,
    /// Free-form note about what this reference holds. Redaction contract:
    /// never the content, only the pointer.
    #[serde(default)]
    pub note: Option<String>,
}

/// A database captured through its engine's consistency mechanism — never by
/// copying its files (ADR-V0-3; live files are not consistent copies).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Database {
    pub name: String,
    pub kind: DatabaseType,
    pub connection: DatabaseConnection,
    pub consistency: ConsistencyStrategy,
    /// The limit on the dump, in seconds. None by default: a large dump
    /// can take hours.
    #[serde(default)]
    pub timeout_secs: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DatabaseType {
    PostgreSql,
    MySql,
    MariaDb,
    Sqlite,
}

impl DatabaseType {
    pub fn as_str(&self) -> &'static str {
        match self {
            DatabaseType::PostgreSql => "postgresql",
            DatabaseType::MySql => "mysql",
            DatabaseType::MariaDb => "mariadb",
            DatabaseType::Sqlite => "sqlite",
        }
    }
}

/// Where a secret comes from (D-6). A configuration names exactly one
/// source per secret; the value itself is never in the file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Secret {
    /// An environment variable, by name (`*_env`).
    Env(String),
    /// A systemd credential, read from `$CREDENTIALS_DIRECTORY/<name>`
    /// (`*_credential`).
    Credential(String),
    /// A file holding the value (`*_file`); owner-only on unix.
    File(String),
    /// A command whose standard output is the value (`*_command`).
    Command(Vec<String>),
}

impl Secret {
    /// The variable name of an environment source.
    pub fn env_name(&self) -> Option<&str> {
        match self {
            Secret::Env(name) => Some(name),
            _ => None,
        }
    }

    /// The source in words, never the value.
    pub fn describe(&self) -> String {
        match self {
            Secret::Env(name) => format!("environment variable {name}"),
            Secret::Credential(name) => format!("systemd credential {name}"),
            Secret::File(path) => format!("file {path}"),
            Secret::Command(argv) => {
                format!("command {}", argv.first().map(String::as_str).unwrap_or(""))
            }
        }
    }
}

/// Where credentials live. Secrets are never in configuration files:
/// server databases are addressed by a secret source (D-6); SQLite is
/// addressed by its file path.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum DatabaseConnection {
    /// The connection string (URL), from its secret source.
    Url(Secret),
    /// Local file path (SQLite).
    SqlitePath(String),
}

/// Per-engine consistency strategy. The MVP mechanism is a logical dump
/// (`pg_dump -Fc` for PostgreSQL); physical/PITR strategies are recorded in
/// ADR-V0-3 and arrive in later phases.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ConsistencyStrategy {
    LogicalDump { format: DumpFormat },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DumpFormat {
    /// Compressed, portable dump (PostgreSQL `-Fc` custom format).
    Custom,
    /// Plain SQL dump.
    Sql,
}

/// A volume (Docker volume or host directory) with its capture semantics.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Volume {
    pub name: String,
    pub capture: CaptureSemantics,
    /// The writer container to pause around the capture (pause-first
    /// semantics only — validation rejects it with any other capture).
    #[serde(default)]
    pub container: Option<String>,
    /// The sidecar image to copy the volume out with (sidecar semantics
    /// only — validation rejects it with any other capture). Defaults to
    /// `alpine` when the definition names none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sidecar_image: Option<String>,
}

/// How a volume's bytes are captured (ADR-V0-3): direct through the
/// resolved mountpoint, through a read-only sidecar container, or after
/// pausing the declared writer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CaptureSemantics {
    /// Capture the volume's path directly.
    Direct,
    /// Capture through a read-only sidecar container.
    Sidecar,
    /// Pause the writer first, then capture directly.
    PauseFirst,
}

/// The WHERE of the recovery definition (ADR-V0-4): the repository the
/// snapshot lands in. All credential fields are environment-variable names,
/// never values.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StorageTarget {
    pub kind: StorageKind,
    /// Repository name within the backend. Defaults to the application name.
    #[serde(default)]
    pub repository: Option<String>,
    /// The repository password (restic's encryption key material).
    pub password: Secret,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum StorageKind {
    Local {
        path: String,
    },
    S3Compatible {
        endpoint: String,
        bucket: String,
        #[serde(default)]
        region: Option<String>,
        access_key: Secret,
        secret_key: Secret,
    },
    Sftp {
        host: String,
        port: u16,
        user: String,
        /// Absolute directory on the remote host holding repositories.
        path: String,
        #[serde(default)]
        key_file: Option<String>,
        #[serde(default)]
        known_hosts: Option<String>,
    },
    /// An FTP/FTPS server, reached through restic's rclone backend
    /// (ADR-011).
    Ftp {
        host: String,
        port: u16,
        user: String,
        /// The FTP login password.
        ftp_password: Secret,
        /// Directory on the server holding repositories.
        path: String,
        tls: FtpTls,
    },
}

/// The FTP transport security, always declared explicitly (ADR-011): there
/// is no default, so plaintext is never chosen silently.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FtpTls {
    /// FTPS upgrading the control connection with `AUTH TLS`.
    Explicit,
    /// FTPS on a TLS-only port (usually 990).
    Implicit,
    /// Plaintext FTP: the login and all traffic are unencrypted.
    None,
}

/// Retention is deterministic and explainable: `prune` must state, per
/// snapshot, which rule kept or deleted it (ADR-V0-3). At least one count
/// must be non-zero — an all-zero policy would delete everything.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetentionPolicy {
    pub keep_last: u32,
    pub keep_daily: u32,
    pub keep_weekly: u32,
    pub keep_monthly: u32,
    pub keep_yearly: u32,
}

impl RetentionPolicy {
    /// The rules in words, e.g. `keep_last 3, keep_daily 7` (`keeps
    /// nothing` when none is set).
    pub fn describe(&self) -> String {
        let rules: Vec<String> = [
            ("keep_last", self.keep_last),
            ("keep_daily", self.keep_daily),
            ("keep_weekly", self.keep_weekly),
            ("keep_monthly", self.keep_monthly),
            ("keep_yearly", self.keep_yearly),
        ]
        .iter()
        .filter(|(_, n)| *n > 0)
        .map(|(rule, n)| format!("{rule} {n}"))
        .collect();
        if rules.is_empty() {
            "keeps nothing".into()
        } else {
            rules.join(", ")
        }
    }

    pub fn keeps_anything(&self) -> bool {
        self.keep_last + self.keep_daily + self.keep_weekly + self.keep_monthly + self.keep_yearly
            > 0
    }
}

/// The verification policy: what level must be reached before a snapshot may
/// be reported as healthy, and on what schedule.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VerificationPolicy {
    pub level: VerificationLevel,
    /// Cron expression (validated here; executed by `schedule run` and
    /// the systemd timers, ADR-005).
    #[serde(default)]
    pub schedule: Option<String>,
    /// Executable application-semantic checks (ADR-006): shell-free argv
    /// commands run against the rehearsal (or the restore target with
    /// `restore --verify`). Exit 0 passes; anything else fails the
    /// rehearsal. The environment contract: CWD is the rehearsal root and
    /// `VAULTLINE_REHEARSAL_DIR` names it.
    #[serde(default)]
    pub app_checks: Vec<AppCheck>,
}

/// One executable application check (ADR-006). The command is an argv
/// entry point — a path or a tool name — and the arguments are argv,
/// never a shell string (the security model).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppCheck {
    pub name: String,
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    /// Seconds; [`DEFAULT_HOOK_TIMEOUT_SECS`] when absent.
    #[serde(default)]
    pub timeout_secs: Option<u64>,
}

/// The verification levels — the product's central distinction between
/// "backup created" and "backup proven restorable" (ADR-V0-3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum VerificationLevel {
    /// The backup command succeeded.
    L1,
    /// Repository integrity verified (restic `check`).
    L2,
    /// Snapshot metadata verified.
    L3,
    /// Selected files restorable (restore-to-scratch + compare).
    L4,
    /// Databases restorable (scratch instance + integrity + row counts).
    L5,
    /// Full application recovery test (the disaster-recovery end-to-end).
    L6,
}

impl VerificationLevel {
    /// The numeric level (1..=6), used by the TOML wire format.
    pub fn to_number(self) -> u8 {
        match self {
            VerificationLevel::L1 => 1,
            VerificationLevel::L2 => 2,
            VerificationLevel::L3 => 3,
            VerificationLevel::L4 => 4,
            VerificationLevel::L5 => 5,
            VerificationLevel::L6 => 6,
        }
    }

    pub fn from_number(n: u8) -> Option<Self> {
        match n {
            1 => Some(VerificationLevel::L1),
            2 => Some(VerificationLevel::L2),
            3 => Some(VerificationLevel::L3),
            4 => Some(VerificationLevel::L4),
            5 => Some(VerificationLevel::L5),
            6 => Some(VerificationLevel::L6),
            _ => None,
        }
    }
}

/// The executable, ordered restore procedure (ADR-V0-3): a sequence of steps
/// a fresh install can follow to reconstruct the application.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RestoreProcedure {
    #[serde(default)]
    pub steps: Vec<RestoreStep>,
    /// Cross-platform path mappings: a declared (production) target
    /// prefix is replaced by this host's layout (longest prefix wins,
    /// later entries break ties — CLI entries come last). Applies to the
    /// live restore's path targets, never to the rehearsal mirrors.
    #[serde(default)]
    pub path_map: Vec<PathMapEntry>,
}

/// One `from` → `to` prefix mapping of [`RestoreProcedure::path_map`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PathMapEntry {
    pub from: String,
    pub to: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum RestoreStep {
    /// Restore a source into a target directory.
    RestoreFiles { source: String, target: String },
    /// Restore a database into a (possibly renamed) target database.
    RestoreDatabase {
        database: String,
        #[serde(default)]
        target_database: Option<String>,
    },
    /// Restore a volume's bytes.
    RestoreVolume { volume: String },
    /// Wait until the application's health endpoint answers.
    WaitHealthy { url: String },
}

/// A completed backup: the recorded outcome of one run against one
/// application (ADR-V0-3).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BackupSnapshot {
    /// Vaultline's own snapshot id (opaque, stable).
    pub id: String,
    pub application: String,
    /// UTC time the backup run completed.
    pub timestamp: DateTime<Utc>,
    pub source_manifest: SourceManifest,
    pub database_metadata: Vec<DatabaseSnapshotMeta>,
    /// Redacted configuration metadata — shapes and names only, never values
    /// (the redaction contract).
    pub configuration_metadata: ConfigMetadata,
    /// Reference into the engine's own snapshot space.
    pub engine_snapshot: EngineSnapshotRef,
    pub integrity: IntegrityInfo,
    /// What this snapshot can reconstruct (source and database names).
    pub restore_metadata: RestoreMetadata,
    /// The policy whose components this snapshot holds. 2.x snapshots
    /// have none recorded and belong to `default`.
    #[serde(default = "default_policy_name")]
    pub policy: String,
    /// Source items restic could not read (its exit 3: the snapshot exists
    /// but lacks them — audit H3). Empty for a complete backup.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub incomplete: Vec<String>,
    /// Rebuilt from the repository (`state rebuild`): whether restic read
    /// every source item is not recorded in the snapshot, so completeness
    /// is unknown — never assumed complete (DECISIONS §12.3).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub completeness_unknown: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SourceManifest {
    pub entries: Vec<SourceManifestEntry>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SourceManifestEntry {
    pub name: String,
    pub kind: String,
    /// The path the bytes were captured from, recorded at backup time.
    /// Restores locate the content through this record — never through
    /// the restore host's own resolution (hosts differ; a docker volume
    /// may not even exist on the restore host).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DatabaseSnapshotMeta {
    pub name: String,
    pub engine: DatabaseType,
    /// The consistency mechanism used, e.g. `pg_dump -Fc`.
    pub mechanism: String,
    pub dump_format: DumpFormat,
    /// Where the dump sits inside the engine snapshot (the snapshot-path
    /// form, e.g. `/tmp/.tmpAbC/main.dump`). Restores open exactly this
    /// path; snapshots recorded before 2.0.1 lack it and fall back to the
    /// file-name search.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConfigMetadata {
    /// Free-form summary of what the snapshot's configuration metadata
    /// contains — never actual values.
    pub note: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EngineSnapshotRef {
    /// The engine that produced the snapshot (restic per ADR-V0-2).
    pub engine: String,
    /// The engine's own snapshot identifier.
    pub snapshot_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IntegrityInfo {
    /// Whether the engine's own integrity check passed.
    pub engine_verified: bool,
    /// The highest verification level actually reached for this snapshot.
    pub highest_verified_level: VerificationLevel,
    /// When the highest level was last reached.
    pub verified_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RestoreMetadata {
    /// Names of sources and databases this snapshot can reconstruct.
    pub reconstructs: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_application() -> Application {
        Application {
            name: "thornwa".to_string(),
            description: Some("ThornWA compose stack".to_string()),
            schedule: Some("30 2 * * *".to_string()),
            sources: vec![
                Source {
                    name: "uploads".to_string(),
                    kind: SourceKind::Files(FileSource {
                        paths: vec!["/srv/thornwa/uploads".to_string()],
                        excludes: vec!["**/*.tmp".to_string()],
                        quiesce: None,
                    }),
                },
                Source {
                    name: "env".to_string(),
                    kind: SourceKind::ConfigRef(ConfigRef {
                        path: "/srv/thornwa/.env".to_string(),
                        note: Some("secrets — reference only".to_string()),
                    }),
                },
            ],
            databases: vec![Database {
                name: "main".to_string(),
                kind: DatabaseType::PostgreSql,
                connection: DatabaseConnection::Url(Secret::Env(
                    "THORNWA_DATABASE_URL".to_string(),
                )),
                consistency: ConsistencyStrategy::LogicalDump {
                    format: DumpFormat::Custom,
                },
                timeout_secs: None,
            }],
            volumes: vec![Volume {
                name: "thornwa_pgdata".to_string(),
                capture: CaptureSemantics::Direct,
                container: None,
                sidecar_image: None,
            }],
            storage: StorageTarget {
                kind: StorageKind::Local {
                    path: "/var/backups/thornwa".to_string(),
                },
                repository: None,
                password: Secret::Env("RESTIC_PASSWORD_THORNWA".to_string()),
            },
            retention: RetentionPolicy {
                keep_last: 14,
                keep_daily: 7,
                keep_weekly: 4,
                keep_monthly: 6,
                keep_yearly: 1,
            },
            verification: VerificationPolicy {
                level: VerificationLevel::L3,
                schedule: Some("0 3 * * 7".to_string()),
                app_checks: vec![AppCheck {
                    name: "pg-integrity".to_string(),
                    command: "psql".to_string(),
                    args: vec!["-c".to_string(), "SELECT 1".to_string()],
                    timeout_secs: None,
                }],
            },
            rehearsal: None,
            policy: "default".to_string(),
            policies: Vec::new(),
            component_policies: Default::default(),
            execution: Default::default(),
            restore: RestoreProcedure {
                steps: vec![
                    RestoreStep::RestoreFiles {
                        source: "uploads".to_string(),
                        target: "/srv/thornwa/uploads".to_string(),
                    },
                    RestoreStep::RestoreDatabase {
                        database: "main".to_string(),
                        target_database: Some("thornwa".to_string()),
                    },
                    RestoreStep::WaitHealthy {
                        url: "http://localhost:3000/health".to_string(),
                    },
                ],
                path_map: vec![PathMapEntry {
                    from: "/srv".to_string(),
                    to: "C:/srv".to_string(),
                }],
            },
        }
    }

    #[test]
    fn application_round_trips_through_json() {
        let app = sample_application();
        let json = serde_json::to_string(&app).expect("serialize");
        let back: Application = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(app, back);
    }

    #[test]
    fn verification_level_numbers_round_trip() {
        for n in 1..=6 {
            let level = VerificationLevel::from_number(n).expect("valid level");
            assert_eq!(level.to_number(), n);
        }
        assert!(VerificationLevel::from_number(0).is_none());
        assert!(VerificationLevel::from_number(7).is_none());
    }

    #[test]
    fn verification_levels_are_ordered() {
        assert!(VerificationLevel::L1 < VerificationLevel::L6);
        assert!(VerificationLevel::L4 > VerificationLevel::L2);
    }

    #[test]
    fn retention_keeps_anything() {
        let all_zero = RetentionPolicy {
            keep_last: 0,
            keep_daily: 0,
            keep_weekly: 0,
            keep_monthly: 0,
            keep_yearly: 0,
        };
        assert!(!all_zero.keeps_anything());
        assert!(sample_application().retention.keeps_anything());
    }

    #[test]
    fn database_types_have_stable_names() {
        assert_eq!(DatabaseType::PostgreSql.as_str(), "postgresql");
        assert_eq!(DatabaseType::MariaDb.as_str(), "mariadb");
    }

    #[test]
    fn backup_snapshot_round_trips_through_json() {
        let snapshot = BackupSnapshot {
            id: "snap-1".to_string(),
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
                verified_at: None,
            },
            restore_metadata: RestoreMetadata {
                reconstructs: vec!["uploads".to_string(), "main".to_string()],
            },
            incomplete: Vec::new(),
            completeness_unknown: false,
            policy: "default".to_string(),
        };
        let json = serde_json::to_string(&snapshot).expect("serialize");
        let back: BackupSnapshot = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(snapshot, back);
    }

    #[test]
    fn timestamp_serializes_as_rfc3339() {
        let ts = DateTime::parse_from_rfc3339("2026-09-07T10:00:00Z")
            .expect("rfc3339")
            .to_utc();
        let json = serde_json::to_string(&ts).expect("serialize");
        assert_eq!(json, "\"2026-09-07T10:00:00Z\"");
    }
}
