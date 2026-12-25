//! The full command surface (docs/cli.md is the reference): `init`,
//! `validate`, `backup run|list|verify|inspect|prune`, `restore`,
//! `schedule run`, `doctor`, `status`, `timer generate|install`, and
//! `version`.
//!
//! Exit codes (the documented contract): 0 success · 1 operational · 2
//! usage/config. Logs go to stderr; stdout carries command output only.

use std::io::{BufRead, IsTerminal, Write};
use std::path::PathBuf;

use clap::{Parser, Subcommand};
use serde::Serialize;
use tracing::info;
use vaultline_core::config::{
    parse_str, read_config_file, refuse_v1_toml, validate, validate_application_name,
};
use vaultline_core::error::{ErrorKind, VaultlineError};
use vaultline_core::model::VerificationLevel;

use crate::logging::LogFormat;
use crate::template::{self, TemplateKind};

#[derive(Parser)]
#[command(
    name = "vaultline",
    version,
    about = "Application-aware backup & disaster recovery for Linux VPSes",
    long_about = "vaultline turns one declarative Application Recovery Definition into \
                  scheduled, verified, restorable backups — orchestrating mature backup \
                  engines (restic) instead of reimplementing them."
)]
pub struct Cli {
    /// Log output format: json (default, the machine-readable contract) or pretty.
    #[arg(
        long,
        global = true,
        value_enum,
        default_value = "json",
        env = "VAULTLINE_LOG_FORMAT"
    )]
    pub log_format: LogFormat,

    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand)]
pub enum Command {
    /// Write a commented YAML configuration template for a storage backend
    /// (never overwrites an existing file).
    Init(InitArgs),
    /// Validate a vaultline.yml and report every problem.
    Validate(ValidateArgs),
    /// Back up an application and inspect its recorded snapshots.
    Backup(BackupArgs),
    /// Restore a snapshot by executing the definition's restore procedure
    /// (sandbox-then-promote; never overwrites existing files).
    Restore(crate::restore::RestoreArgs),
    /// Run whatever the definition's schedules make due (backup and/or
    /// verification) and explain what ran and why.
    Schedule(crate::schedule::ScheduleArgs),
    /// Check the environment: configuration, tools, state, storage.
    Doctor(crate::ops::DoctorArgs),
    /// Summarize one application's records against its definition.
    Status(crate::ops::StatusArgs),
    /// Generate or install the systemd service/timer units.
    Timer(crate::timer::TimerArgs),
    /// Report the versioned surfaces (binary, state schema, engine).
    Version(VersionArgs),
    /// Manage this host's state: rebuild it from the repository.
    State(crate::rebuild::StateArgs),
    /// Validate or migrate a configuration file.
    Config(crate::migrate::ConfigArgs),
    /// Show the recorded operations of an application, newest first.
    History(crate::history::HistoryArgs),
    /// Serve the local JSON API for the dashboard (127.0.0.1:8737 by default).
    Serve(crate::serve::ServeArgs),
}

impl Command {
    /// The JSON schema name (`vaultline.<name>/1`) and whether `--json` was
    /// requested.
    pub fn contract(&self) -> (&'static str, bool) {
        match self {
            Command::Init(_) => ("init", false),
            Command::Validate(a) => ("validate", a.json),
            Command::Backup(b) => match &b.command {
                BackupCommand::Run(a) => ("backup-run", a.json),
                BackupCommand::List(a) => ("backup-list", a.json),
                BackupCommand::Verify(a) => ("backup-verify", a.json),
                BackupCommand::Inspect(a) => ("backup-inspect", a.json),
                BackupCommand::Prune(a) => ("backup-prune", a.json),
                BackupCommand::Unlock(_) => ("backup-unlock", false),
            },
            Command::Restore(a) => ("restore", a.json),
            Command::Schedule(s) => match &s.command {
                crate::schedule::ScheduleCommand::Run(a) => ("schedule-run", a.json),
            },
            Command::Doctor(a) => ("doctor", a.json),
            Command::Status(a) => ("status", a.json),
            Command::Timer(_) => ("timer", false),
            Command::Version(a) => ("version", a.json),
            Command::State(s) => match &s.command {
                crate::rebuild::StateCommand::Rebuild(a) => ("state-rebuild", a.json),
            },
            Command::Config(c) => match &c.command {
                crate::migrate::ConfigCommand::Migrate(a) => ("config-migrate", a.json),
                crate::migrate::ConfigCommand::Validate(a) => ("validate", a.json),
            },
            Command::History(a) => ("history", a.json),
            Command::Serve(_) => ("serve", false),
        }
    }
}

#[derive(clap::Args)]
pub struct VersionArgs {
    /// Machine-readable output on stdout.
    #[arg(long)]
    pub json: bool,
}

#[derive(clap::Args)]
pub struct BackupArgs {
    #[command(subcommand)]
    pub command: BackupCommand,
}

#[derive(Subcommand)]
pub enum BackupCommand {
    /// Execute the recovery definition: capture the sources, record the snapshot.
    Run(crate::backup::BackupRunArgs),
    /// List the snapshots recorded for this application.
    List(crate::backup::BackupListArgs),
    /// Verify a snapshot against the definition's policy (L3 cross-check,
    /// L4 content comparison, L5 SQLite rehearsal) and record the level
    /// actually reached in the state.
    Verify(crate::restore::BackupVerifyArgs),
    /// Show a snapshot's full record.
    Inspect(crate::restore::BackupInspectArgs),
    /// Enforce the retention policy: plan per-snapshot keep/forget
    /// decisions with reasons; forget + reclaim only with --apply.
    Prune(crate::prune::BackupPruneArgs),
    /// Remove stale restic repository locks left by an interrupted run
    /// (restic's own `unlock`: live locks are never removed).
    Unlock(crate::unlock::BackupUnlockArgs),
}

#[derive(clap::Args)]
pub struct InitArgs {
    /// Application name for the template (lowercase alphanumerics and
    /// dashes). Prompted on a terminal when omitted; defaults to
    /// "example-app" when stdin is not a terminal.
    #[arg(long)]
    pub name: Option<String>,

    /// The storage backend template: local, s3, sftp, or ftp (the backends
    /// Vaultline implements — prompted on a terminal when omitted).
    #[arg(long, value_enum)]
    pub template: Option<TemplateKind>,

    /// Where to write the template.
    #[arg(long, default_value = "vaultline.yml")]
    pub config: PathBuf,
}

#[derive(clap::Args)]
pub struct ValidateArgs {
    /// The configuration file to validate.
    #[arg(long, default_value = "vaultline.yml")]
    pub config: PathBuf,

    /// Machine-readable result on stdout (exit code unchanged).
    #[arg(long)]
    pub json: bool,
}

pub fn run_version(args: VersionArgs) -> Result<(), VaultlineError> {
    // The versioned surfaces (the release-checklist contract): the
    // binary version, the state-file schema version, and the engine
    // the CLI orchestrates. `--json` is machine-readable; the human
    // form stays plain for scripts.
    if args.json {
        crate::output::json(serde_json::json!({
            "name": "vaultline",
            "version": env!("CARGO_PKG_VERSION"),
            "state_schema": vaultline_core::state::STATE_VERSION,
            "engine": "restic",
        }));
    } else {
        println!("vaultline {}", env!("CARGO_PKG_VERSION"));
        println!("state schema: v{}", vaultline_core::state::STATE_VERSION);
        println!("backup engine: restic (orchestrated via its --json contract)");
    }
    Ok(())
}

pub fn run_init(args: InitArgs) -> Result<(), VaultlineError> {
    refuse_v1_toml(&args.config)?;

    let interactive = std::io::stdin().is_terminal() && std::io::stderr().is_terminal();
    let mut stdin = std::io::stdin().lock();
    let mut stderr = std::io::stderr().lock();

    // The name: the flag wins; a terminal prompts (empty = example-app);
    // otherwise the default applies.
    let name = match args.name {
        Some(name) => name,
        None if interactive => prompt_name(&mut stdin, &mut stderr)?,
        None => "example-app".to_string(),
    };
    validate_application_name(&name)
        .map_err(|e| VaultlineError::new(ErrorKind::Config, e.to_string()))?;

    // The template: the flag wins; a terminal prompts (empty = local);
    // a non-terminal without the flag fails safely rather than guessing.
    let kind = match args.template {
        Some(kind) => kind,
        None if interactive => prompt_backend(&mut stdin, &mut stderr)?,
        None => {
            return Err(VaultlineError::new(
                ErrorKind::Usage,
                format!(
                    "--template is required when stdin is not a terminal; choose one of: {}",
                    TemplateKind::ALL
                        .iter()
                        .map(|k| k.name())
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            ));
        }
    };

    // Safe by default: `init` is generative, not destructive — it never
    // overwrites. Removing or moving an existing file is an explicit human act.
    if args.config.exists() {
        return Err(VaultlineError::new(
            ErrorKind::Config,
            format!(
                "refusing to overwrite existing file {} (safe by default — move or remove it first)",
                args.config.display()
            ),
        ));
    }

    let contents = template::render(kind, &name);
    std::fs::write(&args.config, &contents).map_err(|e| {
        VaultlineError::with_source(
            ErrorKind::Io,
            format!("cannot write {}", args.config.display()),
            e,
        )
    })?;
    info!(config = %args.config.display(), bytes = contents.len(), "wrote configuration template");

    // The template is promised to be valid — re-check the invariant at the
    // boundary rather than trusting it.
    let outcome = validate(parse_str(&contents).map_err(|e| {
        VaultlineError::new(
            ErrorKind::Internal,
            format!("the generated template does not parse — this is a bug: {e}"),
        )
    })?);
    if !outcome.is_valid() {
        return Err(VaultlineError::new(
            ErrorKind::Internal,
            format!(
                "the generated template is invalid — this is a bug: {:?}",
                outcome.errors
            ),
        ));
    }

    println!(
        "wrote {} ({} bytes); configuration valid",
        args.config.display(),
        contents.len()
    );
    println!(
        "next: set the values marked CHANGE and export the env vars the configuration names, \
         then `vaultline validate` and `vaultline backup run`"
    );
    Ok(())
}

/// Ask for the application name on a terminal. Empty input selects the
/// default; invalid input explains itself and re-prompts; EOF is a usage
/// error (nothing was chosen).
fn prompt_name(reader: &mut dyn BufRead, writer: &mut dyn Write) -> Result<String, VaultlineError> {
    loop {
        write!(writer, "application name [example-app]: ").ok();
        writer.flush().ok();
        let mut line = String::new();
        let read = reader.read_line(&mut line).map_err(|e| {
            VaultlineError::with_source(ErrorKind::Io, "cannot read the prompt input", e)
        })?;
        if read == 0 {
            return Err(no_choice_made());
        }
        let name = line.trim().to_string();
        if name.is_empty() {
            return Ok("example-app".to_string());
        }
        match validate_application_name(&name) {
            Ok(()) => return Ok(name),
            Err(e) => {
                writeln!(writer, "{e}").ok();
            }
        }
    }
}

/// Ask for the storage backend template on a terminal. Empty input selects
/// local; unknown input re-prompts; EOF is a usage error.
fn prompt_backend(
    reader: &mut dyn BufRead,
    writer: &mut dyn Write,
) -> Result<TemplateKind, VaultlineError> {
    writeln!(writer, "storage backend templates:").ok();
    for (i, kind) in TemplateKind::ALL.iter().enumerate() {
        writeln!(writer, "  {}) {}", i + 1, kind.name()).ok();
    }
    loop {
        write!(writer, "choose a backend [1]: ").ok();
        writer.flush().ok();
        let mut line = String::new();
        let read = reader.read_line(&mut line).map_err(|e| {
            VaultlineError::with_source(ErrorKind::Io, "cannot read the prompt input", e)
        })?;
        if read == 0 {
            return Err(no_choice_made());
        }
        let choice = line.trim();
        if choice.is_empty() {
            return Ok(TemplateKind::Local);
        }
        if let Ok(index) = choice.parse::<usize>()
            && let Some(kind) = TemplateKind::ALL.get(index.wrapping_sub(1))
        {
            return Ok(*kind);
        }
        if let Some(kind) = TemplateKind::from_name(choice) {
            return Ok(kind);
        }
        writeln!(
            writer,
            "not a supported backend — choose one of: {}",
            TemplateKind::ALL
                .iter()
                .map(|k| k.name())
                .collect::<Vec<_>>()
                .join(", ")
        )
        .ok();
    }
}

/// The EOF case: nothing was chosen, so nothing gets generated.
fn no_choice_made() -> VaultlineError {
    VaultlineError::new(
        ErrorKind::Usage,
        format!(
            "no choice read from the terminal — pass --template with one of: {}",
            TemplateKind::ALL
                .iter()
                .map(|k| k.name())
                .collect::<Vec<_>>()
                .join(", ")
        ),
    )
}

pub fn run_validate(args: ValidateArgs) -> Result<(), VaultlineError> {
    // The shared pre-checks (removed-format refusal, existence, the size
    // cap) — `validate` must enforce the same hardening as every other
    // command that parses a configuration.
    let contents = read_config_file(&args.config)?;

    let parsed = parse_str(&contents)?;
    let outcome = validate(parsed);

    if args.json {
        emit_json(&outcome);
        if !outcome.is_valid() {
            // The JSON payload already carries the full error list; the exit
            // code still follows the documented contract.
            return Err(VaultlineError::new(
                ErrorKind::Config,
                format!("configuration invalid: {} error(s)", outcome.errors.len()),
            ));
        }
        return Ok(());
    }

    if let Some(app) = &outcome.application {
        if outcome.version == 1 {
            eprintln!(
                "warning: {}",
                vaultline_core::config::v1_warning(&args.config)
            );
        }
        for warning in &outcome.warnings {
            eprintln!("warning: {warning}");
        }
        println!(
            "configuration valid: {} ({} source(s), {} database(s), {} volume(s), verification {}, storage {}, {} restore step(s))",
            app.name,
            app.sources.len(),
            app.databases.len(),
            app.volumes.len(),
            verification_label(app.verification.level),
            storage_label(&app.storage),
            app.restore.steps.len(),
        );
    } else {
        // All failures, never first-error-only (SOT Section 10.8).
        for error in &outcome.errors {
            eprintln!("error: {error}");
        }
        return Err(VaultlineError::new(
            ErrorKind::Config,
            format!(
                "configuration invalid: {} error(s) in {}",
                outcome.errors.len(),
                args.config.display()
            ),
        ));
    }

    Ok(())
}

fn verification_label(level: VerificationLevel) -> String {
    format!("L{}", level.to_number())
}

fn storage_label(storage: &vaultline_core::model::StorageTarget) -> String {
    match &storage.kind {
        vaultline_core::model::StorageKind::Local { .. } => "local".to_string(),
        vaultline_core::model::StorageKind::S3Compatible { .. } => "s3".to_string(),
        vaultline_core::model::StorageKind::Sftp { .. } => "sftp".to_string(),
        vaultline_core::model::StorageKind::Ftp { tls, .. } => {
            crate::ops::ftp_label(*tls).to_string()
        }
    }
}

#[derive(Serialize)]
struct ValidateJson<'a> {
    valid: bool,
    config_version: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    application: Option<&'a str>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    errors: Vec<ValidateJsonError>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    warnings: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    summary: Option<ValidateJsonSummary>,
}

#[derive(Serialize)]
struct ValidateJsonError {
    path: String,
    message: String,
}

#[derive(Serialize)]
struct ValidateJsonSummary {
    sources: usize,
    databases: usize,
    volumes: usize,
    verification_level: u8,
    storage: String,
    restore_steps: usize,
    policies: Vec<String>,
}

fn emit_json(outcome: &vaultline_core::config::ValidationOutcome) {
    let json = match &outcome.application {
        Some(app) => ValidateJson {
            valid: true,
            config_version: outcome.version,
            application: Some(&app.name),
            errors: Vec::new(),
            warnings: outcome.warnings.iter().map(|w| w.message.clone()).collect(),
            summary: Some(ValidateJsonSummary {
                sources: app.sources.len(),
                databases: app.databases.len(),
                volumes: app.volumes.len(),
                verification_level: app.verification.level.to_number(),
                storage: storage_label(&app.storage),
                restore_steps: app.restore.steps.len(),
                policies: app.policy_names(),
            }),
        },
        None => ValidateJson {
            valid: false,
            config_version: outcome.version,
            application: None,
            errors: outcome
                .errors
                .iter()
                .map(|e| ValidateJsonError {
                    path: e.path.clone(),
                    message: e.message.clone(),
                })
                .collect(),
            warnings: Vec::new(),
            summary: None,
        },
    };
    crate::output::json(serde_json::to_value(&json).expect("validation result serializes"));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_backend_accepts_a_number() {
        let mut reader = "2\n".as_bytes();
        let mut writer = Vec::new();
        assert_eq!(
            prompt_backend(&mut reader, &mut writer).unwrap(),
            TemplateKind::S3
        );
    }

    #[test]
    fn prompt_backend_accepts_a_name() {
        let mut reader = "sftp\n".as_bytes();
        let mut writer = Vec::new();
        assert_eq!(
            prompt_backend(&mut reader, &mut writer).unwrap(),
            TemplateKind::Sftp
        );
    }

    #[test]
    fn prompt_backend_defaults_to_local_on_empty() {
        let mut reader = "\n".as_bytes();
        let mut writer = Vec::new();
        assert_eq!(
            prompt_backend(&mut reader, &mut writer).unwrap(),
            TemplateKind::Local
        );
    }

    #[test]
    fn prompt_backend_retries_then_accepts() {
        let mut reader = "bogus\n9\ngcs\n1\n".as_bytes();
        let mut writer = Vec::new();
        assert_eq!(
            prompt_backend(&mut reader, &mut writer).unwrap(),
            TemplateKind::Local
        );
        let printed = String::from_utf8(writer).unwrap();
        assert!(printed.contains("not a supported backend"), "{printed}");
    }

    #[test]
    fn prompt_backend_offers_ftp_last() {
        for input in ["4\n", "ftp\n"] {
            let mut reader = input.as_bytes();
            let mut writer = Vec::new();
            assert_eq!(
                prompt_backend(&mut reader, &mut writer).unwrap(),
                TemplateKind::Ftp
            );
        }
    }

    #[test]
    fn prompt_backend_eof_is_a_usage_error() {
        let mut reader = "".as_bytes();
        let mut writer = Vec::new();
        let err = prompt_backend(&mut reader, &mut writer).unwrap_err();
        assert_eq!(err.kind, ErrorKind::Usage);
        assert!(err.to_string().contains("--template"), "{}", err);
    }

    #[test]
    fn prompt_name_defaults_to_example_app_on_empty() {
        let mut reader = "\n".as_bytes();
        let mut writer = Vec::new();
        assert_eq!(
            prompt_name(&mut reader, &mut writer).unwrap(),
            "example-app"
        );
    }

    #[test]
    fn prompt_name_retries_on_invalid_then_accepts() {
        let mut reader = "BAD NAME!\nthornwa\n".as_bytes();
        let mut writer = Vec::new();
        assert_eq!(prompt_name(&mut reader, &mut writer).unwrap(), "thornwa");
        let printed = String::from_utf8(writer).unwrap();
        assert!(printed.contains("1-63"), "{printed}");
    }

    #[test]
    fn prompt_name_eof_is_a_usage_error() {
        let mut reader = "".as_bytes();
        let mut writer = Vec::new();
        let err = prompt_name(&mut reader, &mut writer).unwrap_err();
        assert_eq!(err.kind, ErrorKind::Usage);
        assert!(err.to_string().contains("--template"), "{}", err);
    }
}
