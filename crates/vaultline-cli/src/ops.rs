//! `vaultline doctor` and `vaultline status` — the diagnosis surface.
//!
//! `doctor` checks the environment (configuration, tools, state file,
//! storage connectivity) and reports each check as ok / warning / error
//! with details; the exit code is 0 only when nothing errored. `status`
//! summarizes one application's records against its definition: snapshots,
//! verification levels, schedules and due-ness, and the retention
//! projection. Neither command mutates anything.

use std::path::{Path, PathBuf};

use chrono::Utc;

use vaultline_core::config;
use vaultline_core::error::{ErrorKind, Result, VaultlineError};
use vaultline_core::health::{self, PolicyInput, Reason, Reconciliation, State as Health};
use vaultline_core::model::DatabaseType;
use vaultline_core::retention::plan_by_policy;
use vaultline_core::state::State;

use crate::backup::{repo_url, resolve_password, restic_storage_opts, state_dir, storage_envs};
use crate::database::locate_tool;
use crate::engine::Restic;

// ---------------------------------------------------------------------------
// doctor
// ---------------------------------------------------------------------------

#[derive(clap::Args)]
pub struct DoctorArgs {
    #[arg(long, default_value = "vaultline.yml")]
    pub config: PathBuf,

    /// Machine-readable result on stdout (exit code unchanged).
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum CheckStatus {
    Ok,
    Warning,
    Error,
}

impl CheckStatus {
    fn as_str(&self) -> &'static str {
        match self {
            CheckStatus::Ok => "ok",
            CheckStatus::Warning => "warning",
            CheckStatus::Error => "error",
        }
    }
}

#[derive(Debug)]
struct Check {
    name: String,
    status: CheckStatus,
    detail: String,
}

/// Run `<tool> --version`; success = the tool exists and runs.
fn probe_version(tool: &std::path::Path) -> std::result::Result<String, String> {
    let output = crate::process::Cmd::new(tool)
        .arg("--version")
        .output()
        .map_err(|e| format!("cannot start {}: {e}", tool.display()))?;
    if !output.status.success() {
        return Err(format!(
            "{} failed to run (exit {:?})",
            tool.display(),
            output.status.code()
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout)
        .lines()
        .next()
        .unwrap_or("(no version output)")
        .trim()
        .to_string())
}

fn dump_tool_for(kind: DatabaseType) -> (&'static str, &'static str) {
    match kind {
        DatabaseType::PostgreSql => ("VAULTLINE_PGDUMP", "pg_dump"),
        DatabaseType::MySql | DatabaseType::MariaDb => ("VAULTLINE_MYSQLDUMP", "mysqldump"),
        DatabaseType::Sqlite => ("VAULTLINE_SQLITE3", "sqlite3"),
    }
}

/// The scheduled runs' secrets (audit B6, the part 2.0.1 left out): when
/// this application's systemd units are installed, the env file they read
/// must exist and define every secret variable the config names. Names
/// only: a value is never read into a message. `None` when no unit is
/// installed (nothing to check).
fn timer_env_check(units_installed: bool, env_file: &Path, names: &[String]) -> Option<Check> {
    if !units_installed {
        return None;
    }
    let check = |status, detail: String| {
        Some(Check {
            name: "timer environment".to_string(),
            status,
            detail,
        })
    };
    let contents = match std::fs::read_to_string(env_file) {
        Ok(contents) => contents,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return check(
                CheckStatus::Error,
                format!(
                    "the systemd units are installed, but {} does not exist: scheduled runs cannot read {} (docs/vps.md §7)",
                    env_file.display(),
                    names.join(", ")
                ),
            );
        }
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            return check(
                CheckStatus::Warning,
                format!(
                    "{} exists but is not readable by this user (expected: root-only); run doctor as root to check it",
                    env_file.display()
                ),
            );
        }
        Err(e) => {
            return check(
                CheckStatus::Error,
                format!("cannot read {}: {e}", env_file.display()),
            );
        }
    };
    let defined: Vec<&str> = contents
        .lines()
        .map(str::trim)
        .filter(|line| !line.starts_with('#'))
        .filter_map(|line| line.split_once('=').map(|(name, _)| name.trim()))
        .collect();
    let missing: Vec<&str> = names
        .iter()
        .map(String::as_str)
        .filter(|name| !defined.contains(name))
        .collect();
    if !missing.is_empty() {
        return check(
            CheckStatus::Error,
            format!(
                "{} does not define {}: scheduled runs will fail to authenticate",
                env_file.display(),
                missing.join(", ")
            ),
        );
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = std::fs::metadata(env_file)
            && meta.permissions().mode() & 0o077 != 0
        {
            return check(
                CheckStatus::Warning,
                format!(
                    "{} defines every secret variable but is readable by group or others; chmod 600 it",
                    env_file.display()
                ),
            );
        }
    }
    check(
        CheckStatus::Ok,
        format!("{} defines {}", env_file.display(), names.join(", ")),
    )
}

/// The history file: readable, how damaged, and whether the next
/// operation can write it.
/// A state directory open to group or others (DECISIONS §6.8): one made
/// by 2.x, or by hand. Vaultline creates it 0700 and never changes the
/// mode of an existing one, so doctor says so.
#[cfg(unix)]
fn state_dir_check(state_dir: &Path) -> Option<Check> {
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(state_dir).ok()?.permissions().mode() & 0o777;
    (mode & 0o077 != 0).then(|| Check {
        name: "state directory".to_string(),
        status: CheckStatus::Warning,
        detail: format!(
            "{} is open to group or others (mode {mode:o}); it holds the state, the history and the API token: run `chmod 700` on it",
            state_dir.display()
        ),
    })
}

fn history_check(state_dir: &Path, found: &vaultline_core::history::HistoryRead) -> Check {
    let check = |status, detail| Check {
        name: "history".to_string(),
        status,
        detail,
    };
    if let Some(unreadable) = &found.unreadable {
        return check(CheckStatus::Error, unreadable.clone());
    }
    // The directory is created on the first operation: probe the nearest
    // existing one.
    let dir = state_dir.join("history");
    let probe = [dir.as_path(), state_dir].into_iter().find(|d| d.is_dir());
    if let Some(probe) = probe
        && let Err(e) = tempfile::NamedTempFile::new_in(probe)
    {
        return check(
            CheckStatus::Error,
            format!("{} is not writable: {e}", probe.display()),
        );
    }
    let damaged = found.malformed + usize::from(found.torn_tail) + found.newer_schema;
    if damaged > 0 {
        return check(
            CheckStatus::Warning,
            format!(
                "{damaged} line(s) skipped: {} malformed, torn tail {}, {} from a newer Vaultline (vaultline history lists them)",
                found.malformed, found.torn_tail, found.newer_schema
            ),
        );
    }
    let ops = vaultline_core::history::operations(&found.events).len();
    check(
        CheckStatus::Ok,
        if found.exists {
            format!("{ops} operation(s) recorded")
        } else {
            "no operation recorded yet".to_string()
        },
    )
}

/// A clock behind the history makes schedules and health wrong (D-7).
fn clock_check(
    found: &vaultline_core::history::HistoryRead,
    now: chrono::DateTime<Utc>,
) -> Option<Check> {
    let latest = found.events.iter().map(|e| e.at).max()?;
    let behind = latest - now;
    Some(if behind > chrono::Duration::minutes(5) {
        Check {
            name: "clock".to_string(),
            status: CheckStatus::Error,
            detail: format!(
                "the clock reads {}, {} minute(s) before the latest history entry ({}); fix the clock — schedules and health depend on it",
                now.to_rfc3339(),
                behind.num_minutes(),
                latest.to_rfc3339()
            ),
        }
    } else {
        Check {
            name: "clock".to_string(),
            status: CheckStatus::Ok,
            detail: format!(
                "not behind the latest history entry ({})",
                latest.to_rfc3339()
            ),
        }
    })
}

/// The systemd version from `systemctl --version`'s first line.
fn systemd_version(first_line: &str) -> Option<u32> {
    let mut words = first_line.split_whitespace();
    (words.next()? == "systemd")
        .then(|| words.next()?.parse().ok())
        .flatten()
}

/// systemd ≥ 250 can decrypt credentials for a unit (D-6).
fn systemd_check() -> Option<Check> {
    let out = crate::process::Cmd::new("systemctl")
        .arg("--version")
        .timeout(Some(std::time::Duration::from_secs(10)))
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let version = systemd_version(text.lines().next().unwrap_or(""))?;
    Some(Check {
        name: "systemd".to_string(),
        status: CheckStatus::Ok,
        detail: if version >= 250 {
            format!(
                "systemd {version}: encrypted unit credentials (LoadCredentialEncrypted=) are available"
            )
        } else {
            format!(
                "systemd {version}: encrypted unit credentials need 250; timers read secrets from the env file"
            )
        },
    })
}

pub fn run_doctor(args: DoctorArgs) -> Result<()> {
    let mut checks: Vec<Check> = Vec::new();

    // Configuration.
    let app = match config::load(&args.config) {
        Ok(app) => {
            checks.push(Check {
                name: "config".to_string(),
                status: CheckStatus::Ok,
                detail: format!(
                    "{}: {} source(s), {} database(s), {} volume(s), verification L{}",
                    app.name,
                    app.sources.len(),
                    app.databases.len(),
                    app.volumes.len(),
                    app.verification.level.to_number()
                ),
            });
            Some(app)
        }
        Err(e) => {
            checks.push(Check {
                name: "config".to_string(),
                status: CheckStatus::Error,
                detail: e.to_string(),
            });
            None
        }
    };

    // restic: present, and at or above the 3.0 floor (DECISIONS §9).
    let restic_check = Restic::locate_unchecked()
        .and_then(|restic| restic.version_line())
        .and_then(|line| crate::engine::check_restic_version(&line).map(|_| line));
    checks.push(match restic_check {
        Ok(version) => Check {
            name: "restic".to_string(),
            status: CheckStatus::Ok,
            detail: version,
        },
        Err(e) => Check {
            name: "restic".to_string(),
            status: CheckStatus::Error,
            detail: e.to_string(),
        },
    });

    // Dump tools: one check per distinct engine kind declared; plus rclone,
    // which restic needs for ftp storage (ADR-011).
    if let Some(app) = &app {
        let mut tools: Vec<(&str, &str)> = Vec::new();
        for db in &app.databases {
            let tool = dump_tool_for(db.kind);
            if !tools.contains(&tool) {
                tools.push(tool);
            }
        }
        if matches!(
            app.storage.kind,
            vaultline_core::model::StorageKind::Ftp { .. }
        ) {
            tools.push(("VAULTLINE_RCLONE_BIN", "rclone"));
        }
        for (env_name, tool_name) in tools {
            let name = format!("tool:{tool_name}");
            match locate_tool(env_name, tool_name) {
                Ok(path) => match probe_version(&path) {
                    Ok(version) => checks.push(Check {
                        name: name.clone(),
                        status: CheckStatus::Ok,
                        detail: version,
                    }),
                    Err(message) => checks.push(Check {
                        name: name.clone(),
                        status: CheckStatus::Error,
                        detail: message,
                    }),
                },
                Err(e) => checks.push(Check {
                    name: name.clone(),
                    status: CheckStatus::Error,
                    detail: e.to_string(),
                }),
            }
        }
    }

    // State file.
    let state = match State::load(&state_dir()?.join("state.json")) {
        Ok(state) => {
            let count: usize = state
                .applications
                .values()
                .map(|app_state| app_state.snapshots.len())
                .sum();
            checks.push(Check {
                name: "state".to_string(),
                status: CheckStatus::Ok,
                detail: if count == 0 {
                    "readable; no snapshots recorded yet".to_string()
                } else {
                    format!("readable; {count} snapshot record(s)")
                },
            });
            Some(state)
        }
        Err(e) => {
            checks.push(Check {
                name: "state".to_string(),
                status: CheckStatus::Error,
                detail: e.to_string(),
            });
            None
        }
    };

    // Credential sources (D-6): each is looked at, never read into the
    // report; a command is not run.
    if let Some(app) = &app {
        let problems: Vec<String> = crate::timer::secrets(app)
            .into_iter()
            .filter_map(credential_problem)
            .collect();
        checks.push(Check {
            name: "credentials".to_string(),
            status: if problems.is_empty() {
                CheckStatus::Ok
            } else {
                CheckStatus::Warning
            },
            detail: if problems.is_empty() {
                let sources: Vec<String> = crate::timer::secrets(app)
                    .iter()
                    .map(|s| s.describe())
                    .collect();
                format!("available: {} (commands are not run)", sources.join(", "))
            } else {
                problems.join("; ")
            },
        });
    }

    // Storage connectivity (needs the password).
    if let Some(app) = &app {
        match resolve_password(app) {
            Err(e) => checks.push(Check {
                name: "storage".to_string(),
                status: CheckStatus::Warning,
                detail: format!("skipped: {e} (the repository needs the password to be probed)"),
            }),
            Ok(password) => match Restic::locate() {
                Err(_) => {
                    // restic's own check already reported this.
                }
                Ok(restic) => {
                    // A storage setup error (unset FTP password, missing
                    // rclone) is a failed check, not an aborted report.
                    let listed = repo_url(app).and_then(|repo| {
                        let extra_envs = storage_envs(app)?;
                        let storage_opts = restic_storage_opts(app)?;
                        restic.list_snapshots(&repo, &password, &extra_envs, &storage_opts)
                    });
                    match listed {
                        Ok(snapshots) => checks.push(Check {
                            name: "storage".to_string(),
                            status: CheckStatus::Ok,
                            detail: format!(
                                "repository reachable; {} engine snapshot(s)",
                                snapshots.len()
                            ),
                        }),
                        Err(e) if e.to_string().contains("repository does not exist") => {
                            checks.push(Check {
                                name: "storage".to_string(),
                                status: CheckStatus::Warning,
                                detail: "repository not created yet — the first backup run initializes it"
                                    .to_string(),
                            });
                        }
                        Err(e) => checks.push(Check {
                            name: "storage".to_string(),
                            status: CheckStatus::Error,
                            detail: e.to_string(),
                        }),
                    }
                }
            },
        }
    }

    // Scheduled runs (Linux, systemd): installed units read their secrets
    // from the env file `timer install` names.
    if let (true, Some(app)) = (cfg!(target_os = "linux"), &app) {
        let units = Path::new("/etc/systemd/system");
        let installed = [
            format!("vaultline-{}.service", app.name),
            format!("vaultline-{}-verify.service", app.name),
        ]
        .iter()
        .any(|unit| units.join(unit).exists());
        let env_file = crate::timer::env_file(app);
        if let Some(check) = timer_env_check(
            installed,
            Path::new(&env_file),
            &crate::timer::secret_env_names(app),
        ) {
            checks.push(check);
        }
    }

    // History (D-2, D-7): readable, undamaged, and its directory writable;
    // and the clock is not behind it.
    if let Some(app) = &app {
        let state_dir = state_dir()?;
        let found = vaultline_core::history::read(&state_dir, &app.name);
        checks.push(history_check(&state_dir, &found));
        #[cfg(unix)]
        checks.extend(state_dir_check(&state_dir));
        if let Some(check) = clock_check(&found, Utc::now()) {
            checks.push(check);
        }
    }

    // systemd (Linux): its version, and whether installed units still
    // match this configuration.
    if let (true, Some(app)) = (cfg!(target_os = "linux"), &app) {
        if let Some(check) = systemd_check() {
            checks.push(check);
        }
        match crate::timer::unit_drift(app, &args.config, Path::new("/etc/systemd/system")) {
            Ok(None) => {}
            Ok(Some(drift)) if drift.is_empty() => checks.push(Check {
                name: "units".to_string(),
                status: CheckStatus::Ok,
                detail: "the installed units match the configuration".to_string(),
            }),
            Ok(Some(drift)) => checks.push(Check {
                name: "units".to_string(),
                status: CheckStatus::Warning,
                detail: format!(
                    "the installed units do not match the configuration ({}); run vaultline timer install",
                    drift.join(", ")
                ),
            }),
            Err(e) => checks.push(Check {
                name: "units".to_string(),
                status: CheckStatus::Warning,
                detail: e.to_string(),
            }),
        }
    }

    // Recorded snapshots whose engine copy is gone (pruned or lost) — a
    // cross-check that does not need the storage probe to be reachable.
    if let (Some(state), Some(app)) = (&state, &app) {
        let recorded: usize = state
            .applications
            .get(&app.name)
            .map(|s| s.snapshots.len())
            .unwrap_or(0);
        let pruned = state
            .applications
            .get(&app.name)
            .map(|s| s.operations.prunes.iter().map(|p| p.forgotten.len()).sum())
            .unwrap_or(0);
        if recorded > 0 {
            checks.push(Check {
                name: "snapshots".to_string(),
                status: CheckStatus::Ok,
                detail: format!("{recorded} recorded; {pruned} pruned by applied runs"),
            });
        }
    }

    // Details carry error text: never a secret in them (D-7 security).
    if let Some(app) = &app {
        for check in &mut checks {
            check.detail = crate::history::redact(app, &check.detail);
        }
    }

    let errored = checks
        .iter()
        .filter(|c| c.status == CheckStatus::Error)
        .count();
    let warned = checks
        .iter()
        .filter(|c| c.status == CheckStatus::Warning)
        .count();

    if args.json {
        crate::output::json(serde_json::json!({
            "healthy": errored == 0,
            "checks": checks.iter().map(|c| serde_json::json!({
                "name": c.name,
                "status": c.status.as_str(),
                "detail": c.detail,
            })).collect::<Vec<_>>(),
        }));
    } else {
        for check in &checks {
            println!(
                "{}\t{}\t{}",
                check.status.as_str(),
                check.name,
                check.detail
            );
        }
    }

    if errored > 0 {
        return Err(VaultlineError::new(
            ErrorKind::Operational,
            format!("doctor found {errored} failing check(s) ({warned} warning(s))"),
        ));
    }
    if !args.json {
        println!("healthy: all checks passed ({warned} warning(s))");
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// status
// ---------------------------------------------------------------------------

#[derive(clap::Args)]
pub struct StatusArgs {
    #[arg(long, default_value = "vaultline.yml")]
    pub config: PathBuf,

    /// Machine-readable result on stdout (exit code unchanged).
    #[arg(long)]
    pub json: bool,

    /// Do not list the repository: `recoverable` is then unknown.
    #[arg(long)]
    pub offline: bool,
}

/// Health reasons that concern the whole application, not one policy.
fn app_reasons(
    app: &vaultline_core::model::Application,
    state_dir: &Path,
    state: &State,
    state_error: Option<&str>,
    found: &vaultline_core::history::HistoryRead,
) -> Vec<Reason> {
    let mut reasons = Vec::new();
    if let Some(message) = state_error {
        reasons.push(Reason::new(
            Health::Unknown,
            "state-unreadable",
            format!("the state file cannot be read: {message}"),
        ));
    }
    if let Some(unreadable) = &found.unreadable {
        reasons.push(Reason::new(
            Health::Unknown,
            "history-unreadable",
            unreadable.clone(),
        ));
    }
    let damaged = found.malformed + usize::from(found.torn_tail) + found.newer_schema;
    if damaged > 0 {
        reasons.push(Reason::new(
            Health::Warn,
            "history-damaged",
            format!("{damaged} history line(s) were skipped (see vaultline history)"),
        ));
    }
    if let Some(prune) = state
        .applications
        .get(&app.name)
        .and_then(|s| s.operations.prunes.last())
        .filter(|p| !p.reclaimed)
    {
        reasons.push(Reason::new(
            Health::Warn,
            "reclaim-pending",
            format!(
                "the prune applied at {} did not reclaim its space; the next backup prune --apply retries it",
                prune.at
            ),
        ));
    }
    if let Some(holder) = vaultline_core::state::lock_holder(state_dir)
        && let Some(pid) = holder.pid
        && !crate::backup::holder_is_alive(pid, holder.started.as_deref())
    {
        reasons.push(Reason::new(
                    Health::Warn,
                    "stale-lock",
                    format!(
                        "a state lock left by process {pid}, which is no longer running, is held; the next run reclaims it"
                    ),
                ));
    }
    reasons
}

/// One read-only repository listing for `recoverable` (D-7).
fn reconcile(app: &vaultline_core::model::Application, offline: bool) -> Reconciliation {
    if offline {
        return Reconciliation::Offline;
    }
    let listed = resolve_password(app).and_then(|password| {
        let restic = Restic::locate()?;
        let repo = repo_url(app)?;
        let extra_envs = storage_envs(app)?;
        let storage_opts = restic_storage_opts(app)?;
        restic.list_snapshots_no_lock(&repo, &password, &extra_envs, &storage_opts)
    });
    match listed {
        Ok(lines) => Reconciliation::Listed(
            lines
                .iter()
                .filter_map(|line| {
                    let id = line.get("id")?.as_str()?.to_string();
                    let tagged = line
                        .get("tags")
                        .and_then(|t| t.as_array())
                        .is_some_and(|tags| tags.iter().any(|t| t == "vaultline"));
                    Some((id, tagged))
                })
                .collect(),
        ),
        Err(e) => Reconciliation::Failed(crate::history::redact(app, &e.to_string())),
    }
}

pub fn run_status(args: StatusArgs) -> Result<()> {
    let app = config::load(&args.config)?;
    let state_dir = state_dir()?;
    // An unreadable state is an UNKNOWN reason, never an abort (§12.9).
    let (state, state_error) = match State::load(&state_dir.join("state.json")) {
        Ok(state) => (state, None),
        Err(e) => (State::new(), Some(e.to_string())),
    };
    let now = Utc::now();
    let recorded = state
        .applications
        .get(&app.name)
        .map(|s| s.snapshots.as_slice())
        .unwrap_or(&[]);
    let operations = state
        .applications
        .get(&app.name)
        .map(|s| &s.operations)
        .cloned()
        .unwrap_or_default();

    let last_backup = recorded.iter().map(|s| s.timestamp).max();
    let latest = recorded.iter().max_by_key(|s| s.timestamp);
    let pruned_count = operations
        .prunes
        .iter()
        .map(|p| p.forgotten.len())
        .sum::<usize>();
    // Only the snapshots no prune forgot count toward the policy (H2).
    let live = state
        .applications
        .get(&app.name)
        .map(|s| s.live_snapshots())
        .unwrap_or_default();
    let retention = plan_by_policy(&live, &app);
    let retention_kept = retention.iter().filter(|d| d.is_kept()).count();
    let retention_forgettable = retention.len() - retention_kept;
    let next_backup = next_label(app.schedule.as_deref(), last_backup, now);
    let next_verify = next_label(
        app.verification.schedule.as_deref(),
        operations.last_verify_at,
        now,
    );

    let policy_level = app.verification.level.to_number();
    let latest_level = latest
        .map(|s| s.integrity.highest_verified_level.to_number())
        .unwrap_or(0);

    // Health (D-7): per policy, plus the application's own reasons.
    let found = vaultline_core::history::read(&state_dir, &app.name);
    let ops = vaultline_core::history::operations(&found.events);
    let running = crate::history::running_op(&state_dir, &app.name);
    let reconciliation = reconcile(&app, args.offline);
    let general = app_reasons(&app, &state_dir, &state, state_error.as_deref(), &found);
    let policies: Vec<_> = crate::backup::policy_views(&app, None)?
        .iter()
        .map(|view| {
            health::policy_health(
                &PolicyInput {
                    policy: &view.policy,
                    schedule: view.schedule.as_deref(),
                    verify_schedule: view.verification.schedule.as_deref(),
                    ops: &ops,
                    snapshots: &live,
                    running_op: running.as_deref(),
                },
                &reconciliation,
                now,
            )
        })
        .collect();
    let overall = health::worst(
        policies
            .iter()
            .map(|p| p.state)
            .chain(general.iter().map(|r| r.state)),
    );
    crate::output::set_exit_code(overall.exit_code());

    if args.json {
        crate::output::json(serde_json::json!({
                "application": app.name,
                "storage": storage_label(&app.storage),
                "snapshots": {
                    "recorded": recorded.len(),
                    "pruned": pruned_count,
                    "last_backup_at": last_backup,
                    "latest_id": latest.map(|s| s.id.clone()),
                    "latest_verification_level": latest_level,
                    "policy_verification_level": policy_level,
                },
                "schedules": {
                    "backup": { "cron": app.schedule, "next": next_backup },
                    "verification": {
                        "cron": app.verification.schedule,
                        "next": next_verify,
                        "last_run_at": operations.last_verify_at,
                    },
                },
                "retention": {
                    "policy": app.retention,
                    "projected_kept": retention_kept,
                    "projected_forgettable": retention_forgettable,
                },
                "operations": {
                    "prune_runs": operations.prunes.len(),
                    "last_prune_at": operations.last_prune_at,
                },
                "health": {
                    "state": overall,
                    "offline": args.offline,
                    "reasons": general,
                    "policies": policies,
                },
        }));
        return Ok(());
    }

    println!("health: {}", overall.as_str());
    for reason in general
        .iter()
        .chain(policies.iter().flat_map(|p| &p.reasons))
    {
        println!(
            "  {}: {} ({})",
            reason.state.as_str(),
            reason.message,
            reason.code
        );
    }
    for p in &policies {
        let at = |s: &Option<health::OpSummary>| {
            s.as_ref().map_or_else(
                || "never".to_string(),
                |s| match s.level {
                    Some(level) => format!(
                        "{} (L{level}: {})",
                        s.at.to_rfc3339(),
                        s.level_meaning.unwrap_or("?")
                    ),
                    None => format!("{} ({})", s.at.to_rfc3339(), s.outcome),
                },
            )
        };
        println!("policy {}: {}", p.policy, p.state.as_str());
        println!("  last backed up: {}", at(&p.last_successful_backup));
        println!("  last verified: {}", at(&p.last_verified));
        println!("  last repository check: {}", at(&p.last_check));
        println!(
            "  recoverable: {} — {}",
            serde_json::to_value(p.recoverable)
                .ok()
                .and_then(|v| v.as_str().map(str::to_string))
                .unwrap_or_default(),
            p.recoverable_reason
        );
    }

    println!("application: {}", app.name);
    println!("storage: {}", storage_label(&app.storage));
    println!(
        "snapshots: {} recorded, {} pruned",
        recorded.len(),
        pruned_count
    );
    match last_backup {
        Some(ts) => println!("last backup: {}", ts.to_rfc3339()),
        None => println!("last backup: never"),
    }
    match latest {
        Some(snapshot) => println!(
            "latest snapshot: {} (verification L{} of required L{})",
            snapshot.id, latest_level, policy_level
        ),
        None => println!("latest snapshot: none"),
    }
    println!("backup schedule: {}", next_backup);
    println!("verification schedule: {}", next_verify);
    println!(
        "retention: {} recorded, policy keeps {}, {} would be forgotten",
        recorded.len(),
        retention_kept,
        retention_forgettable
    );
    println!(
        "prune: {} applied run(s), last at {}",
        operations.prunes.len(),
        operations
            .last_prune_at
            .map(|t| t.to_rfc3339())
            .unwrap_or_else(|| "never".to_string())
    );
    Ok(())
}

fn storage_label(storage: &vaultline_core::model::StorageTarget) -> &'static str {
    match &storage.kind {
        vaultline_core::model::StorageKind::Local { .. } => "local",
        vaultline_core::model::StorageKind::S3Compatible { .. } => "s3",
        vaultline_core::model::StorageKind::Sftp { .. } => "sftp",
        vaultline_core::model::StorageKind::Ftp { tls, .. } => ftp_label(*tls),
    }
}

/// The ftp storage label always names its transport security — plaintext
/// FTP is never shown as a bare "ftp" (ADR-011).
pub(crate) fn ftp_label(tls: vaultline_core::model::FtpTls) -> &'static str {
    match tls {
        vaultline_core::model::FtpTls::Explicit => "ftp (FTPS, explicit TLS)",
        vaultline_core::model::FtpTls::Implicit => "ftp (FTPS, implicit TLS)",
        vaultline_core::model::FtpTls::None => "ftp (PLAINTEXT — unencrypted)",
    }
}

fn next_label(
    schedule: Option<&str>,
    anchor: Option<chrono::DateTime<Utc>>,
    now: chrono::DateTime<Utc>,
) -> String {
    let Some(expr) = schedule else {
        return "none declared".to_string();
    };
    let Ok(schedule) = vaultline_core::cron::parse_schedule(expr) else {
        return "invalid schedule".to_string();
    };
    match vaultline_core::cron::next_after(&schedule, anchor.unwrap_or(now)) {
        Some(next) => format!("\"{expr}\" — next occurrence {}", next.to_rfc3339()),
        None => format!("\"{expr}\" — no future occurrence"),
    }
}

/// Why a secret source cannot be read now, without reading it.
fn credential_problem(secret: &vaultline_core::model::Secret) -> Option<String> {
    use vaultline_core::model::Secret;
    let source = secret.describe();
    match secret {
        Secret::Env(name) => std::env::var_os(name)
            .is_none()
            .then(|| format!("{source} is not set")),
        Secret::Credential(name) => match std::env::var_os("CREDENTIALS_DIRECTORY") {
            None => Some(format!(
                "{source}: CREDENTIALS_DIRECTORY is not set (only a unit with LoadCredential={name} has it)"
            )),
            Some(dir) => (!std::path::Path::new(&dir).join(name).is_file())
                .then(|| format!("{source} is not in $CREDENTIALS_DIRECTORY")),
        },
        Secret::File(path) => {
            let meta = std::fs::metadata(path);
            match meta {
                Err(e) => Some(format!("{source}: {}", e.kind())),
                #[cfg(unix)]
                Ok(meta) if std::os::unix::fs::MetadataExt::mode(&meta) & 0o077 != 0 => Some(
                    format!("{source} is open to group or others (chmod 600 it)"),
                ),
                Ok(_) => None,
            }
        }
        Secret::Command(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dump_tool_mapping_is_stable() {
        assert_eq!(
            dump_tool_for(DatabaseType::PostgreSql),
            ("VAULTLINE_PGDUMP", "pg_dump")
        );
        assert_eq!(
            dump_tool_for(DatabaseType::MySql),
            ("VAULTLINE_MYSQLDUMP", "mysqldump")
        );
        assert_eq!(
            dump_tool_for(DatabaseType::MariaDb),
            ("VAULTLINE_MYSQLDUMP", "mysqldump")
        );
        assert_eq!(
            dump_tool_for(DatabaseType::Sqlite),
            ("VAULTLINE_SQLITE3", "sqlite3")
        );
    }

    #[test]
    fn systemd_versions_parse() {
        assert_eq!(systemd_version("systemd 255 (255.4-1ubuntu8)"), Some(255));
        assert_eq!(systemd_version("systemd 249"), Some(249));
        assert_eq!(systemd_version("something 255"), None);
        assert_eq!(systemd_version(""), None);
    }

    fn read_history(dir: &Path, lines: &str) -> vaultline_core::history::HistoryRead {
        std::fs::create_dir_all(dir.join("history")).expect("dir");
        std::fs::write(dir.join("history").join("shop.jsonl"), lines).expect("write");
        vaultline_core::history::read(dir, "shop")
    }

    const LINE: &str = r#"{"schema":"vaultline.history/1","seq":1,"event":"started","op":"o1","kind":"backup","app":"shop","at":"2030-01-01T00:00:00.000Z"}"#;

    #[test]
    fn doctor_reports_history_damage_and_a_clock_behind_it() {
        let dir = tempfile::tempdir().expect("tempdir");
        let empty = vaultline_core::history::read(dir.path(), "shop");
        let ok = history_check(dir.path(), &empty);
        assert_eq!(ok.status, CheckStatus::Ok, "{}", ok.detail);
        assert!(
            clock_check(&empty, Utc::now()).is_none(),
            "no history, no clock check"
        );

        let found = read_history(dir.path(), &format!("{LINE}\nnot json\n"));
        let damaged = history_check(dir.path(), &found);
        assert_eq!(damaged.status, CheckStatus::Warning, "{}", damaged.detail);
        assert!(damaged.detail.contains("1 malformed"), "{}", damaged.detail);

        // The entry is in 2030: today's clock is behind it.
        let behind = clock_check(&found, Utc::now()).expect("check");
        assert_eq!(behind.status, CheckStatus::Error, "{}", behind.detail);
        let later = chrono::DateTime::parse_from_rfc3339("2030-01-01T00:01:00Z")
            .expect("ts")
            .to_utc();
        assert_eq!(
            clock_check(&found, later).expect("check").status,
            CheckStatus::Ok
        );
    }

    #[cfg(unix)]
    #[test]
    fn doctor_warns_about_a_state_directory_open_to_others() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755))
            .expect("chmod");
        let check = state_dir_check(dir.path()).expect("a warning");
        assert_eq!(check.status, CheckStatus::Warning);
        assert!(check.detail.contains("chmod 700"), "{}", check.detail);
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))
            .expect("chmod");
        assert!(state_dir_check(dir.path()).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn doctor_reports_an_unwritable_history_directory() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().expect("tempdir");
        let found = read_history(dir.path(), &format!("{LINE}\n"));
        let history = dir.path().join("history");
        std::fs::set_permissions(&history, std::fs::Permissions::from_mode(0o500)).expect("chmod");
        // root writes anyway: the check is meaningful only for a user.
        if tempfile::NamedTempFile::new_in(&history).is_err() {
            let check = history_check(dir.path(), &found);
            assert_eq!(check.status, CheckStatus::Error, "{}", check.detail);
            assert!(check.detail.contains("not writable"), "{}", check.detail);
        }
        std::fs::set_permissions(&history, std::fs::Permissions::from_mode(0o700)).expect("chmod");
    }

    #[test]
    fn next_label_shapes() {
        let now = chrono::DateTime::parse_from_rfc3339("2026-09-07T10:00:00Z")
            .expect("ts")
            .to_utc();
        assert_eq!(next_label(None, None, now), "none declared");
        assert!(next_label(Some("0 3 * * *"), None, now).contains("next occurrence"));
        assert!(next_label(Some("junk"), None, now).contains("invalid"));
    }

    #[test]
    fn doctor_reports_missing_timer_secrets_by_name_only() {
        // Audit B6: installed units with an env file that lacks a variable
        // fail at their first scheduled run; doctor now says so.
        let dir = tempfile::tempdir().expect("tempdir");
        let env = dir.path().join("thornwa.env");
        let names = vec!["PW".to_string(), "AWS_KEY".to_string()];

        assert!(
            timer_env_check(false, &env, &names).is_none(),
            "no units: no check"
        );

        let missing = timer_env_check(true, &env, &names).expect("check");
        assert_eq!(missing.status, CheckStatus::Error);
        assert!(
            missing.detail.contains("does not exist"),
            "{}",
            missing.detail
        );

        std::fs::write(&env, "# comment\nPW=s3cr3t-value\n").expect("env");
        let partial = timer_env_check(true, &env, &names).expect("check");
        assert_eq!(partial.status, CheckStatus::Error);
        assert!(partial.detail.contains("AWS_KEY"), "{}", partial.detail);
        assert!(
            !partial.detail.contains("s3cr3t"),
            "a value leaked: {}",
            partial.detail
        );

        std::fs::write(&env, "PW=s3cr3t-value\nAWS_KEY = k3y-value\n").expect("env");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&env, std::fs::Permissions::from_mode(0o644)).expect("chmod");
            let open = timer_env_check(true, &env, &names).expect("check");
            assert_eq!(open.status, CheckStatus::Warning, "{}", open.detail);
            std::fs::set_permissions(&env, std::fs::Permissions::from_mode(0o600)).expect("chmod");
        }
        let complete = timer_env_check(true, &env, &names).expect("check");
        assert_eq!(complete.status, CheckStatus::Ok, "{}", complete.detail);
        assert!(!complete.detail.contains("s3cr3t") && !complete.detail.contains("k3y"));
    }
}
