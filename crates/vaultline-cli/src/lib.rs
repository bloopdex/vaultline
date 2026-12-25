//! The vaultline CLI: application-aware backup & disaster recovery for Linux
//! VPSes. The command surface, logging, and dispatch live here; the recovery
//! model and configuration validation live in `vaultline-core`.

pub mod backup;
pub mod cli;
pub mod database;
pub mod engine;
pub mod history;
pub mod logging;
pub mod metrics;
pub mod migrate;
pub mod ops;
pub mod output;
pub mod process;
pub mod promote;
pub mod prune;
pub mod rebuild;
pub mod restore;
pub mod schedule;
pub mod secret;
pub mod serve;
pub mod template;
pub mod timer;
pub mod unlock;

pub use vaultline_core::error::{ErrorKind, VaultlineError};

/// Run a parsed command line. Returns the process exit code per the
/// documented contract (docs/exit-codes.md). With `--json`, prints exactly
/// one JSON document on stdout once the result is known (DECISIONS §4).
pub fn run(cli: cli::Cli) -> i32 {
    logging::init(cli.log_format);
    process::install_signal_handler();
    let (command, json) = cli.command.contract();
    let result = dispatch(cli);
    let data = output::take();
    if let Err(err) = &result {
        tracing::error!(error = %err, exit_code = err.exit_code(), category = %err.category(), "command failed");
        eprintln!("error: {err}");
    }
    if json {
        println!("{}", output::document(command, data, result.as_ref().err()));
    }
    result.map_or_else(|e| e.exit_code(), |()| output::success_code())
}

fn dispatch(cli: cli::Cli) -> Result<(), VaultlineError> {
    match cli.command {
        cli::Command::Init(args) => cli::run_init(args),
        cli::Command::Validate(args) => cli::run_validate(args),
        cli::Command::Backup(args) => match args.command {
            cli::BackupCommand::Run(args) => backup::run_backup(args),
            cli::BackupCommand::List(args) => backup::run_list(args),
            cli::BackupCommand::Verify(args) => restore::run_verify(args),
            cli::BackupCommand::Inspect(args) => restore::run_inspect(args),
            cli::BackupCommand::Prune(args) => prune::run_prune(args),
            cli::BackupCommand::Unlock(args) => unlock::run_unlock(args),
        },
        cli::Command::Restore(args) => restore::run_restore(args),
        cli::Command::Schedule(args) => match args.command {
            schedule::ScheduleCommand::Run(args) => schedule::run_schedule(args),
        },
        cli::Command::Doctor(args) => ops::run_doctor(args),
        cli::Command::Status(args) => ops::run_status(args),
        cli::Command::Timer(args) => timer::run_timer(args),
        cli::Command::Version(args) => cli::run_version(args),
        cli::Command::State(args) => rebuild::run_state(args),
        cli::Command::Config(args) => migrate::run_config(args),
        cli::Command::History(args) => history::run_history(args),
        cli::Command::Serve(args) => serve::run_serve(args),
    }
}
