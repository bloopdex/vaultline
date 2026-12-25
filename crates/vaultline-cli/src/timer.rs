//! `vaultline timer generate` / `vaultline timer install` — the systemd
//! story (the design philosophy's "boring technology: single static
//! binary + config + systemd timer").
//!
//! One service per job plus one timer per declared schedule:
//! - `vaultline-<app>.service` runs `backup run` (when
//!   `application.schedule` is declared), started by
//!   `vaultline-<app>.timer` with the cron translated to `OnCalendar`,
//! - `vaultline-<app>-verify.service` runs `backup verify latest` (when
//!   `verification.schedule` is declared), started by its own timer.
//!
//! Both timers are `Persistent=true` (systemd catches up a run missed
//! while the host was down). `generate` writes the unit files anywhere
//! (any platform); `install` writes them into `/etc/systemd/system`,
//! daemon-reloads, and enables the timers — Linux only, and it never
//! starts them (starting is an explicit `--now`).
//!
//! With several policies (config v2), each policy gets its own pair,
//! `vaultline-<app>-<policy>[-verify]`, running the job with
//! `--policy <policy>`.
//!
//! A definition with no schedules at all generates nothing and errors:
//! there is nothing to schedule.

use std::path::{Path, PathBuf};

use vaultline_core::config;
use vaultline_core::error::{ErrorKind, Result, VaultlineError};

#[derive(clap::Args)]
pub struct TimerArgs {
    #[command(subcommand)]
    pub command: TimerCommand,
}

#[derive(clap::Subcommand)]
pub enum TimerCommand {
    /// Write the systemd unit files to a directory (default:
    /// ./vaultline-systemd). Regeneration overwrites the files — they are
    /// derived artifacts.
    Generate(TimerGenerateArgs),
    /// Install the units into /etc/systemd/system, daemon-reload, and
    /// enable the timers (Linux only; use --now to also start them).
    Install(TimerInstallArgs),
}

#[derive(clap::Args)]
pub struct TimerGenerateArgs {
    #[arg(long, default_value = "vaultline.yml")]
    pub config: PathBuf,

    /// The directory the unit files are written to.
    #[arg(long, default_value = "vaultline-systemd")]
    pub out: PathBuf,
}

#[derive(clap::Args)]
pub struct TimerInstallArgs {
    #[arg(long, default_value = "vaultline.yml")]
    pub config: PathBuf,

    /// Also start the timers (systemctl enable --now).
    #[arg(long)]
    pub now: bool,
}

/// The absolute path of the configuration file as the generated unit will
/// see it (the unit runs from the host's root context).
fn absolute_config(path: &Path) -> Result<String> {
    if path.is_absolute() {
        Ok(path.to_string_lossy().into_owned())
    } else {
        let cwd = std::env::current_dir().map_err(|e| {
            VaultlineError::with_source(ErrorKind::Io, "cannot resolve the current directory", e)
        })?;
        Ok(cwd.join(path).to_string_lossy().into_owned())
    }
}

/// The vaultline binary the units will invoke — this generator itself.
fn current_binary() -> Result<String> {
    std::env::current_exe()
        .map(|p| p.to_string_lossy().into_owned())
        .map_err(|e| {
            VaultlineError::with_source(
                ErrorKind::Operational,
                "cannot determine the vaultline binary path for the unit files",
                e,
            )
        })
}

/// systemd unit-file escaping: `%` introduces specifiers, so literal
/// percents are doubled. The only character systemd units require this
/// for.
fn escape_unit(value: &str) -> String {
    value.replace('%', "%%")
}

/// One `ExecStart=` word: systemd splits the line on whitespace and
/// expands `$VAR`, so a path with a space (`/opt/my tools/vaultline`)
/// became two words (audit Low). Such a word is double-quoted with C-style
/// escapes, and `$` is doubled. `%` is already doubled by `escape_unit`.
fn exec_word(word: &str) -> String {
    let word = word.replace('$', "$$");
    if word.is_empty()
        || word.contains(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '\\'))
    {
        format!("\"{}\"", word.replace('\\', "\\\\").replace('"', "\\\""))
    } else {
        word
    }
}

/// Two applications can map to one unit name (`x-verify`'s backup unit is
/// `x`'s verification unit). Writing over a unit that belongs to another
/// application would silently re-point its schedule (audit Low), so an
/// existing unit is replaced only when its `Description=` names the same
/// job for the same application; that line has had one format since 1.0.
fn refuse_foreign_unit(path: &Path, service: &str) -> Result<()> {
    let Ok(existing) = std::fs::read_to_string(path) else {
        return Ok(());
    };
    let description = |text: &str| {
        text.lines()
            .find(|line| line.starts_with("Description="))
            .map(str::to_string)
    };
    match (description(&existing), description(service)) {
        (Some(theirs), Some(ours)) if theirs != ours => Err(VaultlineError::new(
            ErrorKind::Config,
            format!(
                "{} already exists and belongs to another job ({}); refusing to overwrite it. Rename one of the applications, or remove that unit if it is no longer used",
                path.display(),
                theirs.trim_start_matches("Description=")
            ),
        )),
        _ => Ok(()),
    }
}

/// Where a unit's secrets live: a root-only `KEY=value` file systemd reads
/// at start (audit H5 — services never inherit a login shell's
/// environment, so an `export` before `timer install` reached no run).
/// Values never go into the unit files themselves.
pub(crate) fn env_file(app: &vaultline_core::model::Application) -> String {
    format!("/etc/vaultline/{}.env", app.name)
}

/// The environment-variable NAMES a scheduled run reads secrets from
/// (repository password, storage and database credentials) — names only.
pub(crate) fn secret_env_names(app: &vaultline_core::model::Application) -> Vec<String> {
    let names = secrets(app)
        .into_iter()
        .filter_map(|s| s.env_name().map(str::to_string));
    let mut unique: Vec<String> = Vec::new();
    for name in names {
        if !unique.contains(&name) {
            unique.push(name);
        }
    }
    unique
}

/// Every secret source the configuration names (all policies).
pub(crate) fn secrets(
    app: &vaultline_core::model::Application,
) -> Vec<&vaultline_core::model::Secret> {
    use vaultline_core::model::{DatabaseConnection, StorageKind};
    let mut all = vec![&app.storage.password];
    match &app.storage.kind {
        StorageKind::S3Compatible {
            access_key,
            secret_key,
            ..
        } => all.extend([access_key, secret_key]),
        StorageKind::Ftp { ftp_password, .. } => all.push(ftp_password),
        StorageKind::Local { .. } | StorageKind::Sftp { .. } => {}
    }
    for db in &app.databases {
        if let DatabaseConnection::Url(secret) = &db.connection {
            all.push(secret);
        }
    }
    all
}

/// The systemd credential names the configuration uses (`*_credential`).
pub(crate) fn credential_names(app: &vaultline_core::model::Application) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for secret in secrets(app) {
        if let vaultline_core::model::Secret::Credential(name) = secret
            && !names.contains(name)
        {
            names.push(name.clone());
        }
    }
    names
}

/// `LoadCredential=` lines for the `*_credential` sources (D-6). Without a
/// path, systemd (250 and newer) looks the credential up in its credstore
/// directories, e.g. `/etc/credstore/<name>`.
fn load_credentials(app: &vaultline_core::model::Application) -> String {
    let names = credential_names(app);
    if names.is_empty() {
        return String::new();
    }
    let mut lines = String::from(
        "# systemd credentials: /etc/credstore/<name> (root, chmod 600), or add\n# an explicit path: LoadCredential=<name>:/path (needed before systemd 250).\n",
    );
    for name in names {
        lines.push_str(&format!("LoadCredential={name}\n"));
    }
    lines
}

/// The hint printed after writing units: which variables the env file must
/// define (names, never values).
fn env_hint(app: &vaultline_core::model::Application) -> String {
    let names = secret_env_names(app);
    let mut hint = if names.is_empty() {
        "secrets: no environment variables are needed (the unit files never contain secrets)"
            .to_string()
    } else {
        format!(
            "secrets: the services read {} from {} — create it as root with `KEY=value` lines and `chmod 600` (the unit files never contain secrets)",
            names.join(", "),
            env_file(app)
        )
    };
    let credentials = credential_names(app);
    if !credentials.is_empty() {
        hint.push_str(&format!(
            "\nsystemd credentials: put {} in /etc/credstore/ (root, chmod 600); the services load them with LoadCredential=",
            credentials.join(", ")
        ));
    }
    let hyphenated: Vec<&str> = names
        .iter()
        .filter(|n| n.contains('-'))
        .map(String::as_str)
        .collect();
    if !hyphenated.is_empty() {
        hint.push_str(&format!(
            "\nwarning: systemd ignores variable names containing '-' ({}); rename them in the configuration (e.g. '-' → '_')",
            hyphenated.join(", ")
        ));
    }
    hint
}

/// Build the unit pair for one job: (service contents, timer contents,
/// timer unit name). `None` for both when the schedule is absent.
#[cfg(test)]
fn build_units(
    app: &vaultline_core::model::Application,
    binary: &str,
    config_path: &str,
    job: Job,
) -> Result<Option<(String, String, String)>> {
    build_policy_units(app, binary, config_path, job, None)
}

/// Every unit pair of the configuration: one per job, per policy when
/// there are several. Unit names must not collide.
fn all_units(
    app: &vaultline_core::model::Application,
    binary: &str,
    config_path: &str,
) -> Result<Vec<(String, String, String)>> {
    let mut units: Vec<(String, String, String)> = Vec::new();
    let views = if app.has_policies() {
        crate::backup::policy_views(app, None)?
    } else {
        vec![app.clone()]
    };
    for view in &views {
        let policy = app.has_policies().then_some(view.policy.as_str());
        for job in [Job::Backup, Job::Verify] {
            if let Some(pair) = build_policy_units(view, binary, config_path, job, policy)? {
                if units.iter().any(|u| u.2 == pair.2) {
                    return Err(VaultlineError::new(
                        ErrorKind::Config,
                        format!(
                            "two policies would share the systemd unit name {}; rename one of them",
                            pair.2
                        ),
                    ));
                }
                units.push(pair);
            }
        }
    }
    Ok(units)
}

/// Whether the units installed in `dir` still match what `timer install`
/// would write now (D-7): `None` when none of them is installed, else
/// each unit that differs or is missing.
pub(crate) fn unit_drift(
    app: &vaultline_core::model::Application,
    config: &Path,
    dir: &Path,
) -> Result<Option<Vec<String>>> {
    let binary = escape_unit(&current_binary()?);
    let config_path = escape_unit(&absolute_config(config)?);
    let mut installed = false;
    let mut drift = Vec::new();
    for (service, timer, name) in all_units(app, &binary, &config_path)? {
        for (suffix, wanted) in [("service", service), ("timer", timer)] {
            let unit = format!("{name}.{suffix}");
            match std::fs::read_to_string(dir.join(&unit)) {
                Ok(have) => {
                    installed = true;
                    if have != wanted {
                        drift.push(format!("{unit} differs"));
                    }
                }
                Err(_) => drift.push(format!("{unit} is missing")),
            }
        }
    }
    Ok(installed.then_some(drift))
}

fn build_policy_units(
    app: &vaultline_core::model::Application,
    binary: &str,
    config_path: &str,
    job: Job,
    policy: Option<&str>,
) -> Result<Option<(String, String, String)>> {
    let (schedule, description, command_args, suffix) = match job {
        Job::Backup => (
            app.schedule.as_deref(),
            "vaultline backup",
            "backup run",
            "",
        ),
        Job::Verify => (
            app.verification.schedule.as_deref(),
            "vaultline verification",
            "backup verify latest",
            "-verify",
        ),
    };
    let Some(schedule) = schedule else {
        return Ok(None);
    };
    let on_calendar = vaultline_core::cron::to_on_calendar(schedule).map_err(|message| {
        VaultlineError::new(
            ErrorKind::Config,
            format!("the schedule \"{schedule}\" cannot be expressed as a systemd OnCalendar value: {message}"),
        )
    })?;

    let (unit, command_args, description) = match policy {
        None => (
            format!("vaultline-{}{suffix}", app.name),
            command_args.to_string(),
            description.to_string(),
        ),
        Some(policy) => (
            format!("vaultline-{}-{policy}{suffix}", app.name),
            format!("{command_args} --policy {policy}"),
            format!("{description} (policy {policy})"),
        ),
    };
    let service = format!(
        "[Unit]\nDescription={description} for {name}\n\n[Service]\nType=oneshot\n# Secrets ({names}) come from this root-only file (chmod 600),\n# never from the unit itself. '-': a missing file is reported by vaultline.\nEnvironmentFile=-{env_file}\n{credentials}ExecStart={binary} {command_args} --config {config_path}\n",
        binary = exec_word(binary),
        config_path = exec_word(config_path),
        name = app.name,
        names = match secret_env_names(app) {
            names if names.is_empty() => "none".to_string(),
            names => escape_unit(&names.join(", ")),
        },
        env_file = escape_unit(&env_file(app)),
        credentials = load_credentials(app),
    );
    let timer = format!(
        "[Unit]\nDescription={description} timer for {name}\n\n[Timer]\nOnCalendar={on_calendar}\nPersistent=true\nUnit={unit}.service\n\n[Install]\nWantedBy=timers.target\n",
        name = app.name,
    );
    Ok(Some((service, timer, unit)))
}

#[derive(Clone, Copy)]
enum Job {
    Backup,
    Verify,
}

pub fn run_timer(args: TimerArgs) -> Result<()> {
    match args.command {
        TimerCommand::Generate(args) => run_generate(args),
        TimerCommand::Install(args) => run_install(args),
    }
}

fn run_generate(args: TimerGenerateArgs) -> Result<()> {
    let app = config::load(&args.config)?;
    let binary = escape_unit(&current_binary()?);
    let config_path = escape_unit(&absolute_config(&args.config)?);

    let units = all_units(&app, &binary, &config_path)?;
    if units.is_empty() {
        return Err(VaultlineError::new(
            ErrorKind::Config,
            "no schedules declared: set application.schedule or application.verification.schedule — nothing to schedule",
        ));
    }
    println!("{}", env_hint(&app));

    std::fs::create_dir_all(&args.out).map_err(|e| {
        VaultlineError::with_source(
            ErrorKind::Io,
            format!("cannot create {}", args.out.display()),
            e,
        )
    })?;
    for (service, timer, unit_name) in &units {
        let service_path = args.out.join(format!("{unit_name}.service"));
        let timer_path = args.out.join(format!("{unit_name}.timer"));
        refuse_foreign_unit(&service_path, service)?;
        std::fs::write(&service_path, service).map_err(|e| {
            VaultlineError::with_source(
                ErrorKind::Io,
                format!("cannot write {}", service_path.display()),
                e,
            )
        })?;
        std::fs::write(&timer_path, timer).map_err(|e| {
            VaultlineError::with_source(
                ErrorKind::Io,
                format!("cannot write {}", timer_path.display()),
                e,
            )
        })?;
        println!(
            "wrote {} + {}",
            service_path.display(),
            timer_path.display()
        );
    }
    Ok(())
}

fn run_install(args: TimerInstallArgs) -> Result<()> {
    if std::env::consts::OS != "linux" {
        return Err(VaultlineError::new(
            ErrorKind::Unsupported,
            "timer install is Linux-only (systemd); use `vaultline timer generate` to write unit files, or run `vaultline schedule run` from another scheduler on this platform",
        ));
    }

    let app = config::load(&args.config)?;
    let binary = escape_unit(&current_binary()?);
    let config_path = escape_unit(&absolute_config(&args.config)?);

    let system_dir = Path::new("/etc/systemd/system");
    let mut timer_names: Vec<String> = Vec::new();
    for (service, timer, unit_name) in all_units(&app, &binary, &config_path)? {
        let service_path = system_dir.join(format!("{unit_name}.service"));
        let timer_path = system_dir.join(format!("{unit_name}.timer"));
        refuse_foreign_unit(&service_path, &service)?;
        std::fs::write(&service_path, service).map_err(|e| {
            VaultlineError::with_source(
                ErrorKind::Io,
                format!(
                    "cannot write {} (root privileges required)",
                    service_path.display()
                ),
                e,
            )
        })?;
        std::fs::write(&timer_path, timer).map_err(|e| {
            VaultlineError::with_source(
                ErrorKind::Io,
                format!("cannot write {}", timer_path.display()),
                e,
            )
        })?;
        println!(
            "installed {} + {}",
            service_path.display(),
            timer_path.display()
        );
        timer_names.push(format!("{unit_name}.timer"));
    }
    if timer_names.is_empty() {
        return Err(VaultlineError::new(
            ErrorKind::Config,
            "no schedules declared: set application.schedule or application.verification.schedule — nothing to schedule",
        ));
    }
    println!("{}", env_hint(&app));

    // daemon-reload so systemd sees the new units, then enable (start only
    // on --now: safe by default).
    let status = crate::process::Cmd::new("systemctl")
        .arg("daemon-reload")
        .inherit_output()
        .output_or(|e| {
            VaultlineError::with_source(
                ErrorKind::Operational,
                "cannot run systemctl daemon-reload (is systemd running?)",
                e,
            )
        })?
        .status;
    if !status.success() {
        return Err(VaultlineError::new(
            ErrorKind::Operational,
            format!("systemctl daemon-reload failed (exit {status})"),
        ));
    }
    for timer_name in &timer_names {
        let mut command = crate::process::Cmd::new("systemctl");
        command.arg("enable");
        if args.now {
            command.arg("--now");
        }
        command.arg(timer_name);
        let status = command
            .inherit_output()
            .output_or(|e| {
                VaultlineError::with_source(
                    ErrorKind::Operational,
                    format!("cannot run systemctl enable for {timer_name}"),
                    e,
                )
            })?
            .status;
        if !status.success() {
            return Err(VaultlineError::new(
                ErrorKind::Operational,
                format!("systemctl enable {timer_name} failed (exit {status})"),
            ));
        }
        println!(
            "enabled {timer_name}{}",
            if args.now { " (started)" } else { "" }
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use vaultline_core::model::{
        Application, RestoreProcedure, RetentionPolicy, StorageKind, StorageTarget,
        VerificationLevel, VerificationPolicy,
    };

    fn app_with(schedule: Option<&str>, verify_schedule: Option<&str>) -> Application {
        Application {
            name: "thornwa".to_string(),
            description: None,
            schedule: schedule.map(String::from),
            sources: Vec::new(),
            databases: Vec::new(),
            volumes: Vec::new(),
            storage: StorageTarget {
                kind: StorageKind::Local {
                    path: "/var/backups".to_string(),
                },
                repository: None,
                password: vaultline_core::model::Secret::Env("PW".to_string()),
            },
            retention: RetentionPolicy {
                keep_last: 7,
                keep_daily: 0,
                keep_weekly: 0,
                keep_monthly: 0,
                keep_yearly: 0,
            },
            verification: VerificationPolicy {
                level: VerificationLevel::L1,
                schedule: verify_schedule.map(String::from),
                app_checks: Vec::new(),
            },
            rehearsal: None,
            policy: "default".to_string(),
            policies: Vec::new(),
            component_policies: Default::default(),
            execution: Default::default(),
            restore: RestoreProcedure {
                steps: Vec::new(),
                path_map: Vec::new(),
            },
        }
    }

    /// doctor's unit check (D-7): nothing installed, a match, then drift.
    #[test]
    fn installed_units_are_compared_with_the_configuration() {
        let dir = tempfile::tempdir().expect("tempdir");
        let config = dir.path().join("vaultline.yml");
        let app = app_with(Some("30 2 * * *"), Some("0 4 * * 0"));
        assert_eq!(unit_drift(&app, &config, dir.path()).expect("drift"), None);

        let binary = escape_unit(&current_binary().expect("binary"));
        let config_path = escape_unit(&absolute_config(&config).expect("config"));
        for (service, timer, name) in all_units(&app, &binary, &config_path).expect("units") {
            std::fs::write(dir.path().join(format!("{name}.service")), service).expect("write");
            std::fs::write(dir.path().join(format!("{name}.timer")), timer).expect("write");
        }
        assert_eq!(
            unit_drift(&app, &config, dir.path()).expect("drift"),
            Some(vec![])
        );

        // The schedule changed since install; the verify timer was removed.
        let changed = app_with(Some("45 2 * * *"), Some("0 4 * * 0"));
        std::fs::remove_file(dir.path().join("vaultline-thornwa-verify.timer")).expect("rm");
        let drift = unit_drift(&changed, &config, dir.path())
            .expect("drift")
            .expect("installed");
        assert_eq!(
            drift,
            [
                "vaultline-thornwa.timer differs",
                "vaultline-thornwa-verify.timer is missing"
            ]
        );
    }

    #[test]
    fn backup_unit_contains_the_translated_schedule() {
        let app = app_with(Some("30 2 * * *"), None);
        let (service, timer, unit) = build_units(
            &app,
            "/usr/bin/vaultline",
            "/etc/vaultline/thornwa.yml",
            Job::Backup,
        )
        .expect("built")
        .expect("some");
        assert_eq!(unit, "vaultline-thornwa");
        assert!(service.contains(
            "ExecStart=/usr/bin/vaultline backup run --config /etc/vaultline/thornwa.yml"
        ));
        assert!(service.contains("[Service]\nType=oneshot"));
        // Regression (audit H5): the service names where its secrets come
        // from, and carries no value.
        assert!(service.contains("\nEnvironmentFile=-/etc/vaultline/thornwa.env\n"));
        assert!(service.contains("# Secrets (PW) come from"));
        assert!(!service.contains("Environment=PW"));
        assert!(timer.contains("OnCalendar=*-*-* 2:30:00 UTC"));
        assert!(timer.contains("Persistent=true"));
        assert!(timer.contains("Unit=vaultline-thornwa.service"));
        assert!(timer.contains("WantedBy=timers.target"));
        assert!(
            !service.contains("LoadCredential"),
            "no credential source, no line"
        );
    }

    /// D-6: a `*_credential` source becomes `LoadCredential=`, once per
    /// name; the unit never holds a value.
    #[test]
    fn credential_sources_become_load_credential_lines() {
        let mut app = app_with(Some("30 2 * * *"), None);
        app.storage.password = vaultline_core::model::Secret::Credential("restic-pw".into());
        let (service, _, _) = build_units(&app, "/usr/bin/vaultline", "/etc/v.yml", Job::Backup)
            .expect("built")
            .expect("some");
        assert_eq!(
            service.matches("\nLoadCredential=restic-pw\n").count(),
            1,
            "{service}"
        );
        let at = |s: &str| service.find(s).expect(s);
        assert!(at("LoadCredential=") < at("ExecStart="));
    }

    #[test]
    fn hints_without_env_variables_name_no_empty_list() {
        let mut app = app_with(Some("30 2 * * *"), None);
        app.storage.password = vaultline_core::model::Secret::Credential("restic-pw".into());
        let (service, _, _) = build_units(&app, "/usr/bin/vaultline", "/etc/v.yml", Job::Backup)
            .expect("built")
            .expect("some");
        assert!(!service.contains("Secrets ()"), "{service}");
        let hint = env_hint(&app);
        assert!(!hint.contains("read  from"), "{hint}");
        assert!(hint.contains("restic-pw"), "{hint}");
    }

    #[test]
    fn verify_unit_uses_latest_and_its_suffix() {
        let app = app_with(None, Some("0 9 * * 1-5"));
        let (service, timer, unit) = build_units(
            &app,
            "/usr/bin/vaultline",
            "/etc/vaultline/thornwa.yml",
            Job::Verify,
        )
        .expect("built")
        .expect("some");
        assert_eq!(unit, "vaultline-thornwa-verify");
        assert!(service.contains("backup verify latest"));
        assert!(timer.contains("OnCalendar=Mon,Tue,Wed,Thu,Fri *-*-* 9:0:00 UTC"));
    }

    #[test]
    fn exec_start_quotes_paths_with_spaces_and_dollars() {
        let app = app_with(Some("30 2 * * *"), None);
        let (service, _, _) = build_units(
            &app,
            "/opt/my tools/vaultline",
            "/etc/vault line/$HOME.yml",
            Job::Backup,
        )
        .expect("built")
        .expect("some");
        assert!(
            service.contains(
                "ExecStart=\"/opt/my tools/vaultline\" backup run --config \"/etc/vault line/$$HOME.yml\"\n"
            ),
            "{service}"
        );
        assert_eq!(exec_word(r#"C:\a "b""#), r#""C:\\a \"b\"""#);
        assert_eq!(exec_word("/usr/bin/vaultline"), "/usr/bin/vaultline");
    }

    #[test]
    fn a_unit_of_another_application_is_never_overwritten() {
        let dir = tempfile::tempdir().expect("tempdir");
        // App "thornwa-verify"'s backup unit has the same name as app
        // "thornwa"'s verification unit.
        let mut other = app_with(Some("0 1 * * *"), None);
        other.name = "thornwa-verify".to_string();
        let (theirs, _, name) = build_units(&other, "/bin/v", "/o.yml", Job::Backup)
            .expect("built")
            .expect("some");
        let app = app_with(None, Some("0 9 * * *"));
        let (ours, _, our_name) = build_units(&app, "/bin/v", "/t.yml", Job::Verify)
            .expect("built")
            .expect("some");
        assert_eq!(name, our_name, "the collision exists");
        let path = dir.path().join(format!("{name}.service"));
        std::fs::write(&path, &theirs).expect("existing unit");
        let err = refuse_foreign_unit(&path, &ours).expect_err("refused");
        assert!(
            err.message.contains("belongs to another job"),
            "{}",
            err.message
        );
        // Re-installing the same job (a changed config path) is allowed.
        refuse_foreign_unit(&path, &theirs.replace("/o.yml", "/new.yml")).expect("same job");
        // No existing unit: nothing to refuse.
        refuse_foreign_unit(&dir.path().join("none.service"), &ours).expect("new unit");
    }

    #[test]
    fn absent_schedule_produces_no_unit() {
        let app = app_with(None, None);
        assert!(
            build_units(&app, "/bin/v", "/cfg", Job::Backup)
                .expect("ok")
                .is_none()
        );
        assert!(
            build_units(&app, "/bin/v", "/cfg", Job::Verify)
                .expect("ok")
                .is_none()
        );
    }

    #[test]
    fn percents_are_escaped_for_unit_files() {
        assert_eq!(escape_unit("50%"), "50%%");
        assert_eq!(escape_unit("/plain/path"), "/plain/path");
    }

    #[test]
    fn untranslatable_schedule_errors() {
        // A schedule the cron crate accepts but OnCalendar cannot express:
        // a step over a single day value.
        let app = app_with(Some("0 3 1/2 * *"), None);
        let err = build_units(&app, "/bin/v", "/cfg", Job::Backup).expect_err("untranslatable");
        assert!(err.to_string().contains("OnCalendar"), "{err}");
        assert_eq!(err.exit_code(), 2);
    }
}
