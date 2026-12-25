//! `vaultline-dashboard`: the optional dashboard server (ADR-015).

mod api;
mod backend;
mod crypto;
mod server;
mod store;

use clap::{Args, Parser, Subcommand};
use serde_json::json;
use std::io::{BufRead, IsTerminal};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use store::{Role, Store};

#[derive(Parser)]
#[command(
    name = "vaultline-dashboard",
    version,
    about = "The Vaultline dashboard server: accounts, sessions and roles in front of `vaultline serve`"
)]
struct Cli {
    /// The dashboard's data directory (accounts, sessions, audit). Never Vaultline's state directory.
    #[arg(
        long,
        env = "VAULTLINE_DASHBOARD_DATA",
        default_value = "/var/lib/vaultline-dashboard",
        global = true
    )]
    data_dir: PathBuf,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Serve the dashboard.
    Serve(ServeArgs),
    /// Manage accounts and the database from the host (bootstrap and recovery).
    #[command(subcommand)]
    Admin(AdminCommand),
}

#[derive(Args)]
struct ServeArgs {
    /// Where to listen.
    #[arg(
        long,
        env = "VAULTLINE_DASHBOARD_LISTEN",
        default_value = "127.0.0.1:8080"
    )]
    listen: String,
    /// The host names the dashboard answers for (`Host` header, with the port when it is not 443/80), comma-separated.
    #[arg(
        long,
        env = "VAULTLINE_DASHBOARD_HOSTS",
        value_delimiter = ',',
        required = true
    )]
    public_host: Vec<String>,
    /// Addresses or networks of reverse proxies whose X-Forwarded-For/-Proto are believed, comma-separated.
    #[arg(
        long,
        env = "VAULTLINE_DASHBOARD_TRUSTED_PROXIES",
        value_delimiter = ','
    )]
    trusted_proxy: Vec<String>,
    /// `vaultline serve`'s address.
    #[arg(
        long,
        env = "VAULTLINE_API_URL",
        default_value = "http://127.0.0.1:8737"
    )]
    api_url: String,
    /// A file holding `vaultline serve`'s token. It never reaches the browser.
    #[arg(long, env = "VAULTLINE_API_TOKEN_FILE")]
    api_token_file: PathBuf,
    /// The directory restores stage into (`<dir>/<app>`). Without it, restores are refused.
    #[arg(long, env = "VAULTLINE_DASHBOARD_RESTORE_STAGING")]
    restore_staging: Option<PathBuf>,
    /// The built web app (index.html and assets/).
    #[arg(
        long,
        env = "VAULTLINE_DASHBOARD_WEB",
        default_value = "/usr/share/vaultline-dashboard/web"
    )]
    web_dir: PathBuf,
}

#[derive(Subcommand)]
enum AdminCommand {
    /// Create an account. The password is read from the terminal, or from standard input's first line.
    Create {
        #[arg(long)]
        username: String,
        #[arg(long, default_value = "admin")]
        role: String,
        #[arg(long)]
        display_name: Option<String>,
    },
    /// List accounts.
    List,
    /// Set a temporary password (changed at next sign-in) and end the user's sessions.
    ResetPassword {
        #[arg(long)]
        username: String,
    },
    /// Disable an account and end its sessions.
    Disable {
        #[arg(long)]
        username: String,
    },
    /// Re-enable an account and clear its lockout.
    Enable {
        #[arg(long)]
        username: String,
    },
    /// Turn off a user's two-factor authentication (lost device).
    ResetMfa {
        #[arg(long)]
        username: String,
    },
    /// End every session (of one user, or of everyone).
    RevokeSessions {
        #[arg(long)]
        username: Option<String>,
    },
    /// Check the database's integrity and schema.
    Check,
    /// Write an online copy of the database to a new file.
    Backup { file: PathBuf },
}

fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .json()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_env("VAULTLINE_DASHBOARD_LOG")
                .unwrap_or_else(|_| "info".into()),
        )
        .init();
    let cli = Cli::parse();
    let result = match cli.command {
        Command::Serve(args) => serve(&cli.data_dir, args),
        Command::Admin(cmd) => admin(&cli.data_dir, cmd),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("vaultline-dashboard: {message}");
            ExitCode::from(1)
        }
    }
}

fn serve(data_dir: &std::path::Path, args: ServeArgs) -> Result<(), String> {
    let store = Store::open(data_dir)?;
    let token = std::fs::read_to_string(&args.api_token_file).map_err(|e| {
        format!(
            "cannot read --api-token-file {}: {e}",
            args.api_token_file.display()
        )
    })?;
    let backend = backend::Backend::new(&args.api_url, token)?;
    let trusted_proxies = args
        .trusted_proxy
        .iter()
        .filter(|s| !s.trim().is_empty())
        .map(|s| server::Net::parse(s.trim()))
        .collect::<Result<Vec<_>, _>>()?;
    let public_hosts: Vec<String> = args
        .public_host
        .iter()
        .map(|h| h.trim().to_ascii_lowercase())
        .filter(|h| !h.is_empty())
        .collect();
    if public_hosts.is_empty() {
        return Err("--public-host needs at least one host name".into());
    }
    let web_dir = args
        .web_dir
        .join("index.html")
        .is_file()
        .then_some(args.web_dir.clone());
    if web_dir.is_none() {
        tracing::warn!(web_dir = %args.web_dir.display(), "no index.html: only the API is served");
    }
    if let Some(dir) = &args.restore_staging
        && !dir.is_absolute()
    {
        return Err("--restore-staging must be an absolute path".into());
    }
    let listener = std::net::TcpListener::bind(&args.listen)
        .map_err(|e| format!("cannot listen on {}: {e}", args.listen))?;
    let admins = store.active_admins()?;
    let config = server::Config {
        public_hosts: public_hosts.clone(),
        trusted_proxies,
        web_dir,
    };
    let app = Arc::new(api::App::new(
        store,
        backend,
        config,
        args.restore_staging.clone(),
    ));
    match app.backend.version() {
        Ok(v) => {
            tracing::info!(vaultline = %v.vaultline, api = v.api, compatible = v.compatible(), "vaultline serve reached")
        }
        Err(e) => tracing::warn!(error = %e, "vaultline serve is not reachable yet"),
    }
    let addr = listener
        .local_addr()
        .map_err(|e| format!("cannot read the listen address: {e}"))?;
    eprintln!(
        "vaultline-dashboard {}: listening on http://{addr} for {}",
        env!("CARGO_PKG_VERSION"),
        public_hosts.join(", ")
    );
    if admins == 0 {
        eprintln!(
            "no administrator yet: run `vaultline-dashboard admin create --username <name>` on this host"
        );
    }
    server::run(listener, app)
}

/// Reads a line from the terminal with echo off.
fn prompt_hidden(prompt: &str) -> std::io::Result<String> {
    use std::io::Write;
    eprint!("{prompt}");
    std::io::stderr().flush()?;
    let _echo = EchoOff::new();
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line)?;
    eprintln!();
    Ok(line.trim_end_matches(['\r', '\n']).to_string())
}

/// Terminal echo off until dropped.
struct EchoOff {
    #[cfg(unix)]
    saved: Option<libc::termios>,
    #[cfg(windows)]
    saved: Option<(windows_sys::Win32::Foundation::HANDLE, u32)>,
}

impl EchoOff {
    #[cfg(unix)]
    fn new() -> EchoOff {
        // SAFETY: tcgetattr/tcsetattr on stdin with a zeroed, then filled, termios.
        unsafe {
            let mut t: libc::termios = std::mem::zeroed();
            if libc::tcgetattr(0, &mut t) != 0 {
                return EchoOff { saved: None };
            }
            let saved = t;
            t.c_lflag &= !libc::ECHO;
            libc::tcsetattr(0, libc::TCSANOW, &t);
            EchoOff { saved: Some(saved) }
        }
    }
    #[cfg(windows)]
    fn new() -> EchoOff {
        use windows_sys::Win32::System::Console::{
            ENABLE_ECHO_INPUT, GetConsoleMode, GetStdHandle, STD_INPUT_HANDLE, SetConsoleMode,
        };
        // SAFETY: console mode calls on the process's own stdin handle.
        unsafe {
            let handle = GetStdHandle(STD_INPUT_HANDLE);
            let mut mode = 0u32;
            if GetConsoleMode(handle, &mut mode) == 0 {
                return EchoOff { saved: None };
            }
            SetConsoleMode(handle, mode & !ENABLE_ECHO_INPUT);
            EchoOff {
                saved: Some((handle, mode)),
            }
        }
    }
}

impl Drop for EchoOff {
    fn drop(&mut self) {
        #[cfg(unix)]
        if let Some(t) = self.saved {
            // SAFETY: restores the attributes read in `new`.
            unsafe {
                libc::tcsetattr(0, libc::TCSANOW, &t);
            }
        }
        #[cfg(windows)]
        if let Some((handle, mode)) = self.saved {
            // SAFETY: restores the mode read in `new`.
            unsafe {
                windows_sys::Win32::System::Console::SetConsoleMode(handle, mode);
            }
        }
    }
}

fn read_password(prompt: &str) -> Result<String, String> {
    let password = if std::io::stdin().is_terminal() {
        let first = prompt_hidden(prompt).map_err(|e| e.to_string())?;
        let again = prompt_hidden("Again: ").map_err(|e| e.to_string())?;
        if first != again {
            return Err("the two passwords differ".into());
        }
        first
    } else {
        let mut line = String::new();
        std::io::stdin()
            .lock()
            .read_line(&mut line)
            .map_err(|e| e.to_string())?;
        line.trim_end_matches(['\r', '\n']).to_string()
    };
    Ok(password)
}

fn admin(data_dir: &std::path::Path, cmd: AdminCommand) -> Result<(), String> {
    let store = Store::open(data_dir)?;
    let user = |name: &str| -> Result<store::User, String> {
        store
            .user_by_name(&name.to_lowercase())?
            .ok_or_else(|| format!("no account named {name:?}"))
    };
    let actor = Some((0, "host-cli"));
    match cmd {
        AdminCommand::Create {
            username,
            role,
            display_name,
        } => {
            let username = username.trim().to_lowercase();
            if !store::valid_username(&username) {
                return Err(
                    "a username has 1 to 64 lowercase letters, digits, dots, dashes or underscores"
                        .into(),
                );
            }
            let role = Role::parse(&role).ok_or("--role is admin, operator or viewer")?;
            let password = read_password(&format!("Password for {username}: "))?;
            if let Some(problem) = crypto::password_problem(&username, &password) {
                return Err(problem.into());
            }
            let display = display_name.unwrap_or_else(|| username.clone());
            let created = store.create_user(
                &username,
                &display,
                role,
                &crypto::hash_password(&password),
                false,
            )?;
            store.audit(
                "user.create",
                "success",
                actor,
                None,
                Some(&username),
                json!({"role": role.as_str(), "via": "host"}),
            );
            println!("created {} ({})", created.username, role.as_str());
        }
        AdminCommand::List => {
            for u in store.users()? {
                println!(
                    "{:<24} {:<9} {:<9} mfa={:<3} last login {}",
                    u.username,
                    u.role.as_str(),
                    if u.active { "active" } else { "disabled" },
                    if u.mfa_enabled() { "on" } else { "off" },
                    u.last_login_at.as_deref().unwrap_or("never")
                );
            }
        }
        AdminCommand::ResetPassword { username } => {
            let u = user(&username)?;
            let password = read_password(&format!("Temporary password for {}: ", u.username))?;
            if let Some(problem) = crypto::password_problem(&u.username, &password) {
                return Err(problem.into());
            }
            store.set_password(u.id, &crypto::hash_password(&password), true)?;
            let n = store.delete_user_sessions(u.id, None)?;
            store.audit(
                "password.reset",
                "success",
                actor,
                None,
                Some(&u.username),
                json!({"via": "host", "sessions_revoked": n}),
            );
            println!(
                "temporary password set for {}; {n} session(s) ended",
                u.username
            );
        }
        AdminCommand::Disable { username } => {
            let u = user(&username)?;
            if u.role == Role::Admin && u.active && store.active_admins()? <= 1 {
                return Err("this is the last active administrator".into());
            }
            store.update_user(u.id, None, None, Some(false))?;
            store.audit(
                "user.update",
                "success",
                actor,
                None,
                Some(&u.username),
                json!({"active": false, "via": "host"}),
            );
            println!("disabled {}", u.username);
        }
        AdminCommand::Enable { username } => {
            let u = user(&username)?;
            store.update_user(u.id, None, None, Some(true))?;
            store.record_login_success(u.id).ok();
            store.audit(
                "user.update",
                "success",
                actor,
                None,
                Some(&u.username),
                json!({"active": true, "via": "host"}),
            );
            println!("enabled {}", u.username);
        }
        AdminCommand::ResetMfa { username } => {
            let u = user(&username)?;
            store.set_totp(u.id, None, None, &[])?;
            store.audit(
                "mfa.reset",
                "success",
                actor,
                None,
                Some(&u.username),
                json!({"via": "host"}),
            );
            println!("two-factor authentication turned off for {}", u.username);
        }
        AdminCommand::RevokeSessions { username } => {
            let n = match username {
                Some(name) => {
                    let u = user(&name)?;
                    store.delete_user_sessions(u.id, None)?
                }
                None => store
                    .conn
                    .execute("DELETE FROM sessions", [])
                    .map_err(|e| e.to_string())?,
            };
            store.audit(
                "session.revoke",
                "success",
                actor,
                None,
                None,
                json!({"via": "host", "count": n}),
            );
            println!("{n} session(s) ended");
        }
        AdminCommand::Check => {
            store.check()?;
            println!(
                "dashboard.db: integrity ok, schema {}, {} account(s)",
                store::SCHEMA_VERSION,
                store.users()?.len()
            );
        }
        AdminCommand::Backup { file } => {
            store.backup(&file)?;
            println!("wrote {}", file.display());
        }
    }
    Ok(())
}
