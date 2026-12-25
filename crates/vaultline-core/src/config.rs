//! Strongly typed YAML configuration (ADR-V0-4: the recovery definition is
//! WHAT; the file it lives in is a presentation detail; ADR-010: that file
//! is YAML since v2.0.0).
//!
//! Strict by construction: `deny_unknown_fields` rejects misspelled keys at
//! parse time, duplicate keys are rejected (YAML's default silently keeps
//! the last), and validation aggregates **all** failures into one report
//! (SOT Section 10.8 — diagnostics explain, never first-error-only).
//!
//! The wire types below mirror the YAML shape; [`validate`] converts a parsed
//! file into the canonical [`crate::model::Application`] after checking every
//! cross-reference and constraint the model assumes.

use std::path::Path;

use serde::Deserialize;

use crate::error::{ErrorKind, Result, ValidationError, VaultlineError, Warning};
use crate::model::{
    Application, CaptureSemantics, ConfigRef, ConsistencyStrategy, DEFAULT_POLICY, Database,
    DatabaseConnection, DatabaseType, DumpFormat, Execution, FileSource, FtpTls, GitCapture,
    GitSource, Hook, Hooks, OnFailure, Policy, Quiesce, RestoreProcedure, RestoreStep,
    RetentionPolicy, Retry, Secret, Source, SourceKind, StorageKind, StorageTarget,
    VerificationLevel, VerificationPolicy, Volume, component_key,
};

/// The newest configuration version this build reads (DECISIONS §5).
pub const CONFIG_VERSION: u32 = 2;

// ---------------------------------------------------------------------------
// Wire types (the YAML shape)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfigFile {
    /// Absent in a 2.x (version 1) file.
    #[serde(default)]
    pub version: Option<u32>,
    pub application: WireApplication,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireApplication {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    /// The backup schedule (5-field cron). Executed by `schedule run` and
    /// the generated systemd timer.
    #[serde(default)]
    pub schedule: Option<String>,
    #[serde(default)]
    pub sources: WireSources,
    #[serde(default)]
    pub databases: Vec<WireDatabase>,
    #[serde(default)]
    pub volumes: Vec<WireVolume>,
    pub storage: WireStorage,
    /// Version 1 only: the single policy's retention.
    #[serde(default)]
    pub retention: Option<WireRetention>,
    /// Version 1 only: the single policy's verification.
    #[serde(default)]
    pub verification: Option<WireVerification>,
    /// Version 2: the named policies, in run order.
    #[serde(default)]
    pub policies: Vec<WirePolicy>,
    /// Version 2: the policy of components that name none. Defaults to
    /// the first declared policy.
    #[serde(default)]
    pub default_policy: Option<String>,
    #[serde(default)]
    pub rehearsal: Option<WireRehearsal>,
    #[serde(default)]
    pub restore: WireRestore,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WirePolicy {
    pub name: String,
    #[serde(default)]
    pub schedule: Option<String>,
    pub retention: WireRetention,
    pub verification: WireVerification,
    /// The limit on the restic backup step (`30s`, `10m`, `2h`).
    #[serde(default)]
    pub timeout: Option<String>,
    #[serde(default)]
    pub retry: Option<WireRetry>,
    #[serde(default)]
    pub hooks: Option<WireHooks>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireRetry {
    #[serde(default)]
    pub attempts: Option<u32>,
    #[serde(default)]
    pub backoff: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireHooks {
    #[serde(default)]
    pub pre: Vec<WireHook>,
    #[serde(default)]
    pub post: Vec<WireHook>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireHook {
    pub command: Vec<String>,
    #[serde(default)]
    pub timeout: Option<String>,
    #[serde(default)]
    pub on_failure: Option<OnFailure>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireSources {
    #[serde(default)]
    pub files: Vec<WireFileSource>,
    #[serde(default)]
    pub git: Vec<WireGitSource>,
    #[serde(default)]
    pub config_refs: Vec<WireConfigRef>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireFileSource {
    pub name: String,
    pub paths: Vec<String>,
    #[serde(default)]
    pub excludes: Vec<String>,
    #[serde(default)]
    pub quiesce: Option<WireQuiesce>,
    /// The policy this component belongs to (version 2 only). Absent:
    /// the application's default policy.
    #[serde(default)]
    pub policy: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireQuiesce {
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub timeout: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireGitSource {
    pub name: String,
    pub remote: String,
    pub reference: String,
    pub capture: WireGitCapture,
    /// The policy this component belongs to (version 2 only). Absent:
    /// the application's default policy.
    #[serde(default)]
    pub policy: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WireGitCapture {
    Mirror,
    Reference,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireConfigRef {
    pub name: String,
    pub path: String,
    #[serde(default)]
    pub note: Option<String>,
    /// The policy this component belongs to (version 2 only). Absent:
    /// the application's default policy.
    #[serde(default)]
    pub policy: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireDatabase {
    pub name: String,
    pub kind: WireDatabaseType,
    #[serde(default)]
    pub url_env: Option<String>,
    #[serde(default)]
    pub url_credential: Option<String>,
    #[serde(default)]
    pub url_file: Option<String>,
    #[serde(default)]
    pub url_command: Option<Vec<String>>,
    #[serde(default)]
    pub path: Option<String>,
    pub consistency: WireConsistency,
    /// The policy this component belongs to (version 2 only). Absent:
    /// the application's default policy.
    #[serde(default)]
    pub policy: Option<String>,
    #[serde(default)]
    pub timeout: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WireDatabaseType {
    PostgreSql,
    MySql,
    MariaDb,
    Sqlite,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireConsistency {
    pub logical: WireLogicalDump,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireLogicalDump {
    pub format: WireDumpFormat,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WireDumpFormat {
    Custom,
    Sql,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireVolume {
    pub name: String,
    pub capture: WireCaptureSemantics,
    /// The writer container to pause around the capture (pause-first
    /// only — validation rejects it with any other capture).
    #[serde(default)]
    pub container: Option<String>,
    /// The sidecar image to copy the volume out with (sidecar only —
    /// validation rejects it with any other capture). Defaults to
    /// `alpine` when absent.
    #[serde(default)]
    pub image: Option<String>,
    /// The policy this component belongs to (version 2 only). Absent:
    /// the application's default policy.
    #[serde(default)]
    pub policy: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WireCaptureSemantics {
    Direct,
    Sidecar,
    PauseFirst,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireStorage {
    pub kind: WireStorageKind,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub endpoint: Option<String>,
    #[serde(default)]
    pub bucket: Option<String>,
    #[serde(default)]
    pub region: Option<String>,
    #[serde(default)]
    pub access_key_env: Option<String>,
    #[serde(default)]
    pub access_key_credential: Option<String>,
    #[serde(default)]
    pub access_key_file: Option<String>,
    #[serde(default)]
    pub access_key_command: Option<Vec<String>>,
    #[serde(default)]
    pub secret_key_env: Option<String>,
    #[serde(default)]
    pub secret_key_credential: Option<String>,
    #[serde(default)]
    pub secret_key_file: Option<String>,
    #[serde(default)]
    pub secret_key_command: Option<Vec<String>>,
    #[serde(default)]
    pub host: Option<String>,
    #[serde(default)]
    pub port: Option<u16>,
    #[serde(default)]
    pub user: Option<String>,
    #[serde(default)]
    pub key_file: Option<String>,
    #[serde(default)]
    pub known_hosts: Option<String>,
    #[serde(default)]
    pub ftp_password_env: Option<String>,
    #[serde(default)]
    pub ftp_password_credential: Option<String>,
    #[serde(default)]
    pub ftp_password_file: Option<String>,
    #[serde(default)]
    pub ftp_password_command: Option<Vec<String>>,
    #[serde(default)]
    pub tls: Option<WireFtpTls>,
    #[serde(default)]
    pub repository: Option<String>,
    #[serde(default)]
    pub password_env: Option<String>,
    #[serde(default)]
    pub password_credential: Option<String>,
    #[serde(default)]
    pub password_file: Option<String>,
    #[serde(default)]
    pub password_command: Option<Vec<String>>,
}

/// One secret's four possible sources as written (D-6):
/// `<name>_env`, `<name>_credential`, `<name>_file`, `<name>_command`.
pub struct WireSecret<'a> {
    /// The field prefix, e.g. `application.storage.password`.
    pub path: String,
    pub env: &'a Option<String>,
    pub credential: &'a Option<String>,
    pub file: &'a Option<String>,
    pub command: &'a Option<Vec<String>>,
}

impl WireSecret<'_> {
    pub fn given(&self) -> bool {
        self.env.is_some()
            || self.credential.is_some()
            || self.file.is_some()
            || self.command.is_some()
    }

    /// The source, or `None` (absent or invalid; the errors say which).
    /// Values are never quoted in errors: a secret may have been typed
    /// where its source belongs.
    pub fn read(&self, errors: &mut Vec<ValidationError>) -> Option<Secret> {
        let p = &self.path;
        let given: Vec<&str> = [
            ("_env", self.env.is_some()),
            ("_credential", self.credential.is_some()),
            ("_file", self.file.is_some()),
            ("_command", self.command.is_some()),
        ]
        .iter()
        .filter(|(_, set)| *set)
        .map(|(suffix, _)| *suffix)
        .collect();
        if given.len() > 1 {
            errors.push(ValidationError::new(
                format!("{p}{}", given[0]),
                format!(
                    "gives {} sources ({}); exactly one source per secret is allowed",
                    given.len(),
                    given
                        .iter()
                        .map(|s| format!("{}{s}", p.rsplit('.').next().unwrap_or(p)))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            ));
            return None;
        }
        let mut invalid = |suffix: &str, message: &str| {
            errors.push(ValidationError::new(format!("{p}{suffix}"), message));
            None
        };
        if let Some(name) = self.env {
            if !is_env_name(name) {
                return invalid(
                    "_env",
                    "must be an environment variable NAME (letters, digits, underscore; not starting with a digit) — the value was not shown in case it is a secret; put the secret in the environment and name the variable here",
                );
            }
            return Some(Secret::Env(name.clone()));
        }
        if let Some(name) = self.credential {
            let valid = !name.is_empty()
                && name != "."
                && name != ".."
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
            if !valid {
                return invalid(
                    "_credential",
                    "must be a systemd credential name (letters, digits, '.', '_', '-'); the value was not shown",
                );
            }
            return Some(Secret::Credential(name.clone()));
        }
        if let Some(path) = self.file {
            if !Path::new(path).is_absolute() {
                return invalid(
                    "_file",
                    "must be an absolute path to the file holding the secret",
                );
            }
            return Some(Secret::File(path.clone()));
        }
        if let Some(argv) = self.command {
            if argv.first().is_none_or(|program| program.is_empty()) {
                return invalid(
                    "_command",
                    "must be a non-empty argument list, e.g. [\"pass\", \"show\", \"backup\"]; its standard output is the secret",
                );
            }
            return Some(Secret::Command(argv.clone()));
        }
        None
    }
}

impl WireStorage {
    pub fn password(&self) -> WireSecret<'_> {
        WireSecret {
            path: "application.storage.password".into(),
            env: &self.password_env,
            credential: &self.password_credential,
            file: &self.password_file,
            command: &self.password_command,
        }
    }

    pub fn access_key(&self) -> WireSecret<'_> {
        WireSecret {
            path: "application.storage.access_key".into(),
            env: &self.access_key_env,
            credential: &self.access_key_credential,
            file: &self.access_key_file,
            command: &self.access_key_command,
        }
    }

    pub fn secret_key(&self) -> WireSecret<'_> {
        WireSecret {
            path: "application.storage.secret_key".into(),
            env: &self.secret_key_env,
            credential: &self.secret_key_credential,
            file: &self.secret_key_file,
            command: &self.secret_key_command,
        }
    }

    pub fn ftp_password(&self) -> WireSecret<'_> {
        WireSecret {
            path: "application.storage.ftp_password".into(),
            env: &self.ftp_password_env,
            credential: &self.ftp_password_credential,
            file: &self.ftp_password_file,
            command: &self.ftp_password_command,
        }
    }
}

impl WireDatabase {
    fn url(&self, index: usize) -> WireSecret<'_> {
        WireSecret {
            path: format!("application.databases[{index}].url"),
            env: &self.url_env,
            credential: &self.url_credential,
            file: &self.url_file,
            command: &self.url_command,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WireStorageKind {
    Local,
    S3,
    Sftp,
    Ftp,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WireFtpTls {
    Explicit,
    Implicit,
    None,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireRetention {
    #[serde(default)]
    pub keep_last: u32,
    #[serde(default)]
    pub keep_daily: u32,
    #[serde(default)]
    pub keep_weekly: u32,
    #[serde(default)]
    pub keep_monthly: u32,
    #[serde(default)]
    pub keep_yearly: u32,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireVerification {
    pub level: u8,
    #[serde(default)]
    pub schedule: Option<String>,
    #[serde(default)]
    pub app_checks: Vec<WireAppCheck>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireAppCheck {
    pub name: String,
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub timeout: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireRehearsal {
    pub target: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireRestore {
    #[serde(default)]
    pub steps: Vec<WireRestoreStep>,
    /// Cross-platform path mappings (longest prefix wins; later
    /// entries break ties).
    #[serde(default)]
    pub path_map: Vec<WirePathMapEntry>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WirePathMapEntry {
    pub from: String,
    pub to: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireRestoreStep {
    RestoreFiles {
        source: String,
        target: String,
    },
    RestoreDatabase {
        database: String,
        #[serde(default)]
        target_database: Option<String>,
    },
    RestoreVolume {
        volume: String,
    },
    WaitHealthy {
        url: String,
    },
}

// ---------------------------------------------------------------------------
// Parsing and validation
// ---------------------------------------------------------------------------

/// Parse a configuration string into wire form. Unknown fields, type
/// mismatches, and YAML syntax errors all surface here with the parser's
/// line/column span. Duplicate keys are rejected with `duplicate_key_policy
/// = Error` (YAML's default silently keeps the last; the TOML format this
/// replaced rejected them, and the strictness is kept — ADR-010).
pub fn parse_str(contents: &str) -> Result<ConfigFile> {
    let config =
        noyalib::ParserConfig::new().duplicate_key_policy(noyalib::DuplicateKeyPolicy::Error);
    noyalib::from_str_with_config(contents, &config).map_err(|e| {
        VaultlineError::with_source(ErrorKind::Config, "invalid YAML configuration", e)
    })
}

/// The result of validating a configuration file: either a converted
/// [`Application`] (errors empty) or the full aggregated failure report.
#[derive(Debug)]
pub struct ValidationOutcome {
    /// The configuration version (1 when the file names none).
    pub version: u32,
    pub application: Option<Application>,
    pub errors: Vec<ValidationError>,
    pub warnings: Vec<Warning>,
}

impl ValidationOutcome {
    pub fn is_valid(&self) -> bool {
        self.errors.is_empty()
    }
}

/// Whether a declared path is absolute on its host: a leading `/`, or a
/// Windows drive prefix (`C:/...` — the dogfooding finding 2026-09-08:
/// the earlier check warned on drive-absolute paths as "relative").
fn is_absolute_host_path(path: &str) -> bool {
    path.starts_with('/') || (path.len() >= 2 && path.as_bytes()[1] == b':')
}

/// Validate a parsed configuration file. **Every** failure is collected —
/// callers print the whole list, never just the first.
/// A duration as written in the configuration: a positive whole number
/// of seconds, minutes or hours (`30s`, `10m`, `2h`), in seconds.
pub fn parse_duration(text: &str) -> std::result::Result<u64, String> {
    let bad = || {
        format!("\"{text}\" is not a duration: write a whole number with s, m or h (30s, 10m, 2h)")
    };
    let (number, unit) = text.split_at(text.len().saturating_sub(1));
    let factor = match unit {
        "s" => 1,
        "m" => 60,
        "h" => 3600,
        _ => return Err(bad()),
    };
    match number.parse::<u64>() {
        Ok(n) if n > 0 && number.bytes().all(|b| b.is_ascii_digit()) => {
            n.checked_mul(factor).ok_or_else(bad)
        }
        _ => Err(bad()),
    }
}

/// Parse an optional duration field, recording an error at `path`.
fn duration_field(
    value: Option<&String>,
    path: impl Into<String>,
    errors: &mut Vec<ValidationError>,
) -> Option<u64> {
    let text = value?;
    match parse_duration(text) {
        Ok(secs) => Some(secs),
        Err(message) => {
            errors.push(ValidationError::new(path, message));
            None
        }
    }
}

pub fn validate(config: ConfigFile) -> ValidationOutcome {
    let mut errors: Vec<ValidationError> = Vec::new();
    let mut warnings: Vec<Warning> = Vec::new();

    validate_application_name(&config.application.name)
        .err()
        .into_iter()
        .for_each(|e| errors.push(e));

    let app = &config.application;

    // The version (DECISIONS §5): absent is 1, the 2.x format.
    let version = config.version.unwrap_or(1);
    if version == 0 || version > CONFIG_VERSION {
        errors.push(ValidationError::new(
            "version",
            if version > CONFIG_VERSION {
                format!(
                    "version {version} is newer than this Vaultline reads (1 and {CONFIG_VERSION}) — upgrade Vaultline"
                )
            } else {
                format!("version {version} does not exist (the versions are 1 and {CONFIG_VERSION})")
            },
        ));
    }

    // Step limits on components (D-5).
    for (i, s) in app.sources.files.iter().enumerate() {
        if let Some(q) = &s.quiesce {
            duration_field(
                q.timeout.as_ref(),
                format!("application.sources.files[{i}].quiesce.timeout"),
                &mut errors,
            );
        }
    }
    for (i, db) in app.databases.iter().enumerate() {
        duration_field(
            db.timeout.as_ref(),
            format!("application.databases[{i}].timeout"),
            &mut errors,
        );
    }

    // Capture targets: an application with nothing to back up is a mistake.
    let source_count =
        app.sources.files.len() + app.sources.git.len() + app.sources.config_refs.len();
    if source_count + app.databases.len() + app.volumes.len() == 0 {
        errors.push(ValidationError::new(
            "application",
            "nothing to back up: declare at least one source, database, or volume",
        ));
    }

    // Source names: unique across all source kinds — restore steps reference
    // them by name.
    let mut source_names = std::collections::HashSet::new();
    let mut collect_source_name =
        |index: usize, kind: &str, name: &str, errors: &mut Vec<ValidationError>| {
            if name.is_empty() {
                errors.push(ValidationError::new(
                    format!("application.sources.{kind}[{index}].name"),
                    "must not be empty",
                ));
            } else if !source_names.insert(name.to_string()) {
                errors.push(ValidationError::new(
                    format!("application.sources.{kind}[{index}].name"),
                    format!("duplicate source name \"{name}\""),
                ));
            }
        };

    for (i, source) in app.sources.files.iter().enumerate() {
        collect_source_name(i, "files", &source.name, &mut errors);
        if source.paths.is_empty() {
            errors.push(ValidationError::new(
                format!("application.sources.files[{i}].paths"),
                "must contain at least one path",
            ));
        }
        for (j, path) in source.paths.iter().enumerate() {
            if path.is_empty() {
                errors.push(ValidationError::new(
                    format!("application.sources.files[{i}].paths[{j}]"),
                    "must not be empty",
                ));
            } else if !is_absolute_host_path(path) {
                warnings.push(Warning::new(format!(
                    "application.sources.files[{i}].paths[{j}]: \"{path}\" is relative — it is resolved on the target host, not locally"
                )));
            }
        }
    }
    for (i, source) in app.sources.git.iter().enumerate() {
        collect_source_name(i, "git", &source.name, &mut errors);
        if source.remote.is_empty() {
            errors.push(ValidationError::new(
                format!("application.sources.git[{i}].remote"),
                "must not be empty",
            ));
        }
        if source.reference.is_empty() {
            errors.push(ValidationError::new(
                format!("application.sources.git[{i}].reference"),
                "must not be empty",
            ));
        }
    }
    for (i, source) in app.sources.config_refs.iter().enumerate() {
        collect_source_name(i, "config_refs", &source.name, &mut errors);
        if source.path.is_empty() {
            errors.push(ValidationError::new(
                format!("application.sources.config_refs[{i}].path"),
                "must not be empty",
            ));
        }
    }

    // Databases: unique names, per-engine connection rules, per-engine dump
    // format rules (SQLite's backup API only produces a plain SQL file).
    let mut database_names = std::collections::HashSet::new();
    for (i, db) in app.databases.iter().enumerate() {
        if db.name.is_empty() {
            errors.push(ValidationError::new(
                format!("application.databases[{i}].name"),
                "must not be empty",
            ));
        } else if !database_names.insert(db.name.clone()) {
            errors.push(ValidationError::new(
                format!("application.databases[{i}].name"),
                format!("duplicate database name \"{}\"", db.name),
            ));
        }

        let base = format!("application.databases[{i}]");
        match db.kind {
            WireDatabaseType::PostgreSql | WireDatabaseType::MySql | WireDatabaseType::MariaDb => {
                let url = db.url(i);
                if url.given() {
                    url.read(&mut errors);
                } else {
                    errors.push(ValidationError::new(
                        format!("{base}.url_env"),
                        "server databases require the connection string's source: url_env, url_credential, url_file or url_command",
                    ));
                }
                if db.path.is_some() {
                    errors.push(ValidationError::new(
                        format!("{base}.path"),
                        "path is only valid for sqlite databases",
                    ));
                }
            }
            WireDatabaseType::Sqlite => {
                if db.path.as_deref().unwrap_or("").is_empty() {
                    errors.push(ValidationError::new(
                        format!("{base}.path"),
                        "sqlite databases require the file path",
                    ));
                }
                if db.url(i).given() {
                    errors.push(ValidationError::new(
                        format!("{base}.url_env"),
                        "a connection string source (url_*) is not valid for sqlite databases",
                    ));
                }
                if matches!(db.consistency.logical.format, WireDumpFormat::Custom) {
                    errors.push(ValidationError::new(
                        format!("{base}.consistency.logical.format"),
                        "sqlite is captured with its backup API; format must be \"sql\"",
                    ));
                }
            }
        }
    }

    // Volumes: unique names (their identity IS their name).
    let mut volume_names = std::collections::HashSet::new();
    for (i, volume) in app.volumes.iter().enumerate() {
        if volume.name.is_empty() {
            errors.push(ValidationError::new(
                format!("application.volumes[{i}].name"),
                "must not be empty",
            ));
        } else if !volume_names.insert(volume.name.clone()) {
            errors.push(ValidationError::new(
                format!("application.volumes[{i}].name"),
                format!("duplicate volume name \"{}\"", volume.name),
            ));
        }
        // Pause-first needs its writer; a container on any other capture
        // is a meaningless field (rejected, never silently ignored).
        match (&volume.capture, volume.container.as_deref()) {
            (WireCaptureSemantics::PauseFirst, None | Some("")) => {
                errors.push(ValidationError::new(
                    format!("application.volumes[{i}].container"),
                    "pause-first capture requires the writer container to pause",
                ));
            }
            (WireCaptureSemantics::Direct | WireCaptureSemantics::Sidecar, Some(_)) => {
                errors.push(ValidationError::new(
                    format!("application.volumes[{i}].container"),
                    "container is only meaningful with capture = \"pause-first\"",
                ));
            }
            _ => {}
        }
        // The sidecar image is a sidecar-only override (defaults to
        // `alpine`); on any other capture it is a meaningless field.
        match (&volume.capture, volume.image.as_deref()) {
            (WireCaptureSemantics::Sidecar, Some("")) => {
                errors.push(ValidationError::new(
                    format!("application.volumes[{i}].image"),
                    "the sidecar image must not be empty",
                ));
            }
            (WireCaptureSemantics::Direct | WireCaptureSemantics::PauseFirst, Some(_)) => {
                errors.push(ValidationError::new(
                    format!("application.volumes[{i}].image"),
                    "image is only meaningful with capture = \"sidecar\"",
                ));
            }
            _ => {}
        }
    }

    // Storage: per-kind required fields. Each secret has exactly one
    // source (D-6). A literal secret typed where a variable NAME belongs
    // would otherwise be echoed by "environment variable <secret> is not
    // set" (audit M5): sources are checked without quoting them.
    let password = app.storage.password();
    if password.given() {
        password.read(&mut errors);
    } else {
        errors.push(ValidationError::new(
            "application.storage.password_env",
            "the repository password needs exactly one source: password_env, password_credential, password_file or password_command (never a literal)",
        ));
    }
    if app
        .storage
        .region
        .as_deref()
        .is_some_and(|v| !v.is_empty() && !is_env_name(v))
    {
        errors.push(ValidationError::new(
            "application.storage.region",
            "must be an environment variable NAME (letters, digits, underscore; not starting with a digit) — the value was not shown in case it is a secret; put the secret in the environment and name the variable here",
        ));
    }
    match app.storage.kind {
        WireStorageKind::Local => {
            if app.storage.path.as_deref().unwrap_or("").is_empty() {
                errors.push(ValidationError::new(
                    "application.storage.path",
                    "local storage requires a path",
                ));
            }
        }
        WireStorageKind::S3 => {
            for (field, value) in [
                ("endpoint", &app.storage.endpoint),
                ("bucket", &app.storage.bucket),
            ] {
                if value.as_deref().unwrap_or("").is_empty() {
                    errors.push(ValidationError::new(
                        format!("application.storage.{field}"),
                        format!("s3 storage requires {field}"),
                    ));
                }
            }
            for key in [app.storage.access_key(), app.storage.secret_key()] {
                if key.given() {
                    key.read(&mut errors);
                } else {
                    let name = key.path.rsplit('.').next().unwrap_or_default().to_string();
                    errors.push(ValidationError::new(
                        format!("{}_env", key.path),
                        format!("s3 storage requires {name}_env (or {name}_credential, {name}_file, {name}_command)"),
                    ));
                }
            }
            if is_plaintext_s3(app.storage.endpoint.as_deref()) {
                warnings.push(Warning::new(PLAINTEXT_S3_WARNING));
            }
        }
        WireStorageKind::Sftp => {
            if app.storage.host.as_deref().unwrap_or("").is_empty() {
                errors.push(ValidationError::new(
                    "application.storage.host",
                    "sftp storage requires host",
                ));
            }
            check_remote_host(app.storage.host.as_deref(), &mut errors);
            if app.storage.user.as_deref().unwrap_or("").is_empty() {
                errors.push(ValidationError::new(
                    "application.storage.user",
                    "sftp storage requires user",
                ));
            }
            if app.storage.path.as_deref().unwrap_or("").is_empty() {
                errors.push(ValidationError::new(
                    "application.storage.path",
                    "sftp storage requires path (the remote directory holding repositories)",
                ));
            }
            match app.storage.port {
                None | Some(0) => errors.push(ValidationError::new(
                    "application.storage.port",
                    "sftp storage requires a port between 1 and 65535",
                )),
                Some(_) => {}
            }
            // The ssh arguments are passed through restic's sftp.args
            // tokenizer, which wraps paths in single quotes and has no
            // escape inside quotes — quote and newline characters in a
            // path are unrepresentable there (ADR-002 amendment part 3).
            for (field, value) in [
                ("key_file", &app.storage.key_file),
                ("known_hosts", &app.storage.known_hosts),
            ] {
                let Some(path) = value else { continue };
                if path.is_empty() {
                    errors.push(ValidationError::new(
                        format!("application.storage.{field}"),
                        "must not be empty",
                    ));
                } else if path.contains(['\'', '"', '\r', '\n']) {
                    errors.push(ValidationError::new(
                        format!("application.storage.{field}"),
                        "must not contain quote or newline characters (restic's sftp.args tokenizer cannot represent them)",
                    ));
                }
            }
        }
        WireStorageKind::Ftp => {
            let s = &app.storage;
            let ftp_password = s.ftp_password();
            if ftp_password.given() {
                ftp_password.read(&mut errors);
            } else {
                errors.push(ValidationError::new(
                    "application.storage.ftp_password_env",
                    "ftp storage requires ftp_password_env (or ftp_password_credential, ftp_password_file, ftp_password_command)",
                ));
            }
            for (field, value) in [("host", &s.host), ("user", &s.user), ("path", &s.path)] {
                if value.as_deref().unwrap_or("").is_empty() {
                    errors.push(ValidationError::new(
                        format!("application.storage.{field}"),
                        format!("ftp storage requires {field}"),
                    ));
                }
            }
            check_remote_host(s.host.as_deref(), &mut errors);
            // user and path travel quoted inside rclone's connection string
            // (ADR-011): a double quote cannot be represented there, and a
            // CR/LF would reach the FTP control connection.
            for (field, value) in [("user", &s.user), ("path", &s.path)] {
                if value
                    .as_deref()
                    .is_some_and(|v| v.contains('"') || v.chars().any(char::is_control))
                {
                    errors.push(ValidationError::new(
                        format!("application.storage.{field}"),
                        "must not contain double quotes or control characters",
                    ));
                }
            }
            if matches!(s.port, None | Some(0)) {
                errors.push(ValidationError::new(
                    "application.storage.port",
                    "ftp storage requires a port between 1 and 65535 (usually 21; 990 for implicit FTPS)",
                ));
            }
            match s.tls {
                None => errors.push(ValidationError::new(
                    "application.storage.tls",
                    "ftp storage requires tls: explicit (FTPS, recommended), implicit (FTPS on a TLS-only port, usually 990), or none (plaintext: the FTP password and all traffic cross the network unencrypted)",
                )),
                Some(WireFtpTls::None) => warnings.push(Warning::new(PLAINTEXT_FTP_WARNING)),
                Some(_) => {}
            }
            // SSH-only fields would silently do nothing here — a declared
            // known_hosts must never look like protection it is not.
            for (field, value) in [("key_file", &s.key_file), ("known_hosts", &s.known_hosts)] {
                if value.is_some() {
                    errors.push(ValidationError::new(
                        format!("application.storage.{field}"),
                        "is only meaningful with kind: sftp (FTPS verifies the server's TLS certificate against the system trust store)",
                    ));
                }
            }
        }
    }
    if !matches!(app.storage.kind, WireStorageKind::Ftp) {
        for (field, present) in [
            ("ftp_password_env", app.storage.ftp_password().given()),
            ("tls", app.storage.tls.is_some()),
        ] {
            if present {
                errors.push(ValidationError::new(
                    format!("application.storage.{field}"),
                    "is only meaningful with kind: ftp",
                ));
            }
        }
    }

    // Policies (D-4). A version 1 file has one implicit policy, `default`,
    // made of its top-level schedule, retention and verification.
    let mut inputs: Vec<PolicyInput> = Vec::new();
    let mut component_policies = std::collections::BTreeMap::new();
    let mut default_policy = DEFAULT_POLICY.to_string();
    let components = component_refs(app);
    if version >= 2 {
        for (field, present) in [
            ("schedule", app.schedule.is_some()),
            ("retention", app.retention.is_some()),
            ("verification", app.verification.is_some()),
        ] {
            if present {
                errors.push(ValidationError::new(
                    format!("application.{field}"),
                    "is not allowed in a version 2 configuration — declare it in a policy under application.policies",
                ));
            }
        }
        if app.policies.is_empty() {
            errors.push(ValidationError::new(
                "application.policies",
                "a version 2 configuration declares at least one policy",
            ));
        }
        let mut names = std::collections::HashSet::new();
        for (i, policy) in app.policies.iter().enumerate() {
            let base = format!("application.policies[{i}]");
            if !is_valid_name(&policy.name) {
                errors.push(ValidationError::new(
                    format!("{base}.name"),
                    "must be 1-63 characters, lowercase alphanumerics and dashes, starting and ending with an alphanumeric",
                ));
            } else if !names.insert(policy.name.as_str()) {
                errors.push(ValidationError::new(
                    format!("{base}.name"),
                    format!("duplicate policy name \"{}\"", policy.name),
                ));
            }
            inputs.push(PolicyInput {
                name: policy.name.clone(),
                base,
                schedule: policy.schedule.as_ref(),
                retention: &policy.retention,
                verification: &policy.verification,
                policy: Some(policy),
            });
        }
        if let Some(name) = app
            .default_policy
            .as_ref()
            .or(app.policies.first().map(|p| &p.name))
        {
            default_policy = name.clone();
        }
        if app.default_policy.is_some() && !names.contains(default_policy.as_str()) {
            errors.push(ValidationError::new(
                "application.default_policy",
                format!("names no declared policy \"{default_policy}\""),
            ));
        }
        let mut used = std::collections::HashSet::new();
        for component in &components {
            let policy = component.policy.unwrap_or(&default_policy);
            if component.policy.is_some() && !names.contains(policy.as_str()) {
                errors.push(ValidationError::new(
                    component.path.clone(),
                    format!("names no declared policy \"{policy}\""),
                ));
            }
            used.insert(policy.clone());
            if *policy != default_policy {
                component_policies.insert(
                    component_key(component.kind, component.name),
                    policy.clone(),
                );
            }
        }
        for (i, policy) in app.policies.iter().enumerate() {
            if !used.contains(&policy.name) {
                errors.push(ValidationError::new(
                    format!("application.policies[{i}]"),
                    format!(
                        "policy \"{}\" has no sources, databases or volumes — assign one with `policy: {}`, or remove the policy",
                        policy.name, policy.name
                    ),
                ));
            }
        }
    } else {
        let needs_v2 =
            "requires `version: 2` (run `vaultline config migrate` to convert this file)";
        if !app.policies.is_empty() {
            errors.push(ValidationError::new("application.policies", needs_v2));
        }
        if app.default_policy.is_some() {
            errors.push(ValidationError::new("application.default_policy", needs_v2));
        }
        for component in components.iter().filter(|c| c.policy.is_some()) {
            errors.push(ValidationError::new(component.path.clone(), needs_v2));
        }
        for (field, present) in [
            ("retention", app.retention.is_some()),
            ("verification", app.verification.is_some()),
        ] {
            if !present {
                errors.push(ValidationError::new(
                    format!("application.{field}"),
                    "is required",
                ));
            }
        }
        if let (Some(retention), Some(verification)) = (&app.retention, &app.verification) {
            inputs.push(PolicyInput {
                name: DEFAULT_POLICY.to_string(),
                base: "application".to_string(),
                schedule: app.schedule.as_ref(),
                retention,
                verification,
                policy: None,
            });
        }
    }
    let policies: Vec<Option<Policy>> = inputs
        .iter()
        .map(|input| validate_policy(input, app.rehearsal.is_some(), &mut errors, &mut warnings))
        .collect();

    if let Some(rehearsal) = &app.rehearsal
        && rehearsal.target.trim().is_empty()
    {
        errors.push(ValidationError::new(
            "application.rehearsal.target",
            "must not be empty",
        ));
    }

    // Restore steps: every reference must resolve to a declared name.
    let source_names_for_restore = source_names;
    for (i, step) in app.restore.steps.iter().enumerate() {
        let base = format!("application.restore.steps[{i}]");
        match step {
            WireRestoreStep::RestoreFiles { source, target } => {
                if !source_names_for_restore.contains(source) {
                    errors.push(ValidationError::new(
                        format!("{base}.restore_files.source"),
                        format!("unknown source \"{source}\""),
                    ));
                }
                if target.is_empty() {
                    errors.push(ValidationError::new(
                        format!("{base}.restore_files.target"),
                        "must not be empty",
                    ));
                }
            }
            WireRestoreStep::RestoreDatabase {
                database,
                target_database,
            } => {
                if !database_names.contains(database) {
                    errors.push(ValidationError::new(
                        format!("{base}.restore_database.database"),
                        format!("unknown database \"{database}\""),
                    ));
                }
                if target_database.as_deref().is_some_and(|t| t.is_empty()) {
                    errors.push(ValidationError::new(
                        format!("{base}.restore_database.target_database"),
                        "must not be empty",
                    ));
                }
            }
            WireRestoreStep::RestoreVolume { volume } => {
                if !volume_names.contains(volume) {
                    errors.push(ValidationError::new(
                        format!("{base}.restore_volume.volume"),
                        format!("unknown volume \"{volume}\""),
                    ));
                }
            }
            WireRestoreStep::WaitHealthy { url } => {
                if url.is_empty() {
                    errors.push(ValidationError::new(
                        format!("{base}.wait_healthy.url"),
                        "must not be empty",
                    ));
                } else if url.starts_with("https://") {
                    // A warning, not an error: every command validates,
                    // and a restore-only URL must not stop backups.
                    warnings.push(Warning::new(format!(
                        "{base}.wait_healthy.url: https health checks are not supported (no TLS client); the restore will refuse \"{url}\" — use the application's plain http:// endpoint"
                    )));
                }
            }
        }
    }

    // Path map: non-empty halves, unique `from` prefixes (duplicates
    // would make the tie-break order-dependent instead of explicit).
    let mut seen_from = std::collections::HashSet::new();
    for (i, entry) in app.restore.path_map.iter().enumerate() {
        let base = format!("application.restore.path_map[{i}]");
        if entry.from.is_empty() {
            errors.push(ValidationError::new(
                format!("{base}.from"),
                "must not be empty",
            ));
        } else if !seen_from.insert(entry.from.as_str()) {
            errors.push(ValidationError::new(
                format!("{base}.from"),
                format!("duplicate from prefix \"{}\"", entry.from),
            ));
        }
        if entry.to.is_empty() {
            errors.push(ValidationError::new(
                format!("{base}.to"),
                "must not be empty",
            ));
        }
    }

    let application = if errors.is_empty() {
        Some(convert(
            &config.application,
            policies
                .into_iter()
                .map(|p| p.expect("validated"))
                .collect(),
            default_policy,
            component_policies,
        ))
    } else {
        None
    };

    ValidationOutcome {
        version,
        application,
        errors,
        warnings,
    }
}

/// The warning every run prints for a version 1 file (DECISIONS §5).
pub fn v1_warning(path: &Path) -> String {
    format!(
        "{} is a version 1 (Vaultline 2.x) configuration: Vaultline 3 reads it unchanged, as one policy named \"default\". Run `vaultline config migrate --config {}` to convert it to version 2",
        path.display(),
        path.display()
    )
}

/// One policy's settings as written, before validation.
struct PolicyInput<'a> {
    name: String,
    /// The path prefix for diagnostics: `application` (version 1) or
    /// `application.policies[i]`.
    base: String,
    schedule: Option<&'a String>,
    retention: &'a WireRetention,
    verification: &'a WireVerification,
    /// `timeout`, `retry`, `hooks` (version 2 policies only).
    policy: Option<&'a WirePolicy>,
}

/// A component that can name a policy.
struct ComponentRef<'a> {
    kind: &'static str,
    name: &'a str,
    policy: Option<&'a String>,
    path: String,
}

fn component_refs(app: &WireApplication) -> Vec<ComponentRef<'_>> {
    let mut refs = Vec::new();
    for (i, s) in app.sources.files.iter().enumerate() {
        refs.push(ComponentRef {
            kind: "source",
            name: &s.name,
            policy: s.policy.as_ref(),
            path: format!("application.sources.files[{i}].policy"),
        });
    }
    for (i, s) in app.sources.git.iter().enumerate() {
        refs.push(ComponentRef {
            kind: "source",
            name: &s.name,
            policy: s.policy.as_ref(),
            path: format!("application.sources.git[{i}].policy"),
        });
    }
    for (i, s) in app.sources.config_refs.iter().enumerate() {
        refs.push(ComponentRef {
            kind: "source",
            name: &s.name,
            policy: s.policy.as_ref(),
            path: format!("application.sources.config_refs[{i}].policy"),
        });
    }
    for (i, d) in app.databases.iter().enumerate() {
        refs.push(ComponentRef {
            kind: "database",
            name: &d.name,
            policy: d.policy.as_ref(),
            path: format!("application.databases[{i}].policy"),
        });
    }
    for (i, v) in app.volumes.iter().enumerate() {
        refs.push(ComponentRef {
            kind: "volume",
            name: &v.name,
            policy: v.policy.as_ref(),
            path: format!("application.volumes[{i}].policy"),
        });
    }
    refs
}

/// Validate one policy: retention keeps something, the crons parse, the
/// level is L1-L6, app checks are well-formed, and L6 has a rehearsal
/// root. `None` when anything is invalid (the errors say what).
fn validate_policy(
    input: &PolicyInput,
    has_rehearsal: bool,
    errors: &mut Vec<ValidationError>,
    warnings: &mut Vec<Warning>,
) -> Option<Policy> {
    let before = errors.len();
    let base = &input.base;
    // Retention: an all-zero policy would delete everything on the first
    // prune — refuse it at configuration time.
    let retention = RetentionPolicy {
        keep_last: input.retention.keep_last,
        keep_daily: input.retention.keep_daily,
        keep_weekly: input.retention.keep_weekly,
        keep_monthly: input.retention.keep_monthly,
        keep_yearly: input.retention.keep_yearly,
    };
    if !retention.keeps_anything() {
        errors.push(ValidationError::new(
            format!("{base}.retention"),
            "at least one keep count must be non-zero (an all-zero policy would delete everything)",
        ));
    }

    // Schedules: both crons execute through `schedule run` and the
    // generated systemd timers. A cron the crate accepts but OnCalendar
    // cannot express still schedules fine under `schedule run`; timer
    // generation will refuse it — warned here so systemd hosts learn at
    // validate time.
    for (path, schedule) in [
        (format!("{base}.schedule"), input.schedule),
        (
            format!("{base}.verification.schedule"),
            input.verification.schedule.as_ref(),
        ),
    ] {
        if let Some(schedule) = schedule {
            match crate::cron::parse_schedule(schedule) {
                Err(message) => errors.push(ValidationError::new(path, message)),
                Ok(_) => {
                    if let Err(message) = crate::cron::to_on_calendar(schedule) {
                        warnings.push(Warning::new(format!(
                            "{path}: {message} (vaultline timer generate will refuse it; vaultline schedule run still works)"
                        )));
                    }
                }
            }
        }
    }

    // Verification: the level range; app checks execute in the L6
    // rehearsal (ADR-006).
    let level = VerificationLevel::from_number(input.verification.level);
    if level.is_none() {
        errors.push(ValidationError::new(
            format!("{base}.verification.level"),
            "must be between 1 and 6 (L1..L6)",
        ));
    }
    // App checks (ADR-006): executable, shell-free; unique names.
    let mut check_names = std::collections::HashSet::new();
    for (i, check) in input.verification.app_checks.iter().enumerate() {
        let path = format!("{base}.verification.app_checks[{i}]");
        if check.name.is_empty() {
            errors.push(ValidationError::new(
                format!("{path}.name"),
                "must not be empty",
            ));
        } else if !check_names.insert(check.name.clone()) {
            errors.push(ValidationError::new(
                format!("{path}.name"),
                format!("duplicate app check name \"{}\"", check.name),
            ));
        }
        if check.command.is_empty() {
            errors.push(ValidationError::new(
                format!("{path}.command"),
                "must not be empty",
            ));
        }
        duration_field(check.timeout.as_ref(), format!("{path}.timeout"), errors);
    }

    let execution = input
        .policy
        .map(|policy| validate_execution(policy, base, errors))
        .unwrap_or_default();

    // L6 requires a rehearsal root: the full recovery rehearsal needs a
    // scratch destination the definition declares as such.
    if level == Some(VerificationLevel::L6) && !has_rehearsal {
        errors.push(ValidationError::new(
            "application.rehearsal",
            "verification level L6 requires application.rehearsal.target — the scratch root the full recovery rehearsal restores into",
        ));
    }
    if errors.len() > before {
        return None;
    }
    Some(Policy {
        name: input.name.clone(),
        schedule: input.schedule.cloned(),
        execution,
        retention,
        verification: VerificationPolicy {
            level: level.expect("checked above"),
            schedule: input.verification.schedule.clone(),
            app_checks: input
                .verification
                .app_checks
                .iter()
                .map(|check| crate::model::AppCheck {
                    name: check.name.clone(),
                    command: check.command.clone(),
                    args: check.args.clone(),
                    timeout_secs: check
                        .timeout
                        .as_deref()
                        .map(|t| parse_duration(t).expect("validated")),
                })
                .collect(),
        },
    })
}

/// A policy's `timeout`, `retry` and `hooks` (D-5).
fn validate_execution(
    policy: &WirePolicy,
    base: &str,
    errors: &mut Vec<ValidationError>,
) -> Execution {
    let mut execution = Execution {
        timeout_secs: duration_field(policy.timeout.as_ref(), format!("{base}.timeout"), errors),
        ..Execution::default()
    };
    if let Some(retry) = &policy.retry {
        let attempts = retry.attempts.unwrap_or(Retry::default().attempts);
        if !(1..=10).contains(&attempts) {
            errors.push(ValidationError::new(
                format!("{base}.retry.attempts"),
                "must be between 1 and 10",
            ));
        }
        execution.retry = Retry {
            attempts,
            backoff_secs: duration_field(
                retry.backoff.as_ref(),
                format!("{base}.retry.backoff"),
                errors,
            )
            .unwrap_or(Retry::default().backoff_secs),
        };
    }
    let hooks = policy.hooks.as_ref();
    let mut hooks_of = |phase: &str, wire: &[WireHook]| -> Vec<Hook> {
        wire.iter()
            .enumerate()
            .map(|(i, hook)| {
                let path = format!("{base}.hooks.{phase}[{i}]");
                if hook.command.first().is_none_or(|c| c.is_empty()) {
                    errors.push(ValidationError::new(
                        format!("{path}.command"),
                        "must name a program: an argv list such as [\"/usr/local/bin/notify\", \"--done\"]",
                    ));
                }
                Hook {
                    command: hook.command.clone(),
                    timeout_secs: duration_field(
                        hook.timeout.as_ref(),
                        format!("{path}.timeout"),
                        errors,
                    ),
                    on_failure: hook.on_failure.unwrap_or_default(),
                }
            })
            .collect()
    };
    execution.hooks = Hooks {
        pre: hooks_of("pre", hooks.map_or(&[][..], |h| &h.pre)),
        post: hooks_of("post", hooks.map_or(&[][..], |h| &h.post)),
    };
    execution
}

/// The result of [`migrate`].
#[derive(Debug, PartialEq)]
pub enum Migration {
    /// The file is already the current version: nothing to do.
    Current,
    /// The version 2 document, which loads to the same [`Application`].
    Migrated(String),
}

/// Convert a version 1 document to version 2 (DECISIONS §5): the
/// top-level `schedule`, `retention` and `verification` become one policy
/// named `default`, placed where `retention` was, and `version: 2` is
/// added. Comments are not kept: the document is generated. The input
/// must be valid, and the result is checked to load to exactly the same
/// application, or migration refuses.
pub fn migrate(contents: &str) -> Result<Migration> {
    let outcome = validate(parse_str(contents)?);
    let Some(before) = outcome.application else {
        let report: Vec<String> = outcome.errors.iter().map(|e| e.to_string()).collect();
        return Err(VaultlineError::new(
            ErrorKind::Config,
            format!(
                "the configuration is invalid; fix it before migrating:\n{}",
                report.join("\n")
            ),
        ));
    };
    if outcome.version == CONFIG_VERSION {
        return Ok(Migration::Current);
    }
    let refuse =
        |what: &str| VaultlineError::new(ErrorKind::Config, format!("cannot migrate: {what}"));
    let noyalib::Value::Mapping(root) =
        noyalib::from_str::<noyalib::Value>(contents).map_err(|e| refuse(&e.to_string()))?
    else {
        return Err(refuse("the document is not a mapping"));
    };
    let mut root = root.into_inner();
    let Some(noyalib::Value::Mapping(app)) = root.get_mut("application") else {
        return Err(refuse("application is not a mapping"));
    };
    let mut fields = app.clone().into_inner();
    let mut policy = noyalib::Mapping::new();
    policy.insert("name", noyalib::Value::String(DEFAULT_POLICY.to_string()));
    let mut at = None;
    for key in ["schedule", "retention", "verification"] {
        if let Some((index, _, value)) = fields.shift_remove_full(key) {
            if key == "retention" || at.is_none() {
                at = Some(index);
            }
            policy.insert(key, value);
        }
    }
    let at = at
        .expect("validated: version 1 has retention")
        .min(fields.len());
    fields.shift_insert(
        at,
        "policies".to_string(),
        noyalib::Value::Sequence(vec![noyalib::Value::Mapping(policy)]),
    );
    *app = noyalib::Mapping::from_inner(fields);
    root.shift_insert(
        0,
        "version".to_string(),
        noyalib::Value::from(CONFIG_VERSION as i64),
    );
    let migrated = noyalib::to_string(&noyalib::Value::Mapping(noyalib::Mapping::from_inner(root)))
        .map_err(|e| refuse(&e.to_string()))?;

    // Lossless means: the new document loads to the same application.
    let after = validate(parse_str(&migrated)?);
    if after.version != CONFIG_VERSION || after.application.as_ref() != Some(&before) {
        let first = after
            .errors
            .first()
            .map(|e| e.to_string())
            .unwrap_or_else(|| "the converted document loads differently".to_string());
        return Err(refuse(&format!("the conversion is not lossless ({first})")));
    }
    Ok(Migration::Migrated(migrated))
}

/// The plaintext-S3 warning: reported by `validate` and logged by every
/// run, as for plaintext FTP. Allowed (a LAN MinIO is a real setup), never
/// silent.
pub const PLAINTEXT_S3_WARNING: &str = "application.storage.endpoint uses plain http:// — S3 requests, the access key id and repository metadata cross the network unencrypted (the contents stay restic-encrypted, and the secret key itself is never sent). Use an https:// endpoint unless the server is on a trusted network";

/// Whether an S3 endpoint is plain HTTP (case-insensitive scheme).
pub fn is_plaintext_s3(endpoint: Option<&str>) -> bool {
    endpoint.is_some_and(|e| e.len() >= 7 && e[..7].eq_ignore_ascii_case("http://"))
}

/// The plaintext-FTP warning (ADR-011): reported by `validate` and logged by
/// every command that reaches the repository.
pub const PLAINTEXT_FTP_WARNING: &str = "application.storage.tls: none — plaintext FTP: the FTP login and password cross the network unencrypted, and anyone on the path can use them to delete or replace repository files (the contents stay restic-encrypted). Use tls: explicit (FTPS) or kind: sftp";

/// A remote host (sftp/ftp) must be a plain host name or address. restic
/// passes the sftp host to ssh as its first argument with no `--`, so a
/// leading `-` would be read as an ssh option (`-oProxyCommand=…` runs a
/// command — ADR-011, probed against restic 0.20.0).
fn check_remote_host(host: Option<&str>, errors: &mut Vec<ValidationError>) {
    let Some(host) = host.filter(|h| !h.is_empty()) else {
        return;
    };
    if host.starts_with('-')
        || host
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '@' | '/' | '"' | '\''))
    {
        errors.push(ValidationError::new(
            "application.storage.host",
            "must be a host name or address: no leading '-', whitespace, control characters, '@', '/', or quotes",
        ));
    }
}

/// The application-name rule: lowercase alphanumerics and dashes, at most 63
/// characters, starting and ending with an alphanumeric. Shared by
/// configuration validation and `vaultline init --name`.
pub fn validate_application_name(name: &str) -> std::result::Result<(), ValidationError> {
    if is_valid_name(name) {
        Ok(())
    } else {
        Err(ValidationError::new(
            "application.name",
            "must be 1-63 characters, lowercase alphanumerics and dashes, starting and ending with an alphanumeric",
        ))
    }
}

/// The rule for application and policy names: they appear in tags,
/// file names and systemd unit names.
fn is_valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 63
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && name
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric())
        && name
            .chars()
            .last()
            .is_some_and(|c| c.is_ascii_alphanumeric())
}

/// The configuration size limit (hardening, Phase 6): a recovery
/// definition is a small document; 10 MiB is thousands of times larger
/// than any real one and bounds the parser's worst case.
pub const CONFIG_SIZE_LIMIT: u64 = 10 * 1024 * 1024;

/// Refuse the removed v1 TOML configuration format with a named error
/// (ADR-010: v2 is YAML-only; no migration command — v1.0.0 shipped with
/// no users). The extension check is deterministic; the content is never
/// inspected.
pub fn refuse_v1_toml(path: &Path) -> Result<()> {
    let is_toml = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("toml"));
    if is_toml {
        return Err(VaultlineError::new(
            ErrorKind::Config,
            format!(
                "{} is the removed v1 TOML format — v2 configurations are YAML; \
                 rewrite it as a .yml file (see docs/config.md)",
                path.display()
            ),
        ));
    }
    Ok(())
}

/// Read a configuration file with the shared pre-checks: the removed-format
/// refusal, existence, and the size cap. [`load`] and `vaultline validate`
/// both use this so the hardening applies everywhere a file is parsed.
pub fn read_config_file(path: &Path) -> Result<String> {
    refuse_v1_toml(path)?;
    let metadata = std::fs::metadata(path).map_err(|e| {
        VaultlineError::with_source(
            ErrorKind::Io,
            format!("cannot read configuration file {}", path.display()),
            e,
        )
    })?;
    if metadata.len() > CONFIG_SIZE_LIMIT {
        return Err(VaultlineError::new(
            ErrorKind::Config,
            format!(
                "configuration file {} is {} bytes — over the {} MiB limit",
                path.display(),
                metadata.len(),
                CONFIG_SIZE_LIMIT / (1024 * 1024)
            ),
        ));
    }
    std::fs::read_to_string(path).map_err(|e| {
        VaultlineError::with_source(
            ErrorKind::Io,
            format!("cannot read configuration file {}", path.display()),
            e,
        )
    })
}

/// Load a configuration file end to end: read, parse, validate, convert.
/// Validation failures are aggregated into one [`VaultlineError`].
/// Environment-variable name syntax: `[A-Za-z_][A-Za-z0-9_-]*`. The `-`
/// is tolerated because templates before 2.0.1 derived names like
/// `RESTIC_PASSWORD_MY-APP` from hyphenated application names.
fn is_env_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// A secret source that validation accepted.
fn validated(secret: WireSecret) -> Secret {
    secret.read(&mut Vec::new()).expect("validated")
}

pub fn load(path: &Path) -> Result<Application> {
    let contents = read_config_file(path)?;
    let parsed = parse_str(&contents)?;
    let outcome = validate(parsed);
    if outcome.is_valid() {
        if outcome.version == 1 {
            tracing::warn!("{}", v1_warning(path));
        }
        Ok(outcome
            .application
            .expect("valid outcome carries the application"))
    } else {
        let report: Vec<String> = outcome.errors.iter().map(|e| e.to_string()).collect();
        Err(VaultlineError::new(
            ErrorKind::Config,
            format!(
                "{} configuration error(s):\n{}",
                outcome.errors.len(),
                report.join("\n")
            ),
        ))
    }
}

// ---------------------------------------------------------------------------
// Wire → model conversion (only called on fully validated input)
// ---------------------------------------------------------------------------

fn convert(
    app: &WireApplication,
    policies: Vec<Policy>,
    default_policy: String,
    component_policies: std::collections::BTreeMap<String, String>,
) -> Application {
    let default = policies
        .iter()
        .find(|p| p.name == default_policy)
        .cloned()
        .expect("validated: the default policy exists");
    let mut sources = Vec::new();
    for s in &app.sources.files {
        sources.push(Source {
            name: s.name.clone(),
            kind: SourceKind::Files(FileSource {
                paths: s.paths.clone(),
                excludes: s.excludes.clone(),
                quiesce: s.quiesce.as_ref().map(|q| Quiesce {
                    command: q.command.clone(),
                    args: q.args.clone(),
                    timeout_secs: q
                        .timeout
                        .as_deref()
                        .map(|t| parse_duration(t).expect("validated")),
                }),
            }),
        });
    }
    for s in &app.sources.git {
        sources.push(Source {
            name: s.name.clone(),
            kind: SourceKind::Git(GitSource {
                remote: s.remote.clone(),
                reference: s.reference.clone(),
                capture: match s.capture {
                    WireGitCapture::Mirror => GitCapture::Mirror,
                    WireGitCapture::Reference => GitCapture::Reference,
                },
            }),
        });
    }
    for s in &app.sources.config_refs {
        sources.push(Source {
            name: s.name.clone(),
            kind: SourceKind::ConfigRef(ConfigRef {
                path: s.path.clone(),
                note: s.note.clone(),
            }),
        });
    }

    let databases = app
        .databases
        .iter()
        .map(|db| Database {
            name: db.name.clone(),
            kind: match db.kind {
                WireDatabaseType::PostgreSql => DatabaseType::PostgreSql,
                WireDatabaseType::MySql => DatabaseType::MySql,
                WireDatabaseType::MariaDb => DatabaseType::MariaDb,
                WireDatabaseType::Sqlite => DatabaseType::Sqlite,
            },
            connection: match db.kind {
                WireDatabaseType::Sqlite => {
                    DatabaseConnection::SqlitePath(db.path.clone().expect("validated"))
                }
                _ => DatabaseConnection::Url(validated(db.url(0))),
            },
            consistency: ConsistencyStrategy::LogicalDump {
                format: match db.consistency.logical.format {
                    WireDumpFormat::Custom => DumpFormat::Custom,
                    WireDumpFormat::Sql => DumpFormat::Sql,
                },
            },
            timeout_secs: db
                .timeout
                .as_deref()
                .map(|t| parse_duration(t).expect("validated")),
        })
        .collect();

    let volumes = app
        .volumes
        .iter()
        .map(|v| Volume {
            name: v.name.clone(),
            capture: match v.capture {
                WireCaptureSemantics::Direct => CaptureSemantics::Direct,
                WireCaptureSemantics::Sidecar => CaptureSemantics::Sidecar,
                WireCaptureSemantics::PauseFirst => CaptureSemantics::PauseFirst,
            },
            container: v.container.clone(),
            sidecar_image: v.image.clone(),
        })
        .collect();

    let storage = StorageTarget {
        kind: match app.storage.kind {
            WireStorageKind::Local => StorageKind::Local {
                path: app.storage.path.clone().expect("validated"),
            },
            WireStorageKind::S3 => StorageKind::S3Compatible {
                endpoint: app.storage.endpoint.clone().expect("validated"),
                bucket: app.storage.bucket.clone().expect("validated"),
                region: app.storage.region.clone(),
                access_key: validated(app.storage.access_key()),
                secret_key: validated(app.storage.secret_key()),
            },
            WireStorageKind::Sftp => StorageKind::Sftp {
                host: app.storage.host.clone().expect("validated"),
                port: app.storage.port.expect("validated"),
                user: app.storage.user.clone().expect("validated"),
                path: app.storage.path.clone().expect("validated"),
                key_file: app.storage.key_file.clone(),
                known_hosts: app.storage.known_hosts.clone(),
            },
            WireStorageKind::Ftp => StorageKind::Ftp {
                host: app.storage.host.clone().expect("validated"),
                port: app.storage.port.expect("validated"),
                user: app.storage.user.clone().expect("validated"),
                ftp_password: validated(app.storage.ftp_password()),
                path: app.storage.path.clone().expect("validated"),
                tls: match app.storage.tls.expect("validated") {
                    WireFtpTls::Explicit => FtpTls::Explicit,
                    WireFtpTls::Implicit => FtpTls::Implicit,
                    WireFtpTls::None => FtpTls::None,
                },
            },
        },
        repository: app.storage.repository.clone(),
        password: validated(app.storage.password()),
    };

    Application {
        name: app.name.clone(),
        description: app.description.clone(),
        schedule: default.schedule,
        sources,
        databases,
        volumes,
        storage,
        retention: default.retention,
        verification: default.verification,
        execution: default.execution,
        rehearsal: app
            .rehearsal
            .as_ref()
            .map(|rehearsal| crate::model::RehearsalTarget {
                target: rehearsal.target.clone(),
            }),
        restore: RestoreProcedure {
            steps: app
                .restore
                .steps
                .iter()
                .map(|step| match step {
                    WireRestoreStep::RestoreFiles { source, target } => RestoreStep::RestoreFiles {
                        source: source.clone(),
                        target: target.clone(),
                    },
                    WireRestoreStep::RestoreDatabase {
                        database,
                        target_database,
                    } => RestoreStep::RestoreDatabase {
                        database: database.clone(),
                        target_database: target_database.clone(),
                    },
                    WireRestoreStep::RestoreVolume { volume } => RestoreStep::RestoreVolume {
                        volume: volume.clone(),
                    },
                    WireRestoreStep::WaitHealthy { url } => {
                        RestoreStep::WaitHealthy { url: url.clone() }
                    }
                })
                .collect(),
            path_map: app
                .restore
                .path_map
                .iter()
                .map(|entry| crate::model::PathMapEntry {
                    from: entry.from.clone(),
                    to: entry.to.clone(),
                })
                .collect(),
        },
        policy: default_policy,
        policies,
        component_policies,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The full valid configuration — every field exercised. This is also the
    /// shape `vaultline init` writes (the CLI template is a comment-poorer
    /// variant of this).
    const VALID: &str = r#"
application:
  name: "thornwa"
  description: "ThornWA compose stack"
  schedule: "30 2 * * *"
  sources:
    files:
      - name: uploads
        paths: ["/srv/thornwa/uploads"]
        excludes: ["**/*.tmp"]
    git:
      - name: code
        remote: "https://example.com/thornwa.git"
        reference: main
        capture: mirror
    config_refs:
      - name: env
        path: /srv/thornwa/.env
        note: "secrets — reference only"
  databases:
    - name: main
      kind: postgresql
      url_env: THORNWA_DATABASE_URL
      consistency:
        logical:
          format: custom
  volumes:
    - name: thornwa_pgdata
      capture: direct
  storage:
    kind: local
    path: /var/backups/thornwa
    password_env: RESTIC_PASSWORD_THORNWA
  retention:
    keep_last: 14
    keep_daily: 7
    keep_weekly: 4
    keep_monthly: 6
    keep_yearly: 1
  verification:
    level: 3
    schedule: "0 3 * * 7"
    app_checks:
      - name: pg-integrity
        command: psql
        args: ["-c", "SELECT 1"]
  restore:
    steps:
      - restore_files: { source: uploads, target: "/srv/thornwa/uploads" }
      - restore_database: { database: main, target_database: thornwa }
      - restore_volume: { volume: thornwa_pgdata }
      - wait_healthy: { url: "http://localhost:3000/health" }
    path_map:
      - from: /srv
        to: C:/srv
"#;

    #[test]
    fn valid_config_converts() {
        let outcome = validate(parse_str(VALID).expect("parse"));
        assert!(
            outcome.is_valid(),
            "unexpected errors: {:?}",
            outcome.errors
        );
        let app = outcome.application.expect("application");
        assert_eq!(app.name, "thornwa");
        assert_eq!(app.sources.len(), 3);
        assert_eq!(app.databases.len(), 1);
        assert_eq!(app.volumes.len(), 1);
        assert_eq!(app.restore.steps.len(), 4);
        assert_eq!(app.verification.level, VerificationLevel::L3);
        assert_eq!(
            app.schedule.as_deref(),
            Some("30 2 * * *"),
            "the backup schedule converts"
        );
        assert_eq!(app.verification.app_checks.len(), 1);
        assert_eq!(app.verification.app_checks[0].name, "pg-integrity");
        assert_eq!(app.verification.app_checks[0].command, "psql");
        assert_eq!(app.restore.path_map.len(), 1);
        assert_eq!(app.restore.path_map[0].from, "/srv");
        assert_eq!(app.restore.path_map[0].to, "C:/srv");
        // Everything the policy declares is executable now — no warnings.
        assert_eq!(outcome.warnings.len(), 0);
    }

    #[test]
    fn unknown_field_is_rejected_at_parse_time() {
        let contents = VALID.replace("password_env", "password");
        let err = parse_str(&contents).expect_err("unknown field must fail");
        assert!(err.to_string().contains("unknown field"), "{err}");
        assert_eq!(err.exit_code(), 2);
    }

    #[test]
    fn invalid_yaml_syntax_reports_span() {
        let err = parse_str("application: [unclosed").expect_err("syntax error");
        assert!(err.to_string().contains("line 1"), "{err}");
        assert!(err.to_string().contains("column"), "{err}");
    }

    #[test]
    fn bad_name_is_rejected() {
        let mut contents = VALID.to_string();
        contents = contents.replace("name: \"thornwa\"", "name: \"ThornWA!\"");
        let outcome = validate(parse_str(&contents).expect("parse"));
        assert!(!outcome.is_valid());
        assert_eq!(outcome.errors.len(), 1);
        assert_eq!(outcome.errors[0].path, "application.name");
    }

    #[test]
    fn empty_targets_are_rejected() {
        let contents = r#"
application:
  name: "empty"
  storage:
    kind: local
    path: /var/backups/empty
    password_env: RESTIC_PASSWORD
  retention:
    keep_last: 7
  verification:
    level: 1
"#;
        let outcome = validate(parse_str(contents).expect("parse"));
        assert!(!outcome.is_valid());
        assert!(
            outcome.errors[0].message.contains("nothing to back up"),
            "{:?}",
            outcome.errors
        );
    }

    #[test]
    fn duplicate_names_are_rejected() {
        let contents = r#"
application:
  name: "dup"
  sources:
    files:
      - name: same
        paths: ["/a"]
    config_refs:
      - name: same
        path: /b
  storage:
    kind: local
    path: /var/backups/dup
    password_env: RESTIC_PASSWORD
  retention:
    keep_last: 7
  verification:
    level: 1
"#;
        let outcome = validate(parse_str(contents).expect("parse"));
        assert!(!outcome.is_valid());
        assert!(
            outcome
                .errors
                .iter()
                .any(|e| e.message.contains("duplicate")),
            "{:?}",
            outcome.errors
        );
    }

    #[test]
    fn all_zero_retention_is_rejected() {
        let contents = VALID
            .replace("keep_last: 14", "keep_last: 0")
            .replace("keep_daily: 7", "keep_daily: 0")
            .replace("keep_weekly: 4", "keep_weekly: 0")
            .replace("keep_monthly: 6", "keep_monthly: 0")
            .replace("keep_yearly: 1", "keep_yearly: 0");
        let outcome = validate(parse_str(&contents).expect("parse"));
        assert!(!outcome.is_valid());
        assert!(
            outcome
                .errors
                .iter()
                .any(|e| e.message.contains("delete everything"))
        );
    }

    #[test]
    fn level_out_of_range_is_rejected() {
        let contents = VALID.replace("level: 3", "level: 9");
        let outcome = validate(parse_str(&contents).expect("parse"));
        assert!(!outcome.is_valid());
        assert!(
            outcome
                .errors
                .iter()
                .any(|e| e.message.contains("between 1 and 6"))
        );
    }

    #[test]
    fn dangling_restore_reference_is_rejected() {
        let contents = VALID.replace("source: uploads", "source: nope");
        let outcome = validate(parse_str(&contents).expect("parse"));
        assert!(!outcome.is_valid());
        assert!(
            outcome
                .errors
                .iter()
                .any(|e| e.message.contains("unknown source \"nope\""))
        );
    }

    #[test]
    fn pause_first_requires_its_writer_container() {
        let contents = VALID.replace("capture: direct", "capture: pause-first");
        let outcome = validate(parse_str(&contents).expect("parse"));
        assert!(!outcome.is_valid());
        assert!(
            outcome.errors.iter().any(|e| {
                e.path.contains(".container") && e.message.contains("pause-first capture requires")
            }),
            "{:?}",
            outcome.errors
        );
    }

    #[test]
    fn pause_first_with_container_converts() {
        let contents = VALID.replace(
            "capture: direct",
            "capture: pause-first\n      container: app",
        );
        let outcome = validate(parse_str(&contents).expect("parse"));
        assert!(outcome.is_valid(), "{:?}", outcome.errors);
        let app = outcome.application.expect("application");
        assert_eq!(
            app.volumes[0].container.as_deref(),
            Some("app"),
            "the writer container converts"
        );
    }

    #[test]
    fn container_is_rejected_on_non_pause_first_capture() {
        let contents = VALID.replace("capture: direct", "capture: direct\n      container: app");
        let outcome = validate(parse_str(&contents).expect("parse"));
        assert!(!outcome.is_valid());
        assert!(
            outcome.errors.iter().any(|e| {
                e.path.contains(".container") && e.message.contains("only meaningful with capture")
            }),
            "{:?}",
            outcome.errors
        );
    }

    #[test]
    fn sidecar_image_is_only_meaningful_on_sidecar_capture() {
        let valid = VALID.replace(
            "capture: direct",
            "capture: sidecar\n      image: alpine:3.20",
        );
        let outcome = validate(parse_str(&valid).expect("parse"));
        assert!(outcome.is_valid(), "{:?}", outcome.errors);
        assert_eq!(
            outcome.application.expect("application").volumes[0]
                .sidecar_image
                .as_deref(),
            Some("alpine:3.20"),
            "the declared image converts"
        );

        let wrong_capture = VALID.replace(
            "capture: direct",
            "capture: direct\n      image: alpine:3.20",
        );
        let outcome = validate(parse_str(&wrong_capture).expect("parse"));
        assert!(!outcome.is_valid());
        assert!(
            outcome.errors.iter().any(|e| {
                e.path.contains(".image") && e.message.contains("only meaningful with capture")
            }),
            "{:?}",
            outcome.errors
        );

        let empty = VALID.replace("capture: direct", "capture: sidecar\n      image: \"\"");
        let outcome = validate(parse_str(&empty).expect("parse"));
        assert!(!outcome.is_valid());
        assert!(
            outcome
                .errors
                .iter()
                .any(|e| e.path.contains(".image") && e.message.contains("must not be empty")),
            "{:?}",
            outcome.errors
        );
    }

    #[test]
    fn sftp_key_paths_reject_quote_characters() {
        const SFTP: &str = "  storage:
    kind: sftp
    host: backup.example.com
    port: 2222
    user: backup
    path: /srv/backups
    password_env: RESTIC_PASSWORD_THORNWA";
        const LOCAL: &str = "  storage:
    kind: local
    path: /var/backups/thornwa
    password_env: RESTIC_PASSWORD_THORNWA";

        let quoted = VALID.replace(LOCAL, &format!("{SFTP}\n    key_file: \"/keys/o'reilly\""));
        let outcome = validate(parse_str(&quoted).expect("parse"));
        assert!(!outcome.is_valid());
        assert!(
            outcome.errors.iter().any(|e| {
                e.path.contains(".key_file") && e.message.contains("quote or newline")
            }),
            "{:?}",
            outcome.errors
        );

        let clean = VALID.replace(
            LOCAL,
            &format!("{SFTP}\n    key_file: /keys/id_ed25519\n    known_hosts: /keys/known_hosts"),
        );
        let outcome = validate(parse_str(&clean).expect("parse"));
        assert!(outcome.is_valid(), "{:?}", outcome.errors);
    }

    #[test]
    fn path_map_entries_are_validated() {
        let empty_from = VALID.replace("from: /srv", "from: \"\"");
        let outcome = validate(parse_str(&empty_from).expect("parse"));
        assert!(!outcome.is_valid());
        assert!(
            outcome
                .errors
                .iter()
                .any(|e| e.path.contains(".path_map[0].from")),
            "{:?}",
            outcome.errors
        );

        let empty_to = VALID.replace("to: C:/srv", "to: \"\"");
        let outcome = validate(parse_str(&empty_to).expect("parse"));
        assert!(!outcome.is_valid());
        assert!(
            outcome
                .errors
                .iter()
                .any(|e| e.path.contains(".path_map[0].to")),
            "{:?}",
            outcome.errors
        );

        let duplicate = format!("{}\n      - from: /srv\n        to: D:/srv\n", VALID);
        let outcome = validate(parse_str(&duplicate).expect("parse"));
        assert!(!outcome.is_valid());
        assert!(
            outcome.errors.iter().any(|e| {
                e.path.contains(".path_map[1].from") && e.message.contains("duplicate from prefix")
            }),
            "{:?}",
            outcome.errors
        );
    }

    #[test]
    fn drive_absolute_paths_are_not_flagged_relative() {
        // The dogfooding finding (2026-09-08): a Windows drive path is
        // absolute on its host; only genuinely relative paths warn.
        let win = VALID.replace(
            r#"paths: ["/srv/thornwa/uploads"]"#,
            r#"paths: ["C:/ThornWA/uploads"]"#,
        );
        let outcome = validate(parse_str(&win).expect("parse"));
        assert!(outcome.is_valid(), "{:?}", outcome.errors);
        assert!(
            !outcome
                .warnings
                .iter()
                .any(|w| w.message.contains("relative")),
            "{:?}",
            outcome.warnings
        );

        let relative = VALID.replace(
            r#"paths: ["/srv/thornwa/uploads"]"#,
            r#"paths: ["uploads"]"#,
        );
        let outcome = validate(parse_str(&relative).expect("parse"));
        assert!(
            outcome
                .warnings
                .iter()
                .any(|w| w.message.contains("relative")),
            "{:?}",
            outcome.warnings
        );
    }

    #[test]
    fn a_literal_secret_in_an_env_field_is_rejected_without_echo() {
        // Regression (audit M5): a password pasted where the variable NAME
        // belongs must fail validation, and no message may repeat it.
        let secret = "hunter2-Secret/UNIQUE+9917==";
        for (from, to) in [
            (
                "password_env: RESTIC_PASSWORD_THORNWA",
                format!("password_env: \"{secret}\""),
            ),
            (
                "url_env: THORNWA_DATABASE_URL",
                format!("url_env: \"postgres://u:{secret}@db/x\""),
            ),
        ] {
            assert!(VALID.contains(from), "{from}");
            let contents = VALID.replace(from, &to);
            let outcome = validate(parse_str(&contents).expect("parse"));
            assert!(!outcome.errors.is_empty(), "{to} must be rejected");
            let rendered = format!("{:?}", outcome.errors);
            assert!(rendered.contains("environment variable NAME"), "{rendered}");
            assert!(!rendered.contains("hunter2"), "secret echoed: {rendered}");
        }
        assert!(is_env_name("RESTIC_PASSWORD_THORNWA"));
        assert!(is_env_name("_x1"));
        assert!(!is_env_name("1X"));
        assert!(
            is_env_name("RESTIC_PASSWORD_MY-APP"),
            "pre-2.0.1 template names"
        );
        assert!(!is_env_name("us east 1"));
        assert!(!is_env_name("pa/ss"));
    }

    #[test]
    fn server_database_requires_url_env() {
        let contents = VALID.replace("      url_env: THORNWA_DATABASE_URL\n", "");
        let outcome = validate(parse_str(&contents).expect("parse"));
        assert!(!outcome.is_valid());
        assert!(outcome.errors.iter().any(|e| e.path.contains("url_env")));
    }

    #[test]
    fn sqlite_forbids_custom_format() {
        let contents = r#"
application:
  name: "sqlite-app"
  databases:
    - name: db
      kind: sqlite
      path: /srv/app/app.db
      consistency:
        logical:
          format: custom
  storage:
    kind: local
    path: /var/backups/sqlite-app
    password_env: RESTIC_PASSWORD
  retention:
    keep_last: 7
  verification:
    level: 1
"#;
        let outcome = validate(parse_str(contents).expect("parse"));
        assert!(!outcome.is_valid());
        assert!(
            outcome
                .errors
                .iter()
                .any(|e| e.message.contains("backup API"))
        );
    }

    #[test]
    fn sqlite_requires_path_not_url() {
        let contents = r#"
application:
  name: "sqlite-app"
  databases:
    - name: db
      kind: sqlite
      url_env: SQLITE_URL
      consistency:
        logical:
          format: sql
  storage:
    kind: local
    path: /var/backups/sqlite-app
    password_env: RESTIC_PASSWORD
  retention:
    keep_last: 7
  verification:
    level: 1
"#;
        let outcome = validate(parse_str(contents).expect("parse"));
        assert!(!outcome.is_valid());
        assert!(
            outcome
                .errors
                .iter()
                .any(|e| e.message.contains("require the file path"))
        );
    }

    #[test]
    fn s3_requires_credentials() {
        let contents = VALID.replace(
            "  storage:\n    kind: local\n    path: /var/backups/thornwa\n",
            "  storage:\n    kind: s3\n    endpoint: https://s3.example.com\n    bucket: backups\n",
        );
        let outcome = validate(parse_str(&contents).expect("parse"));
        assert!(!outcome.is_valid());
        assert!(
            outcome
                .errors
                .iter()
                .any(|e| e.path.contains("access_key_env"))
        );
    }

    #[test]
    fn sftp_host_cannot_smuggle_an_ssh_option() {
        // Regression (ADR-011): restic hands the sftp host to ssh as its
        // first argv entry with no `--`, so `-oProxyCommand=…` would run a
        // command. Validation refuses it before any engine call.
        const LOCAL: &str = "  storage:
    kind: local
    path: /var/backups/thornwa";
        for host in [
            "-oProxyCommand=touch /tmp/pwned",
            "evil host",
            "user@host",
            "host/path",
        ] {
            let contents = VALID.replace(
                LOCAL,
                &format!(
                    "  storage:\n    kind: sftp\n    host: \"{host}\"\n    port: 22\n    user: backup\n    path: /srv/backups"
                ),
            );
            let outcome = validate(parse_str(&contents).expect("parse"));
            assert!(
                outcome
                    .errors
                    .iter()
                    .any(|e| e.path == "application.storage.host"),
                "{host}: {:?}",
                outcome.errors
            );
        }
        // Real host names and addresses (IPv6 included) still pass.
        for host in ["backup.example.com", "10.0.0.5", "::1", "backup-01"] {
            let contents = VALID.replace(
                LOCAL,
                &format!(
                    "  storage:\n    kind: sftp\n    host: \"{host}\"\n    port: 22\n    user: backup\n    path: /srv/backups"
                ),
            );
            let outcome = validate(parse_str(&contents).expect("parse"));
            assert!(outcome.is_valid(), "{host}: {:?}", outcome.errors);
        }
    }

    const FTP: &str = "  storage:
    kind: ftp
    host: ftp.example.com
    port: 21
    user: backup
    ftp_password_env: FTP_PASSWORD_THORNWA
    path: backups";

    fn with_storage(storage: &str) -> ValidationOutcome {
        let contents = VALID.replace(
            "  storage:\n    kind: local\n    path: /var/backups/thornwa",
            storage,
        );
        validate(parse_str(&contents).expect("parse"))
    }

    #[test]
    fn ftp_with_ftps_validates_warning_free() {
        for tls in ["explicit", "implicit"] {
            let outcome = with_storage(&format!("{FTP}\n    tls: {tls}"));
            assert!(outcome.is_valid(), "{tls}: {:?}", outcome.errors);
            assert!(outcome.warnings.is_empty(), "{tls}: {:?}", outcome.warnings);
            match outcome.application.expect("app").storage.kind {
                StorageKind::Ftp { tls: parsed, .. } => assert_eq!(
                    parsed,
                    if tls == "explicit" {
                        FtpTls::Explicit
                    } else {
                        FtpTls::Implicit
                    }
                ),
                other => panic!("{other:?}"),
            }
        }
    }

    /// No default: plaintext is never chosen silently (ADR-011).
    #[test]
    fn ftp_requires_an_explicit_tls_choice() {
        let outcome = with_storage(FTP);
        assert!(!outcome.is_valid());
        let error = outcome
            .errors
            .iter()
            .find(|e| e.path == "application.storage.tls")
            .expect("tls error");
        assert!(error.message.contains("plaintext"), "{error}");
    }

    #[test]
    fn s3_over_plain_http_is_valid_but_warns() {
        let s3 = "  storage:\n    kind: s3\n    bucket: backups\n    access_key_env: AK\n    secret_key_env: SK\n    endpoint: ";
        let plain = with_storage(&format!("{s3}HTTP://minio.lan:9000"));
        assert!(plain.is_valid(), "{:?}", plain.errors);
        assert_eq!(plain.warnings.len(), 1, "{:?}", plain.warnings);
        assert!(plain.warnings[0].message.contains("unencrypted"));
        let tls = with_storage(&format!("{s3}https://s3.example.com"));
        assert!(tls.is_valid(), "{:?}", tls.errors);
        assert!(tls.warnings.is_empty(), "{:?}", tls.warnings);
    }

    #[test]
    fn https_health_checks_warn_but_do_not_fail_validation() {
        // Audit M8: https was probed as plain HTTP on port 80. Every
        // command validates, so a restore-only URL warns instead of
        // blocking backups; the restore itself refuses it.
        let contents = VALID.replace(
            "http://localhost:3000/health",
            "https://app.example.com/health",
        );
        assert_ne!(contents, VALID, "the fixture declares a wait_healthy step");
        let outcome = validate(parse_str(&contents).expect("parse"));
        assert!(outcome.is_valid(), "{:?}", outcome.errors);
        assert!(
            outcome
                .warnings
                .iter()
                .any(|w| w.message.contains("https health checks are not supported")),
            "{:?}",
            outcome.warnings
        );
    }

    /// Plaintext is allowed — as a deliberate choice that always warns.
    #[test]
    fn ftp_plaintext_is_valid_but_warns() {
        let outcome = with_storage(&format!("{FTP}\n    tls: none"));
        assert!(outcome.is_valid(), "{:?}", outcome.errors);
        assert_eq!(outcome.warnings.len(), 1);
        assert!(outcome.warnings[0].message.contains("unencrypted"));
        assert!(outcome.warnings[0].message.contains("sftp"));
    }

    #[test]
    fn ftp_reports_every_missing_field_and_bad_value() {
        let outcome = with_storage(
            "  storage:\n    kind: ftp\n    host: \"-x\"\n    user: \"a\\\"b\"\n    tls: explicit",
        );
        let paths: Vec<&str> = outcome.errors.iter().map(|e| e.path.as_str()).collect();
        for expected in [
            "application.storage.host",
            "application.storage.user",
            "application.storage.path",
            "application.storage.port",
            "application.storage.ftp_password_env",
        ] {
            assert!(
                paths.contains(&expected),
                "{expected} missing from {paths:?}"
            );
        }
    }

    /// SSH-only fields on ftp would silently do nothing — a declared
    /// known_hosts must never look like protection it is not.
    #[test]
    fn ftp_rejects_ssh_only_fields() {
        let outcome = with_storage(&format!(
            "{FTP}\n    tls: explicit\n    known_hosts: /etc/ssh/ssh_known_hosts"
        ));
        assert!(
            outcome
                .errors
                .iter()
                .any(|e| e.path == "application.storage.known_hosts"
                    && e.message.contains("only meaningful with kind: sftp")),
            "{:?}",
            outcome.errors
        );
    }

    /// ftp-only fields on other kinds are refused, not ignored.
    #[test]
    fn ftp_fields_on_other_kinds_are_refused() {
        let outcome = with_storage(
            "  storage:\n    kind: sftp\n    host: h\n    port: 22\n    user: u\n    path: /p\n    tls: explicit",
        );
        assert!(
            outcome
                .errors
                .iter()
                .any(|e| e.path == "application.storage.tls"
                    && e.message.contains("only meaningful with kind: ftp")),
            "{:?}",
            outcome.errors
        );
    }

    #[test]
    fn sftp_requires_host_user_and_path() {
        let contents = VALID.replace(
            "  storage:\n    kind: local\n    path: /var/backups/thornwa\n",
            "  storage:\n    kind: sftp\n    host: backup.example.com\n    user: backup\n",
        );
        let outcome = validate(parse_str(&contents).expect("parse"));
        assert!(!outcome.is_valid());
        assert!(
            outcome
                .errors
                .iter()
                .any(|e| e.path.contains("storage.path"))
        );
    }

    #[test]
    fn name_validator_cases() {
        assert!(validate_application_name("thornwa").is_ok());
        assert!(validate_application_name("thorn-wa2").is_ok());
        assert!(validate_application_name("a").is_ok());
        assert!(validate_application_name("").is_err());
        assert!(validate_application_name("Thornwa").is_err());
        assert!(validate_application_name("thorn_wa").is_err());
        assert!(validate_application_name("-thornwa").is_err());
        assert!(validate_application_name("thornwa-").is_err());
        assert!(validate_application_name(&"a".repeat(64)).is_err());
        assert!(validate_application_name(&"a".repeat(63)).is_ok());
    }

    #[test]
    fn invalid_schedules_are_rejected_at_validation() {
        let mut contents = VALID.to_string();
        contents = contents.replace("schedule: \"30 2 * * *\"", "schedule: \"2 30 * * * 2026\"");
        let outcome = validate(parse_str(&contents).expect("parse"));
        assert!(!outcome.is_valid());
        assert!(
            outcome
                .errors
                .iter()
                .any(|e| e.path == "application.schedule"),
            "{:?}",
            outcome.errors
        );

        let mut contents = VALID.to_string();
        contents = contents.replace("schedule: \"0 3 * * 7\"", "schedule: \"at three\"");
        let outcome = validate(parse_str(&contents).expect("parse"));
        assert!(!outcome.is_valid());
        assert!(
            outcome
                .errors
                .iter()
                .any(|e| e.path == "application.verification.schedule"),
            "{:?}",
            outcome.errors
        );
    }

    #[test]
    fn l6_requires_a_rehearsal_target() {
        let mut contents = VALID.to_string();
        contents = contents.replace("level: 3", "level: 6");
        let outcome = validate(parse_str(&contents).expect("parse"));
        assert!(!outcome.is_valid());
        assert!(
            outcome
                .errors
                .iter()
                .any(|e| e.path == "application.rehearsal"),
            "{:?}",
            outcome.errors
        );

        // With a rehearsal target the L6 definition validates.
        contents.push_str("\n  rehearsal:\n    target: /srv/rehearsal\n");
        let outcome = validate(parse_str(&contents).expect("parse"));
        assert!(outcome.is_valid(), "{:?}", outcome.errors);
        let app = outcome.application.expect("application");
        assert_eq!(app.rehearsal.expect("rehearsal").target, "/srv/rehearsal");
    }

    #[test]
    fn duplicate_app_check_names_are_rejected() {
        let mut contents = VALID.to_string();
        contents = contents.replace(
            "name: pg-integrity",
            "name: pg-integrity\n        command: psql\n        args: [\"-c\", \"SELECT 1\"]\n      - name: pg-integrity",
        );
        let outcome = validate(parse_str(&contents).expect("parse"));
        assert!(!outcome.is_valid());
        assert!(
            outcome
                .errors
                .iter()
                .any(|e| e.message.contains("duplicate app check")),
            "{:?}",
            outcome.errors
        );
    }

    #[test]
    fn app_checks_require_name_and_command() {
        let mut contents = VALID.to_string();
        contents = contents.replace("command: psql", "command: \"\"");
        let outcome = validate(parse_str(&contents).expect("parse"));
        assert!(!outcome.is_valid());
        assert!(
            outcome.errors.iter().any(|e| e.path.ends_with(".command")),
            "{:?}",
            outcome.errors
        );
    }

    #[test]
    fn oversized_configuration_is_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("huge.yml");
        // 10 MiB + 1 byte of comments — over the limit.
        let mut contents = String::with_capacity((CONFIG_SIZE_LIMIT + 1) as usize);
        contents.push_str("# ");
        contents.push_str(&"x".repeat(CONFIG_SIZE_LIMIT as usize));
        std::fs::write(&path, contents).expect("write");
        let err = load(&path).expect_err("over the limit");
        assert!(err.to_string().contains("limit"), "{err}");
        assert_eq!(err.exit_code(), 2);
    }

    /// The hardening harness (Phase 6): hostile configuration input must
    /// never panic the parser or the validator — errors are the contract,
    /// not crashes. Deterministic mutations of the valid template
    /// (byte flips, insertions, deletions) with a fixed seed, so a
    /// regression reproduces exactly.
    #[test]
    fn mutated_configurations_never_panic() {
        // A tiny deterministic PRNG (no dependency for the harness).
        let mut state: u64 = 0x5eed_2026_0907;
        let mut next = move || {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (state >> 33) as usize
        };

        let bytes = VALID.as_bytes().to_vec();
        for round in 0..2000 {
            let mut mutated = bytes.clone();
            let mutations = 1 + next() % 8;
            for _ in 0..mutations {
                match next() % 3 {
                    0 if !mutated.is_empty() => {
                        // Flip one byte.
                        let at = next() % mutated.len();
                        mutated[at] = mutated[at].wrapping_add(1 + (next() % 255) as u8);
                    }
                    1 if mutated.len() < 4096 => {
                        // Insert a byte.
                        let at = next() % (mutated.len() + 1);
                        mutated.insert(at, next() as u8);
                    }
                    _ if mutated.len() > 1 => {
                        // Delete a byte.
                        let at = next() % mutated.len();
                        mutated.remove(at);
                    }
                    _ => {}
                }
            }
            let input = String::from_utf8_lossy(&mutated).into_owned();
            let result = std::panic::catch_unwind(|| {
                if let Ok(parsed) = parse_str(&input) {
                    let _ = validate(parsed);
                }
            });
            assert!(
                result.is_ok(),
                "mutation round {round} panicked on input: {input:?}"
            );
        }
    }

    #[test]
    fn relative_paths_warn_but_do_not_fail() {
        let contents = VALID.replace("/srv/thornwa/uploads", "uploads");
        let outcome = validate(parse_str(&contents).expect("parse"));
        assert!(outcome.is_valid());
        assert!(
            outcome
                .warnings
                .iter()
                .any(|w| w.message.contains("relative"))
        );
    }

    // -- The YAML-specific suite (ADR-010: the behaviors noyalib was
    // probed for are pinned here so a dependency bump cannot silently
    // change them). ----------------------------------------------------

    /// The parser rejects multi-document input outright — a config must be
    /// exactly one document (probe (c)).
    #[test]
    fn yaml_multi_document_is_rejected() {
        let contents = format!("{VALID}\n---\napplication:\n  name: other\n");
        let err = parse_str(&contents).expect_err("multi-document input");
        assert!(err.to_string().contains("more than one document"), "{err}");
        assert_eq!(err.exit_code(), 2);
    }

    /// Tabs are never indentation (probe (d)).
    #[test]
    fn tab_indentation_is_rejected() {
        let err = parse_str("application:\n\tname: x").expect_err("tab indentation");
        assert!(err.to_string().contains("tab"), "{err}");
        assert_eq!(err.exit_code(), 2);
    }

    /// An empty document is a parse failure, not a silent empty config.
    #[test]
    fn empty_document_is_rejected() {
        for contents in ["", "   ", "\n\n", "# just a comment\n"] {
            let err = parse_str(contents).expect_err("empty document");
            assert_eq!(err.exit_code(), 2, "{err}");
        }
    }

    /// Alias expansion is budgeted — a billion-laughs pattern errors
    /// cleanly instead of materializing (probe (l)).
    #[test]
    fn alias_bomb_fails_cleanly() {
        let mut bomb = String::from("a: &a [x, y, z]\n");
        for i in 0..2000 {
            bomb.push_str(&format!("b{i}: *a\n"));
        }
        let err = parse_str(&bomb).expect_err("alias bomb must trip a budget");
        assert!(err.to_string().contains("alias"), "{err}");
        assert_eq!(err.exit_code(), 2);
    }

    /// The alias:anchor ratio budget applies to Vaultline's own parse path:
    /// a few aliases of one big anchored list (well under the alias-count
    /// cap above) are refused. RUSTSEC-2026-0333 says noyalib < 0.0.53
    /// skipped this budget for default-shaped configurations. Vaultline's
    /// configuration is not default-shaped (duplicate keys are errors), and
    /// this test passed on 0.0.43 too. It guards against a change that would
    /// move the parser onto the unprotected path. The document is
    /// schema-valid, so no other error can mask the budget.
    #[test]
    fn alias_expansion_ratio_is_enforced_on_the_typed_path() {
        let list: Vec<String> = (0..1000).map(|i| format!("\"/srv/{i}\"")).collect();
        let mut doc = format!(
            "application:\n  name: thornwa\n  sources:\n    files:\n      - name: f0\n        paths: &p [{}]\n",
            list.join(", ")
        );
        for i in 1..40 {
            doc.push_str(&format!("      - name: f{i}\n        paths: *p\n"));
        }
        doc.push_str("  storage:\n    kind: local\n    path: /var/backups\n    password_env: PW\n  retention:\n    keep_last: 2\n");
        let err = parse_str(&doc).expect_err("the expansion budget must trip");
        assert!(err.to_string().contains("alias"), "{err}");
        assert_eq!(err.exit_code(), 2, "{err}");
    }

    /// The YAML 1.2 core schema resolution is pinned (probe (a)): the
    /// legacy 1.1 bool words stay strings, so `name: no` is a valid
    /// application name — but an unquoted `true`/`false` is a boolean and
    /// fails the string field cleanly (probe (n)).
    #[test]
    fn yaml_bool_words_resolution_is_pinned() {
        let contents = VALID.replace("name: \"thornwa\"", "name: no");
        let outcome = validate(parse_str(&contents).expect("parse"));
        assert!(outcome.is_valid(), "{:?}", outcome.errors);
        assert_eq!(outcome.application.expect("application").name, "no");

        let err = parse_str("application:\n  name: true").expect_err("bool into a string");
        assert!(err.to_string().contains("type mismatch"), "{err}");
        assert_eq!(err.exit_code(), 2);
    }

    /// Non-ASCII text parses and validates; a non-ASCII name still fails
    /// the name rule — with a diagnostic, never a crash.
    #[test]
    fn unicode_strings_parse_and_validate() {
        let contents = VALID.replace(
            "description: \"ThornWA compose stack\"",
            "description: \"Привет 世界 🚀\"",
        );
        let outcome = validate(parse_str(&contents).expect("parse"));
        assert!(outcome.is_valid(), "{:?}", outcome.errors);

        let bad = VALID.replace("name: \"thornwa\"", "name: \"日本\"");
        let outcome = validate(parse_str(&bad).expect("parse"));
        assert!(!outcome.is_valid());
        assert!(outcome.errors.iter().any(|e| e.path == "application.name"));
    }

    /// Windows backslash paths are pinned (probe (h)): double-quoted
    /// strings reject unknown escapes, single-quoted strings keep the
    /// backslashes literally.
    #[test]
    fn windows_path_quoting_behavior_is_pinned() {
        let err = parse_str("application:\n  name: x\n  storage:\n    kind: local\n    path: \"C:\\srv\"\n    password_env: P\n  retention:\n    keep_last: 1\n  verification:\n    level: 1\n  sources:\n    files:\n      - name: f\n        paths: [\"/srv\"]\n  restore:\n    steps:\n      - restore_files: { source: f, target: \"/srv\" }\n")
            .expect_err("unknown escape");
        assert!(err.to_string().contains("escape"), "{err}");

        let quoted = VALID.replace("path: /var/backups/thornwa", "path: 'C:\\srv'");
        let outcome = validate(parse_str(&quoted).expect("parse"));
        assert!(outcome.is_valid(), "{:?}", outcome.errors);
        let storage = &outcome.application.expect("application").storage.kind;
        let StorageKind::Local { path } = storage else {
            panic!("expected local storage");
        };
        assert_eq!(path, r"C:\srv");
    }

    /// Type errors carry the line/column span and the field context
    /// (probe (b)).
    #[test]
    fn wrong_types_report_errors() {
        let err = parse_str("application:\n  name: x\n  verification:\n    level: high\n")
            .expect_err("wrong type");
        assert!(err.to_string().contains("line 4"), "{err}");
        assert!(err.to_string().contains("column"), "{err}");
        assert_eq!(err.exit_code(), 2);
    }

    /// Missing required fields are parse errors naming the field.
    #[test]
    fn missing_required_fields_report_errors() {
        let err = parse_str("application:\n  name: x\n").expect_err("missing storage");
        assert!(err.to_string().contains("storage"), "{err}");
        assert_eq!(err.exit_code(), 2);

        let err = parse_str(
            "application:\n  storage:\n    kind: local\n    path: /x\n    password_env: P\n",
        )
        .expect_err("missing name");
        assert!(err.to_string().contains("name"), "{err}");
        assert_eq!(err.exit_code(), 2);
    }

    /// Duplicate keys are rejected (pinned: `duplicate_key_policy = Error`),
    /// keeping the strictness the TOML format had — YAML's default would
    /// silently keep the last (probe (k)).
    #[test]
    fn duplicate_yaml_keys_are_rejected() {
        let contents = VALID.replace("    kind: local\n", "    kind: local\n    kind: s3\n");
        let err = parse_str(&contents).expect_err("duplicate key");
        assert!(err.to_string().contains("duplicate key"), "{err}");
        assert_eq!(err.exit_code(), 2);
    }

    /// The removed v1 TOML format is refused by name — including
    /// case-insensitive extensions (ADR-010: YAML-only, no migration).
    #[test]
    fn v1_toml_paths_are_refused_by_name() {
        let dir = tempfile::tempdir().expect("tempdir");
        for name in ["vaultline.toml", "vaultline.TOML"] {
            let path = dir.path().join(name);
            std::fs::write(&path, "anything").expect("write");
            let err = load(&path).expect_err("v1 toml refused");
            assert!(err.to_string().contains("removed v1 TOML"), "{err}");
            assert_eq!(err.exit_code(), 2);
        }
        let yml = dir.path().join("vaultline.yml");
        std::fs::write(&yml, "not yaml").expect("write");
        let err = load(&yml).expect_err("yml is parsed, not refused");
        assert!(!err.to_string().contains("removed v1 TOML"), "{err}");
    }

    // --- Config v2, named policies and migration (DECISIONS §5, D-4) ---

    /// A v2 file with two policies: the database hourly, everything else
    /// nightly (the default, first declared).
    const V2: &str = r#"
version: 2
application:
  name: shop
  sources:
    files:
      - name: uploads
        paths: ["/srv/shop/uploads"]
  databases:
    - name: main
      kind: sqlite
      path: /srv/shop/db.sqlite
      consistency:
        logical:
          format: sql
      policy: hourly
  storage:
    kind: local
    path: /var/backups/shop
    password_env: RESTIC_PASSWORD_SHOP
  policies:
    - name: nightly
      schedule: "0 3 * * *"
      retention: { keep_daily: 7 }
      verification: { level: 2 }
    - name: hourly
      schedule: "0 * * * *"
      retention: { keep_last: 24 }
      verification: { level: 1 }
  restore:
    steps:
      - restore_files: { source: uploads, target: /srv/shop/uploads }
      - restore_database: { database: main }
      - wait_healthy: { url: "http://localhost/health" }
"#;

    fn errors_of(yaml: &str) -> Vec<String> {
        validate(parse_str(yaml).expect("parse"))
            .errors
            .iter()
            .map(|e| e.to_string())
            .collect()
    }

    #[test]
    fn a_v2_config_with_policies_converts() {
        let outcome = validate(parse_str(V2).expect("parse"));
        assert!(outcome.is_valid(), "{:?}", outcome.errors);
        assert_eq!(outcome.version, 2);
        let app = outcome.application.expect("application");
        assert_eq!(app.policy, "nightly", "the first policy is the default");
        assert_eq!(app.policy_names(), ["nightly", "hourly"]);
        assert_eq!(
            app.retention.keep_daily, 7,
            "the top-level values are the default's"
        );
        assert!(app.has_policies());
        assert_eq!(app.policy_of("database", "main"), "hourly");
        assert_eq!(app.policy_of("source", "uploads"), "nightly");

        let hourly = app.policy_view("hourly").expect("view");
        assert_eq!(hourly.databases.len(), 1);
        assert!(hourly.sources.is_empty());
        assert_eq!(hourly.retention.keep_last, 24);
        assert_eq!(hourly.schedule.as_deref(), Some("0 * * * *"));
        assert_eq!(
            hourly.restore.steps,
            vec![RestoreStep::RestoreDatabase {
                database: "main".into(),
                target_database: None
            }],
            "wait_healthy stays with the default policy"
        );
        let nightly = app.policy_view("nightly").expect("view");
        assert_eq!(nightly.sources.len(), 1);
        assert!(nightly.databases.is_empty());
        assert_eq!(nightly.restore.steps.len(), 2);
        assert!(app.policy_view("weekly").is_none());
        assert_eq!(app.policy_views(None).expect("views").len(), 2);
        assert!(app.policy_views(Some("weekly")).is_err());
    }

    // --- Bounded execution (D-5) ---

    #[test]
    fn durations_parse_as_written_and_refuse_the_rest() {
        assert_eq!(parse_duration("30s"), Ok(30));
        assert_eq!(parse_duration("10m"), Ok(600));
        assert_eq!(parse_duration("2h"), Ok(7200));
        for bad in [
            "",
            "0s",
            "10",
            "1.5m",
            "-1s",
            "+5s",
            "1d",
            "m",
            " 5s",
            "99999999999999999999h",
        ] {
            assert!(parse_duration(bad).is_err(), "{bad:?} accepted");
        }
    }

    #[test]
    fn policy_execution_converts() {
        let yaml = V2.replace(
            "      verification: { level: 2 }\n",
            "      verification: { level: 2 }\n      timeout: 2h\n      retry: { attempts: 3, backoff: 1m }\n      hooks:\n        pre:\n          - { command: [/usr/local/bin/notify, start], timeout: 30s }\n        post:\n          - { command: [notify], on_failure: continue }\n",
        );
        let app = validate(parse_str(&yaml).expect("parse"))
            .application
            .expect("valid");
        let nightly = app.policy_view("nightly").expect("view");
        let ex = &nightly.execution;
        assert_eq!(ex.timeout_secs, Some(7200));
        assert_eq!((ex.retry.attempts, ex.retry.backoff_secs), (3, 60));
        assert_eq!(ex.hooks.pre[0].command, ["/usr/local/bin/notify", "start"]);
        assert_eq!(ex.hooks.pre[0].timeout_secs, Some(30));
        assert_eq!(ex.hooks.pre[0].on_failure, OnFailure::Abort, "the default");
        assert_eq!(ex.hooks.post[0].on_failure, OnFailure::Continue);
        // Defaults: one attempt, no limit, no hooks.
        let hourly = app.policy_view("hourly").expect("view");
        assert_eq!(hourly.execution.retry.attempts, 1);
        assert_eq!(hourly.execution.timeout_secs, None);
        assert!(hourly.execution.hooks.pre.is_empty());
    }

    #[test]
    fn bad_execution_fields_are_each_reported() {
        let yaml = V2.replace(
            "      verification: { level: 2 }\n",
            "      verification: { level: 2 }\n      timeout: soon\n      retry: { attempts: 11, backoff: 0s }\n      hooks:\n        pre:\n          - { command: [] }\n          - { command: [x], timeout: 5x }\n",
        );
        let errors = errors_of(&yaml);
        for expected in [
            "policies[0].timeout",
            "policies[0].retry.attempts",
            "policies[0].retry.backoff",
            "policies[0].hooks.pre[0].command",
            "policies[0].hooks.pre[1].timeout",
        ] {
            assert!(
                errors.iter().any(|e| e.contains(expected)),
                "{expected} missing from {errors:?}"
            );
        }
        // A bare number has no unit: refused at parse time, with its path.
        let bare = V2.replace(
            "      verification: { level: 2 }\n",
            "      verification: { level: 2 }\n      timeout: 30\n",
        );
        let err = parse_str(&bare).expect_err("bare number");
        assert!(
            format!("{err:?}").contains("policies[0].timeout"),
            "{err:?}"
        );
    }

    #[test]
    fn default_policy_overrides_the_first_declared() {
        let yaml = V2.replace("  policies:\n", "  default_policy: hourly\n  policies:\n");
        // uploads now falls to hourly; nightly has no component left.
        let errors = errors_of(&yaml);
        assert!(
            errors
                .iter()
                .any(|e| e.contains("policy \"nightly\" has no sources")),
            "{errors:?}"
        );
        let yaml = yaml.replace(
            "        paths: [\"/srv/shop/uploads\"]\n",
            "        paths: [\"/srv/shop/uploads\"]\n        policy: nightly\n",
        );
        let app = validate(parse_str(&yaml).expect("parse"))
            .application
            .expect("valid");
        assert_eq!(app.policy, "hourly");
        assert_eq!(
            app.policy_names(),
            ["hourly", "nightly"],
            "the default runs first"
        );
    }

    #[test]
    fn policy_references_must_resolve() {
        let errors = errors_of(&V2.replace("      policy: hourly\n", "      policy: weekly\n"));
        assert!(
            errors
                .iter()
                .any(|e| e.contains("application.databases[0].policy")
                    && e.contains("no declared policy \"weekly\"")),
            "{errors:?}"
        );
        let errors =
            errors_of(&V2.replace("  policies:\n", "  default_policy: weekly\n  policies:\n"));
        assert!(
            errors
                .iter()
                .any(|e| e.contains("application.default_policy")),
            "{errors:?}"
        );
        let errors = errors_of(&V2.replace("    - name: hourly\n", "    - name: nightly\n"));
        assert!(
            errors.iter().any(|e| e.contains("duplicate policy name")),
            "{errors:?}"
        );
        let errors = errors_of(&V2.replace("    - name: hourly\n", "    - name: Hourly\n"));
        assert!(
            errors
                .iter()
                .any(|e| e.contains("application.policies[1].name")),
            "{errors:?}"
        );
    }

    #[test]
    fn each_policy_is_validated_with_its_own_path() {
        let errors = errors_of(&V2.replace(
            "retention: { keep_last: 24 }",
            "retention: { keep_last: 0 }",
        ));
        assert!(
            errors
                .iter()
                .any(|e| e.contains("application.policies[1].retention")),
            "{errors:?}"
        );
        let errors = errors_of(&V2.replace("schedule: \"0 * * * *\"", "schedule: \"never\""));
        assert!(
            errors
                .iter()
                .any(|e| e.contains("application.policies[1].schedule")),
            "{errors:?}"
        );
        let errors =
            errors_of(&V2.replace("verification: { level: 1 }", "verification: { level: 9 }"));
        assert!(
            errors
                .iter()
                .any(|e| e.contains("application.policies[1].verification.level")),
            "{errors:?}"
        );
    }

    #[test]
    fn version_2_refuses_top_level_policy_fields_and_needs_a_policy() {
        let yaml = V2.replace(
            "  storage:\n",
            "  schedule: \"0 1 * * *\"\n  retention: { keep_last: 1 }\n  storage:\n",
        );
        let errors = errors_of(&yaml);
        assert!(
            errors
                .iter()
                .any(|e| e.contains("application.schedule") && e.contains("version 2")),
            "{errors:?}"
        );
        assert!(
            errors
                .iter()
                .any(|e| e.contains("application.retention") && e.contains("version 2")),
            "{errors:?}"
        );
        let start = V2.find("  policies:").expect("policies");
        let end = V2.find("  restore:").expect("restore");
        let yaml = format!("{}{}", &V2[..start], &V2[end..]).replace("      policy: hourly\n", "");
        let errors = errors_of(&yaml);
        assert!(
            errors.iter().any(|e| e.contains("at least one policy")),
            "{errors:?}"
        );
    }

    #[test]
    fn version_1_refuses_policies_naming_the_migration() {
        let yaml = VALID.replace(
            "        capture: mirror\n",
            "        capture: mirror\n        policy: nightly\n",
        );
        let errors = errors_of(&yaml);
        assert!(
            errors.iter().any(
                |e| e.contains("application.sources.git[0].policy") && e.contains("version: 2")
            ),
            "{errors:?}"
        );
        let yaml = VALID.replace("  retention:\n", "  default_policy: x\n  retention:\n");
        assert!(
            errors_of(&yaml)
                .iter()
                .any(|e| e.contains("application.default_policy"))
        );
    }

    #[test]
    fn version_1_still_requires_retention_and_verification() {
        let start = VALID.find("  retention:").expect("retention");
        let end = VALID.find("  verification:").expect("verification");
        let yaml = format!("{}{}", &VALID[..start], &VALID[end..]);
        let errors = errors_of(&yaml);
        assert!(
            errors
                .iter()
                .any(|e| e.contains("application.retention") && e.contains("required")),
            "{errors:?}"
        );
    }

    #[test]
    fn newer_versions_are_refused_naming_the_version() {
        let errors = errors_of(&format!("version: 3\n{VALID}"));
        assert!(
            errors.iter().any(|e| e.contains("version 3 is newer")),
            "{errors:?}"
        );
        let errors = errors_of(&format!("version: 0\n{VALID}"));
        assert!(
            errors
                .iter()
                .any(|e| e.contains("version 0 does not exist")),
            "{errors:?}"
        );
        assert_eq!(
            validate(parse_str(&format!("version: 1\n{VALID}")).expect("parse")).version,
            1
        );
        assert!(validate(parse_str(&format!("version: 1\n{VALID}")).expect("parse")).is_valid());
    }

    #[test]
    fn a_v1_config_is_one_default_policy() {
        let app = validate(parse_str(VALID).expect("parse"))
            .application
            .expect("valid");
        assert_eq!(app.policy, "default");
        assert_eq!(app.policy_names(), ["default"]);
        assert!(!app.has_policies());
        let view = app.policy_view("default").expect("view");
        assert_eq!(view.sources, app.sources);
        assert_eq!(view.restore.steps, app.restore.steps);
        assert_eq!(view.retention, app.retention);
    }

    #[test]
    fn migration_round_trips_to_the_same_application() {
        let before = validate(parse_str(VALID).expect("parse"))
            .application
            .expect("valid");
        let Migration::Migrated(v2) = migrate(VALID).expect("migrates") else {
            panic!("a v1 file migrates");
        };
        let outcome = validate(parse_str(&v2).expect("the migrated document parses"));
        assert_eq!(outcome.version, 2);
        assert_eq!(
            outcome.application.as_ref(),
            Some(&before),
            "lossless:\n{v2}"
        );
        assert!(v2.starts_with("version: 2\n"), "{v2}");
        let policies = v2.find("policies:").expect("policies");
        assert!(
            v2.find("storage:").expect("storage") < policies,
            "placed where retention was:\n{v2}"
        );
        assert!(policies < v2.find("restore:").expect("restore"), "{v2}");
        assert_eq!(
            migrate(&v2).expect("v2"),
            Migration::Current,
            "migration is idempotent"
        );
        if std::env::var_os("VAULTLINE_PRINT_MIGRATION").is_some() {
            println!("{v2}");
        }
    }

    #[test]
    fn migration_without_a_schedule_keeps_none() {
        let yaml = VALID.replace("  schedule: \"30 2 * * *\"\n", "");
        let before = validate(parse_str(&yaml).expect("parse"))
            .application
            .expect("valid");
        let Migration::Migrated(v2) = migrate(&yaml).expect("migrates") else {
            panic!()
        };
        assert_eq!(
            validate(parse_str(&v2).expect("parse")).application,
            Some(before)
        );
    }

    #[test]
    fn migration_keeps_strings_that_look_like_other_types() {
        let yaml = VALID
            .replace(
                "description: \"ThornWA compose stack\"",
                "description: \"yes\"",
            )
            .replace("note: \"secrets — reference only\"", "note: \"null\"")
            .replace("path: /var/backups/thornwa", "path: \"0123\"")
            .replace(
                "args: [\"-c\", \"SELECT 1\"]",
                "args: [\"1.5\", \"~\", \"#x\", \"a: b\", \"- c\", \"'q'\"]",
            );
        let before = validate(parse_str(&yaml).expect("parse"))
            .application
            .expect("valid");
        let Migration::Migrated(v2) = migrate(&yaml).expect("migrates") else {
            panic!()
        };
        assert_eq!(
            validate(parse_str(&v2).expect("parse")).application,
            Some(before),
            "{v2}"
        );
    }

    #[test]
    fn migration_refuses_an_invalid_file() {
        let err = migrate(
            &VALID
                .replace("keep_last: 14", "keep_last: 0")
                .replace("keep_daily: 7", "keep_daily: 0")
                .replace("keep_weekly: 4", "keep_weekly: 0")
                .replace("keep_monthly: 6", "keep_monthly: 0")
                .replace("keep_yearly: 1", "keep_yearly: 0"),
        )
        .expect_err("invalid");
        assert!(err.to_string().contains("fix it before migrating"), "{err}");
        assert_eq!(err.exit_code(), 2);
    }

    // ---- D-6: credential sources ----

    fn with_password(source: &str) -> ValidationOutcome {
        let contents = VALID.replace("    password_env: RESTIC_PASSWORD_THORNWA", source);
        validate(parse_str(&contents).expect("parse"))
    }

    #[test]
    fn each_of_the_four_sources_converts() {
        let absolute = if cfg!(windows) {
            "C:\\\\vl\\\\pw"
        } else {
            "/etc/vl/pw"
        };
        for (yaml, expected) in [
            ("    password_env: PW", Secret::Env("PW".into())),
            (
                "    password_credential: restic-pw",
                Secret::Credential("restic-pw".into()),
            ),
            (
                &*format!("    password_file: \"{absolute}\""),
                Secret::File(absolute.replace("\\\\", "\\")),
            ),
            (
                "    password_command: [pass, show, backup]",
                Secret::Command(vec!["pass".into(), "show".into(), "backup".into()]),
            ),
        ] {
            let outcome = with_password(yaml);
            assert!(outcome.is_valid(), "{yaml}: {:?}", outcome.errors);
            assert_eq!(
                outcome.application.expect("app").storage.password,
                expected,
                "{yaml}"
            );
        }
    }

    #[test]
    fn two_sources_for_one_secret_are_refused() {
        let outcome = with_password("    password_env: PW\n    password_command: [pass, show]");
        let err = outcome
            .errors
            .iter()
            .find(|e| e.path.starts_with("application.storage.password"))
            .unwrap_or_else(|| panic!("{:?}", outcome.errors));
        assert!(err.message.contains("exactly one source"), "{err:?}");
        assert!(
            err.message.contains("password_env, password_command"),
            "{err:?}"
        );
        // The database URL too.
        let contents = VALID.replace(
            "      url_env: THORNWA_DATABASE_URL",
            "      url_env: THORNWA_DATABASE_URL\n      url_file: /etc/vl/url",
        );
        let outcome = validate(parse_str(&contents).expect("parse"));
        assert!(
            outcome
                .errors
                .iter()
                .any(|e| e.path.contains("databases[0].url")
                    && e.message.contains("exactly one source")),
            "{:?}",
            outcome.errors
        );
    }

    #[test]
    fn invalid_sources_are_refused_without_quoting_them() {
        for (yaml, path) in [
            (
                "    password_credential: \"../etc/shadow\"",
                "password_credential",
            ),
            ("    password_credential: \"\"", "password_credential"),
            ("    password_file: relative/pw", "password_file"),
            ("    password_command: []", "password_command"),
            ("    password_command: [\"\"]", "password_command"),
        ] {
            let outcome = with_password(yaml);
            let err = outcome
                .errors
                .iter()
                .find(|e| e.path.ends_with(path))
                .unwrap_or_else(|| panic!("{yaml}: {:?}", outcome.errors));
            assert!(
                !err.message.contains("shadow") && !err.message.contains("relative"),
                "{err:?}"
            );
        }
        let outcome = with_password("");
        assert!(
            outcome
                .errors
                .iter()
                .any(|e| e.path == "application.storage.password_env"
                    && e.message.contains("exactly one source")),
            "{:?}",
            outcome.errors
        );
    }
}
