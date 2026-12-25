//! The one way Vaultline runs a subprocess (DECISIONS §8, D-5).
//!
//! Every child goes through [`Cmd`]:
//! - its environment is scrubbed of inherited restic, rclone and storage
//!   credential variables (§6.4); the caller sets what this call needs;
//! - it runs with an optional deadline;
//! - on a deadline or a signal to Vaultline, the child gets SIGTERM
//!   (unix) and a grace period, then it is killed;
//! - a run that was signalled is reported as interrupted (exit 130)
//!   whatever the child's own exit code says.

use std::ffi::OsStr;
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use vaultline_core::error::{Category, ErrorKind, Result, VaultlineError};

/// The wait between SIGTERM and the kill (D-5). `VAULTLINE_STOP_GRACE_SECONDS`
/// overrides it.
pub const DEFAULT_GRACE: Duration = Duration::from_secs(30);

static INTERRUPTED: AtomicBool = AtomicBool::new(false);
static SIGNALS: AtomicUsize = AtomicUsize::new(0);

const FIRST_SIGNAL: &[u8] =
    b"vaultline: interrupted, stopping the running step (again to exit now)\n";
const SECOND_SIGNAL: &[u8] = b"error: interrupted again, exiting now\n";

/// Catch SIGINT and SIGTERM (Ctrl-C, Ctrl-Break and console close on
/// Windows). The first one stops the running child and lets the command
/// record the interruption; a second one exits at once.
pub fn install_signal_handler() {
    #[cfg(unix)]
    {
        // Async-signal-safe only: atomics, write(2), _exit(2).
        extern "C" fn on_signal(_: libc::c_int) {
            INTERRUPTED.store(true, Ordering::SeqCst);
            let again = SIGNALS.fetch_add(1, Ordering::SeqCst) > 0;
            let message = if again { SECOND_SIGNAL } else { FIRST_SIGNAL };
            // SAFETY: write and _exit are async-signal-safe; the buffer is static.
            unsafe {
                libc::write(2, message.as_ptr().cast(), message.len());
                if again {
                    libc::_exit(130);
                }
            }
        }
        let handler = on_signal as extern "C" fn(libc::c_int);
        // SAFETY: installs a handler that only touches atomics and
        // async-signal-safe calls.
        unsafe {
            libc::signal(libc::SIGINT, handler as libc::sighandler_t);
            libc::signal(libc::SIGTERM, handler as libc::sighandler_t);
        }
    }
    #[cfg(windows)]
    {
        // Runs on a thread the console creates, not in a signal context.
        unsafe extern "system" fn on_ctrl(_: u32) -> windows_sys::core::BOOL {
            INTERRUPTED.store(true, Ordering::SeqCst);
            if SIGNALS.fetch_add(1, Ordering::SeqCst) > 0 {
                let _ = std::io::stderr().write_all(SECOND_SIGNAL);
                std::process::exit(130);
            }
            let _ = std::io::stderr().write_all(FIRST_SIGNAL);
            1
        }
        // SAFETY: registers a handler with the signature the API expects.
        unsafe {
            windows_sys::Win32::System::Console::SetConsoleCtrlHandler(Some(on_ctrl), 1);
        }
    }
}

/// Whether Vaultline received SIGINT or SIGTERM.
pub fn interrupted() -> bool {
    INTERRUPTED.load(Ordering::SeqCst)
}

/// The interruption as an error (exit 130).
pub fn interrupted_error(what: &str) -> VaultlineError {
    VaultlineError::categorized(
        ErrorKind::Operational,
        Category::Interrupted,
        format!("interrupted by a signal during {what}"),
    )
}

/// Fail fast when a signal arrived: for long work between children.
pub fn check_interrupted(what: &str) -> Result<()> {
    if interrupted() {
        Err(interrupted_error(what))
    } else {
        Ok(())
    }
}

/// Sleep for `duration`, or less when a signal arrives.
pub fn sleep(duration: Duration, what: &str) -> Result<()> {
    let end = Instant::now() + duration;
    while Instant::now() < end {
        check_interrupted(what)?;
        std::thread::sleep(Duration::from_millis(100).min(end - Instant::now()));
    }
    check_interrupted(what)
}

/// Variables never inherited by a child (§6.4): restic and rclone read
/// configuration and credentials from them, and a stray one changes what
/// a run does (audit M7). Vaultline sets the ones a call needs itself.
fn scrubbed(name: &OsStr) -> bool {
    let Some(name) = name.to_str() else {
        return false;
    };
    let upper = name.to_ascii_uppercase();
    // Tuning only, no credential, remote or repository: kept.
    const KEPT: [&str; 13] = [
        "RESTIC_CACHE_DIR",
        "RESTIC_COMPRESSION",
        "RESTIC_PACK_SIZE",
        "RESTIC_READ_CONCURRENCY",
        "RCLONE_TIMEOUT",
        "RCLONE_CONTIMEOUT",
        "RCLONE_RETRIES",
        "RCLONE_LOW_LEVEL_RETRIES",
        "RCLONE_BWLIMIT",
        "RCLONE_TRANSFERS",
        "RCLONE_CACHE_DIR",
        "RCLONE_TEMP_DIR",
        "RCLONE_LOG_LEVEL",
    ];
    ((upper.starts_with("RESTIC_") || upper.starts_with("RCLONE_"))
        && !KEPT.contains(&upper.as_str()))
        || matches!(
            upper.as_str(),
            "AWS_ACCESS_KEY_ID" | "AWS_SECRET_ACCESS_KEY" | "AWS_SESSION_TOKEN"
        )
}

/// A child process to run. Built like [`std::process::Command`].
pub struct Cmd {
    command: Command,
    timeout: Option<Duration>,
    grace: Duration,
    input: Option<Vec<u8>>,
    inherit_output: bool,
    cleanup: bool,
    cancel: Option<Arc<AtomicBool>>,
}

impl Cmd {
    pub fn new(program: impl AsRef<OsStr>) -> Self {
        let mut command = Command::new(program);
        for (name, _) in std::env::vars_os() {
            if scrubbed(&name) {
                command.env_remove(&name);
            }
        }
        let grace = std::env::var("VAULTLINE_STOP_GRACE_SECONDS")
            .ok()
            .and_then(|s| s.parse().ok())
            .map_or(DEFAULT_GRACE, Duration::from_secs);
        Self {
            command,
            timeout: None,
            grace,
            input: None,
            inherit_output: false,
            cleanup: false,
            cancel: None,
        }
    }

    /// A Vaultline child (`serve`, ADR-014). It is Vaultline itself, so it
    /// gets the whole environment back, the scrubbed variables included
    /// (it needs the configuration's secrets and scrubs its own children).
    /// On unix it runs in its own process group: a Ctrl-C in the terminal
    /// reaches only the server, which forwards one SIGTERM.
    pub fn vaultline_child(&mut self) -> &mut Self {
        for (name, value) in std::env::vars_os() {
            if scrubbed(&name) {
                self.command.env(name, value);
            }
        }
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut self.command, 0);
        self
    }

    /// Stop the child when `flag` is set (an API cancel). The child's own
    /// result is returned, not an error: on unix it got SIGTERM and records
    /// the interruption itself. On Windows the whole process tree is ended
    /// (`taskkill /T /F`), so no restic outlives it (DECISIONS §12.5).
    pub fn cancel_on(&mut self, flag: Arc<AtomicBool>) -> &mut Self {
        self.cancel = Some(flag);
        self
    }

    fn cancelled(&self) -> bool {
        self.cancel
            .as_ref()
            .is_some_and(|c| c.load(Ordering::SeqCst))
    }

    /// A cleanup step (unpausing a container): it runs even after a
    /// signal, bounded only by its own deadline.
    pub fn cleanup(&mut self) -> &mut Self {
        self.cleanup = true;
        self
    }

    fn interrupted(&self) -> bool {
        !self.cleanup && interrupted()
    }

    /// [`Cmd::output_or`] for callers that treat any failure alike (probes,
    /// best-effort steps): a deadline or a signal is an `io::Error` too.
    pub fn output(&mut self) -> std::io::Result<Output> {
        let mut spawn = None;
        self.output_or(|e| {
            let message = e.to_string();
            spawn = Some(e);
            VaultlineError::new(ErrorKind::Operational, message)
        })
        .map_err(|e| {
            spawn
                .take()
                .unwrap_or_else(|| std::io::Error::other(e.to_string()))
        })
    }

    /// Also remove these variables (a hook never sees the configuration's
    /// secrets).
    pub fn without_env(&mut self, names: &[String]) -> &mut Self {
        for name in names {
            self.command.env_remove(name);
        }
        self
    }

    pub fn arg(&mut self, arg: impl AsRef<OsStr>) -> &mut Self {
        self.command.arg(arg);
        self
    }

    pub fn args<I, S>(&mut self, args: I) -> &mut Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        self.command.args(args);
        self
    }

    pub fn env(&mut self, key: impl AsRef<OsStr>, value: impl AsRef<OsStr>) -> &mut Self {
        self.command.env(key, value);
        self
    }

    pub fn env_remove(&mut self, key: impl AsRef<OsStr>) -> &mut Self {
        self.command.env_remove(key);
        self
    }

    pub fn current_dir(&mut self, dir: impl AsRef<Path>) -> &mut Self {
        self.command.current_dir(dir);
        self
    }

    /// The deadline; `None` runs until the child ends.
    pub fn timeout(&mut self, timeout: Option<Duration>) -> &mut Self {
        self.timeout = timeout;
        self
    }

    pub fn grace(&mut self, grace: Duration) -> &mut Self {
        self.grace = grace;
        self
    }

    /// Bytes written to the child's stdin (then closed).
    pub fn input(&mut self, bytes: impl Into<Vec<u8>>) -> &mut Self {
        self.input = Some(bytes.into());
        self
    }

    /// Let the child write to Vaultline's own stdout and stderr; the
    /// returned output is then empty.
    pub fn inherit_output(&mut self) -> &mut Self {
        self.inherit_output = true;
        self
    }

    /// The environment changes this command makes (set, or removed as
    /// `None`), for tests and diagnostics.
    pub fn get_envs(&self) -> std::process::CommandEnvs<'_> {
        self.command.get_envs()
    }

    /// The program as given, for messages.
    fn program(&self) -> String {
        self.command.get_program().to_string_lossy().into_owned()
    }

    /// Run to the end, the deadline or a signal. `spawn_error` describes
    /// a child that cannot start. A non-zero exit is not an error here:
    /// the caller reads the status.
    pub fn output_or(
        &mut self,
        spawn_error: impl FnOnce(std::io::Error) -> VaultlineError,
    ) -> Result<Output> {
        let what = self.program();
        if self.interrupted() {
            return Err(interrupted_error(&what));
        }
        let piped = || Stdio::piped();
        self.command
            .stdin(if self.input.is_some() {
                piped()
            } else {
                Stdio::null()
            })
            .stdout(if self.inherit_output {
                Stdio::inherit()
            } else {
                piped()
            })
            .stderr(if self.inherit_output {
                Stdio::inherit()
            } else {
                piped()
            });
        let mut child = self.command.spawn().map_err(spawn_error)?;
        if let (Some(bytes), Some(mut stdin)) = (self.input.take(), child.stdin.take()) {
            // A child that stops reading must not block us: write on a thread.
            std::thread::spawn(move || {
                let _ = stdin.write_all(&bytes);
            });
        }
        let stdout = read_on_thread(child.stdout.take());
        let stderr = read_on_thread(child.stderr.take());
        let ended = self.wait(&mut child, &what);
        // After a stop, a grandchild may still hold the pipes: wait briefly.
        let patience = match ended {
            Ok(_) if !self.cancelled() => None,
            _ => Some(Duration::from_secs(2)),
        };
        let stdout = collect(stdout, patience);
        let stderr = collect(stderr, patience);
        let status = ended?;
        if self.interrupted() {
            // Whatever the child's own exit says (DECISIONS §1).
            return Err(interrupted_error(&what));
        }
        Ok(Output {
            status,
            stdout,
            stderr,
        })
    }

    /// Wait for the child, stopping it at the deadline or on a signal.
    fn wait(&self, child: &mut Child, what: &str) -> Result<ExitStatus> {
        let deadline = self.timeout.map(|t| Instant::now() + t);
        loop {
            let io = |e: std::io::Error| {
                VaultlineError::with_source(
                    ErrorKind::Operational,
                    format!("cannot wait for {what}"),
                    e,
                )
            };
            if let Some(status) = child.try_wait().map_err(io)? {
                return Ok(status);
            }
            if self.cancelled() {
                cancel(child, self.grace);
                return child.wait().map_err(io);
            }
            if self.interrupted() {
                stop(child, self.grace);
                return Err(interrupted_error(what));
            }
            if deadline.is_some_and(|d| Instant::now() >= d) {
                let forced = stop(child, self.grace);
                let limit = self.timeout.expect("a deadline has a timeout");
                return Err(VaultlineError::categorized(
                    ErrorKind::Operational,
                    Category::Timeout,
                    format!(
                        "{what} exceeded its time limit of {} and was {}",
                        human(limit),
                        if forced {
                            "killed (it ignored the stop request)"
                        } else {
                            "stopped"
                        }
                    ),
                ));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// Ask the child to stop, wait the grace period, then kill it. Returns
/// whether the kill was needed.
fn stop(child: &mut Child, grace: Duration) -> bool {
    #[cfg(unix)]
    {
        // SIGTERM: restic >= 0.17 cleans up its lock (probe §1).
        let pid = child.id() as libc::pid_t;
        // SAFETY: kill(2) with a pid we spawned and have not reaped yet.
        unsafe {
            libc::kill(pid, libc::SIGTERM);
        }
        let end = Instant::now() + grace;
        while Instant::now() < end {
            if let Ok(Some(_)) = child.try_wait() {
                return false;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    #[cfg(not(unix))]
    {
        // Windows has no SIGTERM for a console child: terminate it.
        let _ = grace;
    }
    let _ = child.kill();
    let _ = child.wait();
    true
}

/// Stop a cancelled child: SIGTERM and the grace period on unix; on
/// Windows, end its whole process tree.
fn cancel(child: &mut Child, grace: Duration) {
    #[cfg(windows)]
    {
        let _ = grace;
        let _ = Command::new("taskkill")
            .args(["/T", "/F", "/PID", &child.id().to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        let _ = child.kill();
    }
    #[cfg(not(windows))]
    stop(child, grace);
}

type Pipe = mpsc::Receiver<Vec<u8>>;

fn read_on_thread(source: Option<impl Read + Send + 'static>) -> Option<Pipe> {
    let mut source = source?;
    let (send, receive) = mpsc::channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = source.read_to_end(&mut bytes);
        let _ = send.send(bytes);
    });
    Some(receive)
}

fn collect(pipe: Option<Pipe>, patience: Option<Duration>) -> Vec<u8> {
    let Some(pipe) = pipe else {
        return Vec::new();
    };
    match patience {
        None => pipe.recv().unwrap_or_default(),
        Some(wait) => pipe.recv_timeout(wait).unwrap_or_default(),
    }
}

/// `90` → `1m30s`.
pub fn human(duration: Duration) -> String {
    let secs = duration.as_secs();
    match (secs / 3600, secs % 3600 / 60, secs % 60) {
        (0, 0, s) => format!("{s}s"),
        (0, m, 0) => format!("{m}m"),
        (0, m, s) => format!("{m}m{s}s"),
        (h, 0, 0) => format!("{h}h"),
        (h, m, s) => format!("{h}h{m}m{s}s"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sleeper() -> Cmd {
        #[cfg(unix)]
        {
            let mut cmd = Cmd::new("sleep");
            cmd.arg("600");
            cmd
        }
        #[cfg(not(unix))]
        {
            let mut cmd = Cmd::new("powershell");
            cmd.args(["-NoProfile", "-Command", "Start-Sleep -Seconds 600"]);
            cmd
        }
    }

    fn spawn_error(e: std::io::Error) -> VaultlineError {
        VaultlineError::with_source(ErrorKind::Operational, "cannot start", e)
    }

    #[test]
    fn a_hung_child_is_stopped_at_its_deadline() {
        let started = Instant::now();
        let err = sleeper()
            .timeout(Some(Duration::from_secs(1)))
            .grace(Duration::from_secs(1))
            .output_or(spawn_error)
            .expect_err("times out");
        assert_eq!(err.category(), Category::Timeout);
        assert_eq!(err.exit_code(), 9);
        assert!(err.to_string().contains("time limit of 1s"), "{err}");
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "{:?}",
            started.elapsed()
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_child_that_ignores_sigterm_is_killed_after_the_grace() {
        let mut cmd = Cmd::new("sh");
        // exec: the shell becomes sleep, which ignores TERM like its parent.
        cmd.args(["-c", "trap '' TERM; exec sleep 600"]);
        let started = Instant::now();
        let err = cmd
            .timeout(Some(Duration::from_millis(500)))
            .grace(Duration::from_secs(1))
            .output_or(spawn_error)
            .expect_err("times out");
        assert!(err.to_string().contains("killed"), "{err}");
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn output_and_input_pass_through() {
        // `sort` echoes stdin on both platforms.
        let mut cmd = Cmd::new("sort");
        let out = cmd.input("hello").output_or(spawn_error).expect("runs");
        assert!(out.status.success());
        assert!(String::from_utf8_lossy(&out.stdout).contains("hello"));
    }

    #[test]
    fn a_missing_program_is_a_spawn_error() {
        let err = Cmd::new("vaultline-no-such-program")
            .output_or(|e| {
                assert_eq!(e.kind(), std::io::ErrorKind::NotFound);
                spawn_error(e)
            })
            .expect_err("missing");
        assert!(err.to_string().contains("cannot start"));
    }

    #[test]
    fn credentials_and_repository_variables_are_scrubbed() {
        for name in [
            "RESTIC_PASSWORD",
            "RESTIC_PASSWORD_FILE",
            "RESTIC_PASSWORD_COMMAND",
            "RESTIC_REPOSITORY",
            "restic_repository_file",
            "RCLONE_FTP_PASS",
            "RCLONE_FTP_HOST",
            "RCLONE_CONFIG",
            "RCLONE_CONFIG_PASS",
            "RCLONE_NO_CHECK_CERTIFICATE",
            "AWS_SECRET_ACCESS_KEY",
            "AWS_SESSION_TOKEN",
        ] {
            assert!(scrubbed(OsStr::new(name)), "{name}");
        }
        for name in [
            "RESTIC_CACHE_DIR",
            "RCLONE_TIMEOUT",
            "RCLONE_CONTIMEOUT",
            "PATH",
            "HOME",
            "AWS_REGION",
            "PGHOST",
        ] {
            assert!(!scrubbed(OsStr::new(name)), "{name}");
        }
    }

    #[test]
    fn durations_read_as_written() {
        assert_eq!(human(Duration::from_secs(1)), "1s");
        assert_eq!(human(Duration::from_secs(600)), "10m");
        assert_eq!(human(Duration::from_secs(90)), "1m30s");
        assert_eq!(human(Duration::from_secs(7200)), "2h");
    }

    /// Every child goes through this module (the Phase 4 acceptance
    /// criterion): no other source file builds or runs a process itself.
    #[test]
    fn every_subprocess_goes_through_the_helper() {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut offenders = Vec::new();
        for entry in std::fs::read_dir(&src).expect("src") {
            let path = entry.expect("entry").path();
            if path.file_name() == Some(OsStr::new("process.rs")) {
                continue;
            }
            let text = std::fs::read_to_string(&path).expect("read");
            for (i, line) in text.lines().enumerate() {
                let code = line.split("//").next().unwrap_or("");
                // `Command::new` is the only way to build a std command;
                // the rest would run one without the helper's deadline.
                for banned in ["Command::new", ".spawn()", ".status()", "wait_with_output"] {
                    if code.contains(banned) {
                        offenders.push(format!("{}:{}: {banned}", path.display(), i + 1));
                    }
                }
            }
        }
        assert!(
            offenders.is_empty(),
            "run these through process::Cmd:\n{}",
            offenders.join("\n")
        );
    }
}
