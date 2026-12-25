//! restic orchestration (ADR-V0-2): a subprocess speaking the documented
//! `--json` contract. Discipline enforced here:
//!
//! - arguments are argv arrays — never shell interpolation
//! - the repository password travels via the `RESTIC_PASSWORD` environment
//!   variable, never argv (argv is visible in the process table)
//! - restic below the supported floor (0.17.1) is refused before any use
//!   (exit 8, [`Restic::locate`])
//! - failures are classified by **restic's exit code** (see
//!   [`classify_failure`]); message text is shown, never parsed for control
//!   flow. Anything unrecognized is a failure, never a guess.
//! - `--json` output is parsed tolerantly (unrecognized lines and fields are
//!   ignored); a missing or malformed *summary* line is an operational
//!   failure, never a crash

use crate::process::Cmd;
use std::path::Path;
use std::path::PathBuf;

use serde_json::Value;

use vaultline_core::error::{Category, ErrorKind, Result, VaultlineError};

/// restic failure classes, derived from exit code + stderr message
/// (ADR-V0-2 amendment 2026-09-07 — see [`classify_failure`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResticFailure {
    /// The repository does not exist (probe before init).
    RepoMissing,
    /// Another process holds the repository lock.
    Locked,
    /// The repository password (or key) was rejected.
    WrongPassword,
    /// The run was interrupted.
    Interrupted,
    /// Any other failure.
    Generic,
}

/// A located restic binary and everything it needs to run.
pub struct Restic {
    bin: PathBuf,
}

/// The result of a successful backup run: the engine's snapshot reference
/// and the recorded file statistics.
#[derive(Debug, Clone)]
pub struct BackupSummary {
    pub snapshot_id: String,
    pub files_new: u64,
    pub total_bytes_processed: u64,
    /// Source items restic could not read (exit 3); empty when complete.
    pub unreadable: Vec<String>,
}

/// The oldest restic 3.0 supports (ADR-013, DECISIONS §9).
pub const RESTIC_FLOOR: (u32, u32, u32) = (0, 17, 1);

/// Parse `restic 0.17.1 compiled with go1.22 on linux/amd64` (and dev
/// builds such as `restic 0.18.0-dev (compiled manually)`) into a version.
pub fn parse_restic_version(line: &str) -> Option<(u32, u32, u32)> {
    let mut words = line.split_whitespace();
    if words.next()? != "restic" {
        return None;
    }
    let mut parts = words.next()?.trim_start_matches('v').split('.');
    let mut number = || -> Option<u32> {
        let part = parts.next()?;
        let digits: String = part.chars().take_while(char::is_ascii_digit).collect();
        digits.parse().ok()
    };
    Some((number()?, number()?, number().unwrap_or(0)))
}

/// Refuse a restic below the floor, naming the upgrade path.
pub fn check_restic_version(line: &str) -> Result<(u32, u32, u32)> {
    let (a, b, c) = RESTIC_FLOOR;
    let Some(version) = parse_restic_version(line) else {
        return Err(VaultlineError::categorized(
            ErrorKind::Operational,
            Category::Dependency,
            format!(
                "cannot read the restic version from {line:?}; Vaultline 3 needs restic {a}.{b}.{c} or newer"
            ),
        ));
    };
    if version < RESTIC_FLOOR {
        let (x, y, z) = version;
        return Err(VaultlineError::categorized(
            ErrorKind::Operational,
            Category::Dependency,
            format!(
                "restic {x}.{y}.{z} is too old: Vaultline 3 needs restic {a}.{b}.{c} or newer. Install the official static binary from https://github.com/restic/restic/releases or run `restic self-update` (distribution packages such as Ubuntu 24.04's 0.16.4 are too old); Vaultline 2.0.x still supports older restic"
            ),
        ));
    }
    Ok(version)
}

impl Restic {
    /// Locate the restic binary (`VAULTLINE_RESTIC_BIN` overrides, else
    /// `restic` on PATH) and refuse it when it is below the floor. The
    /// version is probed once per process.
    pub fn locate() -> Result<Self> {
        static CHECKED: std::sync::OnceLock<std::result::Result<String, (Category, String)>> =
            std::sync::OnceLock::new();
        let restic = Self::locate_unchecked()?;
        let checked = CHECKED.get_or_init(|| {
            restic
                .version_line()
                .and_then(|line| check_restic_version(&line).map(|_| line))
                .map_err(|e| (e.category(), e.to_string()))
        });
        match checked {
            Ok(_) => Ok(restic),
            Err((category, message)) => Err(VaultlineError::categorized(
                ErrorKind::Operational,
                *category,
                message.clone(),
            )),
        }
    }

    /// The first line of `restic version`.
    pub fn version_line(&self) -> Result<String> {
        let output = crate::process::Cmd::new(&self.bin)
            .arg("version")
            .output_or(|e| self.spawn_error(e))?;
        if !output.status.success() {
            return Err(VaultlineError::categorized(
                ErrorKind::Operational,
                Category::Dependency,
                format!(
                    "{} version failed (exit {:?})",
                    self.bin.display(),
                    output.status.code()
                ),
            ));
        }
        Ok(String::from_utf8_lossy(&output.stdout)
            .lines()
            .next()
            .unwrap_or("")
            .trim()
            .to_string())
    }

    /// Locate the binary without the version check (doctor reports the
    /// version itself).
    pub fn locate_unchecked() -> Result<Self> {
        if let Some(env_bin) = std::env::var_os("VAULTLINE_RESTIC_BIN") {
            let bin = PathBuf::from(&env_bin);
            if !bin.is_file() {
                return Err(VaultlineError::categorized(
                    ErrorKind::Operational,
                    Category::Dependency,
                    format!(
                        "VAULTLINE_RESTIC_BIN points to {}, which does not exist",
                        bin.display()
                    ),
                ));
            }
            return Ok(Self { bin });
        }
        Ok(Self {
            bin: PathBuf::from("restic"),
        })
    }

    /// The located binary path (for diagnostics).
    pub fn bin_path(&self) -> &Path {
        &self.bin
    }

    /// Initialize the repository if it does not exist yet. `init` creates
    /// the repository (and the bucket, for s3 backends); an existing
    /// repository makes init fail with "already exists", which is treated
    /// as success.
    ///
    /// Why init-first instead of probe-then-init (ADR-002 amendment):
    /// probing a missing s3 repository hangs — restic retries a missing
    /// bucket indefinitely ("Stat(<config/>) returned error, retrying"),
    /// never returning the missing-repository exit code.
    pub fn init_if_needed(
        &self,
        repo: &str,
        password: &str,
        extra_envs: &[(String, String)],
        opts: &[String],
    ) -> Result<()> {
        let output = self
            .command(password, extra_envs, opts)
            .arg("-r")
            .arg(repo)
            .arg("init")
            .output_or(|e| self.spawn_error(e))?;
        if output.status.success() {
            return Ok(());
        }
        // The one message test in control flow: restic has no exit code for
        // "init on an existing repository" (it exits 1), and probing first
        // hangs on a missing s3 bucket (above).
        let stderr_text = String::from_utf8_lossy(&output.stderr);
        if stderr_text.contains("already exists") {
            return Ok(());
        }
        match output.status.code() {
            Some(code) => Err(classify_failure(code).into_error(&output.stderr)),
            None => Err(VaultlineError::new(
                ErrorKind::Operational,
                "restic was terminated by a signal",
            )),
        }
    }

    /// Run an arbitrary restic command with fixed arguments (argv only —
    /// the caller passes complete arguments, never fragments of a shell
    /// command).
    pub fn run(
        &self,
        fixed: &[&str],
        values: &[String],
        repo: &str,
        password: &str,
        extra_envs: &[(String, String)],
        opts: &[String],
    ) -> Result<std::process::Output> {
        let mut command = self.command(password, extra_envs, opts);
        command.arg("-r").arg(repo);
        command.args(fixed);
        command.args(values);
        command.output_or(|e| self.spawn_error(e))
    }

    /// List the engine's snapshots (`snapshots --json`). The output is a
    /// single JSON array on one line; each element is one snapshot.
    pub fn list_snapshots(
        &self,
        repo: &str,
        password: &str,
        extra_envs: &[(String, String)],
        opts: &[String],
    ) -> Result<Vec<Value>> {
        self.snapshots_listing(&["--json", "snapshots"], repo, password, extra_envs, opts)
    }

    /// The same listing without taking a repository lock — strictly
    /// read-only, for the prune dry-run (which must not even create a lock
    /// file).
    pub fn list_snapshots_no_lock(
        &self,
        repo: &str,
        password: &str,
        extra_envs: &[(String, String)],
        opts: &[String],
    ) -> Result<Vec<Value>> {
        let args = ["--no-lock", "--json", "snapshots"];
        self.snapshots_listing(&args, repo, password, extra_envs, opts)
    }

    /// The Vaultline 3 snapshots of one application (`--tag a,b` is an AND
    /// of both tags in restic).
    pub fn list_tagged(
        &self,
        app: &str,
        repo: &str,
        password: &str,
        extra_envs: &[(String, String)],
        opts: &[String],
    ) -> Result<Vec<Value>> {
        let tag = format!("{},vl-app={app}", vaultline_core::manifest::TAG_MARKER);
        let args = ["--no-lock", "--json", "snapshots", "--tag", tag.as_str()];
        self.snapshots_listing(&args, repo, password, extra_envs, opts)
    }

    /// The bytes of one file inside a snapshot (`restic dump`).
    pub fn dump(
        &self,
        snapshot_id: &str,
        path: &str,
        repo: &str,
        password: &str,
        extra_envs: &[(String, String)],
        opts: &[String],
    ) -> Result<Vec<u8>> {
        let output = self.run(
            &["--no-lock", "dump"],
            &[snapshot_id.to_string(), path.to_string()],
            repo,
            password,
            extra_envs,
            opts,
        )?;
        self.ensure_success(&output)?;
        Ok(output.stdout)
    }

    /// The whole snapshot listing (`ls --json`, without a lock): the
    /// snapshot line, then one line per node, parents before children.
    pub fn ls(
        &self,
        snapshot_id: &str,
        repo: &str,
        password: &str,
        extra_envs: &[(String, String)],
        opts: &[String],
    ) -> Result<Vec<Value>> {
        let output = self.run(
            &["--no-lock", "--json", "ls"],
            &[snapshot_id.to_string()],
            repo,
            password,
            extra_envs,
            opts,
        )?;
        self.ensure_success(&output)?;
        Ok(parse_json_lines(&output.stdout))
    }

    /// The listing fallback (probe §5): walk the snapshot tree for the one
    /// path ending in `/.vaultline/manifest.json`. Costs a full tree walk,
    /// so only `state rebuild` uses it, when the tag is missing or stale.
    pub fn find_manifest_path(
        &self,
        snapshot_id: &str,
        repo: &str,
        password: &str,
        extra_envs: &[(String, String)],
        opts: &[String],
    ) -> Result<Option<String>> {
        let suffix = format!("/{}", vaultline_core::manifest::MANIFEST_RELATIVE_PATH);
        Ok(self
            .ls(snapshot_id, repo, password, extra_envs, opts)?
            .into_iter()
            .find_map(|line| {
                let path = line.get("path")?.as_str()?;
                (line.get("type").and_then(Value::as_str) == Some("file")
                    && path.ends_with(&suffix))
                .then(|| path.to_string())
            }))
    }

    fn snapshots_listing(
        &self,
        args: &[&str],
        repo: &str,
        password: &str,
        extra_envs: &[(String, String)],
        opts: &[String],
    ) -> Result<Vec<Value>> {
        let output = self.run(args, &[], repo, password, extra_envs, opts)?;
        self.ensure_success(&output)?;
        let mut snapshots = Vec::new();
        for line in parse_json_lines(&output.stdout) {
            if let Value::Array(items) = line {
                snapshots.extend(items);
            } else {
                snapshots.push(line);
            }
        }
        Ok(snapshots)
    }

    /// Run a backup: the given paths enter the repository, the given glob
    /// patterns are excluded. Returns the engine's summary.
    #[allow(clippy::too_many_arguments)]
    pub fn backup(
        &self,
        repo: &str,
        password: &str,
        paths: &[&Path],
        excludes: &[String],
        tags: &[String],
        extra_envs: &[(String, String)],
        opts: &[String],
        timeout: Option<std::time::Duration>,
    ) -> Result<BackupSummary> {
        let mut command = self.command(password, extra_envs, opts);
        command.timeout(timeout);
        command.arg("-r").arg(repo).args(["--json", "backup"]);
        for exclude in excludes {
            command.arg("--exclude").arg(exclude);
        }
        for tag in tags {
            command.arg("--tag").arg(tag);
        }
        command.arg("--").args(paths);
        let output = command.output_or(|e| self.spawn_error(e))?;
        // Exit 3: "at least one source file could not be read" — restic
        // still wrote the snapshot (its summary is on stdout). It is a
        // real, incomplete snapshot, never "repository does not exist".
        if output.status.code() == Some(3) {
            let mut summary = parse_backup_summary(&output.stdout)?;
            summary.unreadable = unreadable_items(&output.stderr);
            return Ok(summary);
        }
        self.ensure_success(&output)?;
        parse_backup_summary(&output.stdout)
    }

    /// Forget the given snapshot ids (one `forget` invocation; ids are
    /// argv entries, never a shell string).
    pub fn forget(
        &self,
        ids: &[String],
        repo: &str,
        password: &str,
        extra_envs: &[(String, String)],
        opts: &[String],
    ) -> Result<()> {
        let output = self.run(&["forget"], ids, repo, password, extra_envs, opts)?;
        self.ensure_success(&output)
    }

    /// Reclaim repository space from forgotten snapshots. The engine's own
    /// defaults govern repack aggressiveness (max-unused/max-repack) — the
    /// engine is the authority on its repository internals.
    pub fn prune(
        &self,
        repo: &str,
        password: &str,
        extra_envs: &[(String, String)],
        opts: &[String],
    ) -> Result<()> {
        let output = self.run(&["prune"], &[], repo, password, extra_envs, opts)?;
        self.ensure_success(&output)
    }

    /// Verify repository integrity (the quick structural check — the
    /// verification-level L2 gate; `--read-data` sampling is a later level).
    pub fn check(
        &self,
        repo: &str,
        password: &str,
        extra_envs: &[(String, String)],
        opts: &[String],
    ) -> Result<()> {
        let output = self
            .command(password, extra_envs, opts)
            .arg("-r")
            .arg(repo)
            .arg("check")
            .output_or(|e| self.spawn_error(e))?;
        self.ensure_success(&output)
    }

    /// Remove the repository's STALE locks with restic's own `unlock`
    /// (never `--remove-all`, which also deletes live locks). restic
    /// decides staleness: a lock is stale when it was not refreshed for
    /// 30 minutes, or when it was made on this host by a process that no
    /// longer exists. Returns how many locks restic removed.
    pub fn unlock(
        &self,
        repo: &str,
        password: &str,
        extra_envs: &[(String, String)],
        opts: &[String],
    ) -> Result<u64> {
        let output = self.run(&["unlock"], &[], repo, password, extra_envs, opts)?;
        self.ensure_success(&output)?;
        Ok(parse_removed_locks(&output.stdout))
    }

    /// The locks left in the repository, each restic's own lock record
    /// (`time`, `exclusive`, `hostname`, `username`, `pid`). Read with
    /// `--no-lock`: listing must not add a lock of its own.
    pub fn locks(
        &self,
        repo: &str,
        password: &str,
        extra_envs: &[(String, String)],
        opts: &[String],
    ) -> Result<Vec<Value>> {
        let list = ["--no-lock", "list", "locks"];
        let output = self.run(&list, &[], repo, password, extra_envs, opts)?;
        self.ensure_success(&output)?;
        let lock_ids = |stdout: &[u8]| -> Vec<String> {
            String::from_utf8_lossy(stdout)
                .split_whitespace()
                .filter(|id| id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit()))
                .map(str::to_string)
                .collect()
        };
        let mut locks = Vec::new();
        let mut unread = Vec::new();
        for id in lock_ids(&output.stdout) {
            let cat = ["--no-lock", "cat", "lock"];
            let lock = self.run(
                &cat,
                std::slice::from_ref(&id),
                repo,
                password,
                extra_envs,
                opts,
            )?;
            match (
                lock.status.success(),
                serde_json::from_slice::<Value>(&lock.stdout),
            ) {
                (true, Ok(value)) => locks.push(value),
                _ => unread.push(id),
            }
        }
        // A lock whose holder finished between the two calls is gone. Any
        // other failure to read it (network, permissions, a damaged file)
        // is NOT proof of that: it used to be counted as gone, so unlock
        // could say "not locked" while a lock remained (audit Low). Only a
        // second listing decides.
        if !unread.is_empty() {
            let output = self.run(&list, &[], repo, password, extra_envs, opts)?;
            self.ensure_success(&output)?;
            let still = lock_ids(&output.stdout);
            for id in unread.into_iter().filter(|id| still.contains(id)) {
                locks.push(serde_json::json!({ "id": id, "unreadable": true }));
            }
        }
        Ok(locks)
    }

    fn command(&self, password: &str, extra_envs: &[(String, String)], opts: &[String]) -> Cmd {
        let mut command = crate::process::Cmd::new(&self.bin);
        // The password is an environment variable for restic, not argv.
        command.env("RESTIC_PASSWORD", password);
        // restic prefers a password file or command over RESTIC_PASSWORD:
        // a stray one in the caller's environment would silently replace
        // the declared password (audit M7).
        command.env_remove("RESTIC_PASSWORD_FILE");
        command.env_remove("RESTIC_PASSWORD_COMMAND");
        for (key, value) in extra_envs {
            command.env(key, value);
        }
        // Global options (the sftp key/known-hosts wiring) — argv only.
        command.args(opts);
        command
    }

    fn spawn_error(&self, e: std::io::Error) -> VaultlineError {
        if e.kind() == std::io::ErrorKind::NotFound {
            VaultlineError::categorized(
                ErrorKind::Operational,
                Category::Dependency,
                format!(
                    "restic not found (looked for {}): install restic or point VAULTLINE_RESTIC_BIN at the binary",
                    self.bin.display()
                ),
            )
        } else {
            VaultlineError::with_source(ErrorKind::Operational, "cannot start restic", e)
        }
    }

    fn ensure_success(&self, output: &std::process::Output) -> Result<()> {
        match output.status.code() {
            Some(0) => Ok(()),
            Some(code) => Err(classify_failure(code).into_error(&output.stderr)),
            None => Err(VaultlineError::new(
                ErrorKind::Operational,
                "restic was terminated by a signal",
            )),
        }
    }
}

/// Classify a restic failure by its exit code alone (DECISIONS §4, the
/// 0.17.1 floor). restic >= 0.17.1 documents: 1 fatal, 3 a backup that
/// could not read some source data, 10 repository does not exist, 11 the
/// repository lock could not be acquired, 12 wrong password, 130
/// interrupted. Message text is displayed (in [`ResticFailure::into_error`])
/// but never decides the class — the 2.0.x message classifier, needed for
/// restic 0.16.4, stays on `release/2.0.x`. Interruption is Vaultline's own
/// knowledge: exit 130 is supporting evidence only (probe §1).
pub fn classify_failure(code: i32) -> ResticFailure {
    match code {
        10 => ResticFailure::RepoMissing,
        11 => ResticFailure::Locked,
        12 => ResticFailure::WrongPassword,
        130 => ResticFailure::Interrupted,
        _ => ResticFailure::Generic,
    }
}

impl ResticFailure {
    /// Convert to a typed vaultline error; `stderr` supplies detail (the
    /// lock holder, the generic tail). It never receives the password.
    pub(crate) fn into_error(self, stderr: &[u8]) -> VaultlineError {
        match self {
            ResticFailure::RepoMissing => VaultlineError::categorized(
                ErrorKind::Operational,
                Category::RepositoryMissing,
                "repository does not exist".to_string(),
            ),
            ResticFailure::Locked => {
                // restic names the holder ("… locked by PID 31084 on HOST
                // by USER") and its age; both help decide live vs stale.
                let text = String::from_utf8_lossy(stderr);
                let holder: Vec<&str> = text
                    .lines()
                    .map(str::trim)
                    .filter(|l| l.contains("locked by") || l.starts_with("lock was created"))
                    .collect();
                let holder = if holder.is_empty() {
                    String::new()
                } else {
                    format!(" ({})", holder.join("; "))
                };
                VaultlineError::categorized(
                    ErrorKind::Operational,
                    Category::LockBusy,
                    format!(
                        "the repository is locked by another restic process{holder}. If that operation is still running on any machine, wait for it to finish and retry; if it was interrupted, `vaultline backup unlock` removes stale locks"
                    ),
                )
            }
            ResticFailure::WrongPassword => VaultlineError::categorized(
                ErrorKind::Config,
                Category::Credentials,
                // Never the value: this text reaches stderr and the logs.
                "the repository password was rejected — check its source (application.storage.password_env, _credential, _file or _command)".to_string(),
            ),
            ResticFailure::Interrupted => VaultlineError::categorized(
                ErrorKind::Operational,
                Category::Interrupted,
                "restic was interrupted".to_string(),
            ),
            ResticFailure::Generic => {
                let tail = stderr_tail(stderr);
                let hint = transport_hint(&String::from_utf8_lossy(stderr))
                    .map(|h| format!("{h} — "))
                    .unwrap_or_default();
                if tail.is_empty() {
                    VaultlineError::new(ErrorKind::Operational, format!("{hint}restic failed"))
                } else {
                    VaultlineError::new(
                        ErrorKind::Operational,
                        format!("{hint}restic failed: {tail}"),
                    )
                }
            }
        }
    }
}

/// A plain-language diagnosis for the storage-transport failures restic
/// relays from ssh (sftp) or rclone (ftp) — ADR-011. The raw stderr tail
/// still follows it; unrecognized failures get no hint, never a guess.
fn transport_hint(stderr: &str) -> Option<&'static str> {
    if stderr.contains("Host key verification failed") {
        Some(
            "SFTP host key verification failed: the server's key is missing from the known_hosts file or has CHANGED — verify the server's fingerprint out of band before adding it (Vaultline never trusts an unknown key)",
        )
    } else if stderr.contains("Permission denied (") {
        Some(
            "SFTP authentication failed: the server rejected the login (check storage.user and storage.key_file, or the ssh agent)",
        )
    } else if stderr.contains("FTP connection") && stderr.contains(": 530 ") {
        Some(
            "FTP login rejected: check storage.user and the ftp_password source (storage.ftp_password_env, _credential, _file or _command)",
        )
    } else if stderr.contains("tls: failed to verify certificate") || stderr.contains("x509: ") {
        Some(
            "FTPS certificate verification failed: the server's certificate is not trusted by this host — install its CA in the system trust store (Vaultline never skips verification)",
        )
    } else if stderr.contains("FTP connection") && stderr.contains("i/o timeout") {
        Some(
            "the FTP server did not answer in time — check host and port, and that storage.tls matches the server (an implicit/explicit mismatch stalls until the timeout)",
        )
    } else if stderr.contains("unable to start the sftp session") {
        // restic relays ssh's own stderr asynchronously and can exit before
        // it is flushed (observed under load), so ssh's reason may be
        // missing — this is restic's stable line for every such failure.
        Some(
            "SFTP session could not start: ssh exited before the SFTP handshake — usually an unknown or changed host key (known_hosts), a rejected key, or an unreachable host; run `ssh -p <port> <user>@<host>` with the same key and known_hosts to see ssh's own reason",
        )
    } else {
        None
    }
}

/// The last line(s) of restic's stderr, for diagnostics (JSON on stdout
/// carries data; stderr carries restic's human errors).
fn stderr_tail(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    text.lines().rev().take(3).collect::<Vec<_>>().join(" | ")
}

/// How many locks `restic unlock` reports removing ("successfully removed
/// N locks"; nothing is printed when there was nothing to remove).
fn parse_removed_locks(stdout: &[u8]) -> u64 {
    let text = String::from_utf8_lossy(stdout);
    text.lines()
        .filter_map(|line| line.trim().strip_prefix("successfully removed "))
        .filter_map(|rest| rest.split_whitespace().next()?.parse::<u64>().ok())
        .sum()
}

/// Parse restic's `--json` line stream tolerantly: every line is a JSON
/// object; lines that do not parse are ignored (unknown message types).
fn parse_json_lines(stdout: &[u8]) -> Vec<Value> {
    String::from_utf8_lossy(stdout)
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line.trim()).ok())
        .collect()
}

/// Find the `message_type: "summary"` line of a backup run and extract the
/// engine snapshot reference. Missing or malformed summary = the contract
/// was violated; we cannot record the snapshot, so the run is a failure.
fn parse_backup_summary(stdout: &[u8]) -> Result<BackupSummary> {
    let lines = parse_json_lines(stdout);
    for line in lines {
        if line.get("message_type").and_then(Value::as_str) == Some("summary") {
            let snapshot_id = line
                .get("snapshot_id")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    VaultlineError::new(
                        ErrorKind::Operational,
                        "restic reported a backup summary without a snapshot_id — cannot record the snapshot".to_string(),
                    )
                })?;
            return Ok(BackupSummary {
                snapshot_id: snapshot_id.to_string(),
                files_new: line.get("files_new").and_then(Value::as_u64).unwrap_or(0),
                total_bytes_processed: line
                    .get("total_bytes_processed")
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
                unreadable: Vec::new(),
            });
        }
    }
    Err(VaultlineError::new(
        ErrorKind::Operational,
        "restic reported success without a summary line — cannot record the snapshot".to_string(),
    ))
}

/// The source items a backup could not read, from restic's `--json`
/// error lines (`{"message_type":"error","item":…,"error":{"message":…}}`).
/// Lines that are not JSON (older restic) are kept verbatim, so nothing
/// restic reported is dropped.
fn unreadable_items(stderr: &[u8]) -> Vec<String> {
    let mut items = Vec::new();
    for line in String::from_utf8_lossy(stderr).lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        match serde_json::from_str::<Value>(line) {
            Ok(value) => {
                if value.get("message_type").and_then(Value::as_str) != Some("error") {
                    continue;
                }
                let message = value
                    .pointer("/error/message")
                    .and_then(Value::as_str)
                    .unwrap_or("unreadable");
                items.push(match value.get("item").and_then(Value::as_str) {
                    Some(item) if !message.contains(item) => format!("{item}: {message}"),
                    _ => message.to_string(),
                });
            }
            Err(_) if line.starts_with("Warning:") => {}
            Err(_) => items.push(line.to_string()),
        }
    }
    items
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    /// restic 0.20's exit-3 stderr (path shortened): the backup made a
    /// snapshot but could not read one file — audit H3.
    #[test]
    fn exit_3_is_a_partial_backup_never_a_missing_repository() {
        let stderr = br#"{"message_type":"error","error":{"message":"open C:\\src\\locked.txt: The process cannot access the file because it is being used by another process."},"during":"archival","item":"C:\\src\\locked.txt"}
{"message_type":"exit_error","code":3,"message":"Warning: at least one source file could not be read"}
"#;
        assert_eq!(classify_failure(3), ResticFailure::Generic);
        let items = unreadable_items(stderr);
        assert_eq!(items.len(), 1, "{items:?}");
        assert!(items[0].contains("locked.txt"), "{items:?}");
        // Older restic prints plain text.
        let plain = b"error: open /srv/a: permission denied\nWarning: at least one source file could not be read\n";
        assert_eq!(
            unreadable_items(plain),
            vec!["error: open /srv/a: permission denied"]
        );
    }

    #[test]
    fn restic_exit_codes_decide_the_class() {
        // restic >= 0.17.1's documented table (the 3.0 floor).
        assert_eq!(classify_failure(10), ResticFailure::RepoMissing);
        assert_eq!(classify_failure(11), ResticFailure::Locked);
        assert_eq!(classify_failure(12), ResticFailure::WrongPassword);
        assert_eq!(classify_failure(130), ResticFailure::Interrupted);
    }

    #[test]
    fn unknown_exit_codes_are_generic_never_guessed() {
        assert_eq!(classify_failure(77), ResticFailure::Generic);
        assert_eq!(classify_failure(1), ResticFailure::Generic);
        assert_eq!(classify_failure(2), ResticFailure::Generic);
    }

    /// The 2.0.x message fixtures (restic 0.16.4's exit-1 texts, CI run
    /// 51648082453): in 3.0 a message never decides the class — those
    /// restic versions are refused before use, and the 0.16.4 classifier
    /// lives on `release/2.0.x`. The text is still shown to the user.
    #[test]
    fn messages_never_decide_the_class() {
        for stderr in [
            &b"Fatal: wrong password or no key found\n"[..],
            b"Fatal: repository does not exist\n",
            b"unable to create lock in backend: already locked\n",
            b"Fatal: unable to open config file: stat /tmp/.tmp0wZL0H/repos/thornwa/config: no such file or directory\nIs there a repository at the following location?\n/tmp/.tmp0wZL0H/repos/thornwa\n",
        ] {
            assert_eq!(classify_failure(1), ResticFailure::Generic);
            let err = classify_failure(1).into_error(stderr);
            let first = String::from_utf8_lossy(stderr);
            let first = first.lines().next().unwrap_or_default().to_string();
            assert!(err.to_string().contains(&first), "{err}");
        }
    }

    #[test]
    fn error_kinds_follow_the_exit_code_contract() {
        assert_eq!(ResticFailure::RepoMissing.into_error(b"").exit_code(), 7);
        assert_eq!(ResticFailure::Locked.into_error(b"").exit_code(), 5);
        assert_eq!(ResticFailure::WrongPassword.into_error(b"").exit_code(), 6);
        assert_eq!(ResticFailure::Interrupted.into_error(b"").exit_code(), 130);
        assert_eq!(ResticFailure::Generic.into_error(b"").exit_code(), 1);
    }

    #[test]
    fn restic_versions_below_the_floor_are_refused() {
        assert_eq!(
            parse_restic_version("restic 0.17.1 compiled with go1.22.5 on linux/amd64"),
            Some((0, 17, 1))
        );
        assert_eq!(
            parse_restic_version("restic 0.18.0-dev (compiled manually) compiled with go1.23"),
            Some((0, 18, 0))
        );
        assert_eq!(parse_restic_version("rustic 0.9"), None);
        assert!(
            check_restic_version("restic 0.17.1 compiled with go1.22.5 on linux/amd64").is_ok()
        );
        assert!(
            check_restic_version("restic 0.20.0 compiled with go1.25 on windows/amd64").is_ok()
        );
        assert!(check_restic_version("restic 1.0.0 compiled with go1.30 on linux/amd64").is_ok());
        for old in [
            "restic 0.16.4 compiled with go1.21.6 on linux/amd64",
            "restic 0.17.0 compiled with go1.22.5 on linux/amd64",
        ] {
            let err = check_restic_version(old).expect_err(old);
            assert_eq!(err.exit_code(), 8, "{old}");
            assert!(err.to_string().contains("0.17.1 or newer"), "{err}");
            assert!(err.to_string().contains("self-update"), "{err}");
        }
        let err = check_restic_version("garbage").expect_err("unparseable");
        assert_eq!(err.exit_code(), 8);
        assert!(err.to_string().contains("\"garbage\""), "{err}");
    }

    #[test]
    fn only_the_declared_password_reaches_restic() {
        let restic = Restic {
            bin: PathBuf::from("restic"),
        };
        let command = restic.command("pw", &[], &[]);
        let envs: Vec<_> = command.get_envs().collect();
        assert!(envs.contains(&(OsStr::new("RESTIC_PASSWORD"), Some(OsStr::new("pw")))));
        for removed in ["RESTIC_PASSWORD_FILE", "RESTIC_PASSWORD_COMMAND"] {
            assert!(envs.contains(&(OsStr::new(removed), None)), "{removed}");
        }
    }

    #[test]
    fn wrong_password_error_points_at_the_password_env_setting() {
        let err =
            ResticFailure::WrongPassword.into_error(b"Fatal: wrong password or no key found\n");
        assert!(err.to_string().contains("application.storage.password_env"));
    }

    #[test]
    fn lock_error_explains_retry() {
        let err = ResticFailure::Locked.into_error(b"");
        assert!(err.to_string().contains("locked"));
    }

    /// Regression: restic 0.20's lock contention (exit 11, probed
    /// 2026-12-17; this is its verbatim stderr, host and user renamed) was reported as "the
    /// repository password was rejected".
    const RESTIC_020_LOCKED: &[u8] = b"unable to create lock in backend: repository is already locked by PID 31084 on web-1 by WEB-1\\backup (UID 0, GID 0)\n\
lock was created at 2026-12-17 13:46:43 (3.0433086s ago)\n\
storage ID 93990ba6\n\
the `unlock` command can be used to remove stale locks\n";

    #[test]
    fn restic_020_lock_contention_is_locked_not_wrong_password() {
        assert_eq!(classify_failure(11), ResticFailure::Locked);
        let err = ResticFailure::Locked.into_error(RESTIC_020_LOCKED);
        let text = err.to_string();
        assert_eq!(err.exit_code(), 5);
        assert!(text.contains("locked by PID 31084 on web-1"), "{text}");
        assert!(text.contains("lock was created at"), "{text}");
        assert!(text.contains("vaultline backup unlock"), "{text}");
        assert!(!text.contains("password"), "{text}");
    }

    #[test]
    fn removed_lock_count_is_parsed() {
        assert_eq!(parse_removed_locks(b"successfully removed 1 locks\n"), 1);
        assert_eq!(parse_removed_locks(b"successfully removed 3 locks\n"), 3);
        // restic prints nothing when no lock was stale.
        assert_eq!(parse_removed_locks(b""), 0);
        assert_eq!(parse_removed_locks(b"some other line\n"), 0);
    }

    #[test]
    fn stderr_tail_is_included_in_generic_failures() {
        let err = ResticFailure::Generic.into_error(b"Fatal: unable to open repo\nMore detail\n");
        assert!(err.to_string().contains("unable to open repo"));
    }

    /// Transport failures get a plain-language diagnosis ahead of the raw
    /// tail (ADR-011). The stderr samples are the real lines the probes
    /// recorded (restic 0.20.0 + rclone 1.76.1 + OpenSSH).
    #[test]
    fn transport_failures_are_diagnosed() {
        let cases: [(&[u8], &str); 6] = [
            (
                b"Fatal: Fatal: create repository at sftp://u@127.0.0.1:2230//x failed: unable to start the sftp session, error: error receiving version packet from server: server unexpectedly closed connection: unexpected EOF\n",
                "SFTP session could not start",
            ),
            (
                b"subprocess ssh: vaultline-backup@127.0.0.1: Permission denied (publickey).\nFatal: unable to open repository at sftp://u@h:22//x: unable to start the sftp session\n",
                "SFTP authentication failed",
            ),
            (
                b"rclone: CRITICAL: Failed to create file system for \"x\": NewFs: failed to make FTP connection to \"127.0.0.1:2121\": 530 \"Incorrect password, not logged in\"\nFatal: unable to open repository at rclone:x: error talking HTTP to rclone: exit status 1\n",
                "FTP login rejected",
            ),
            (
                b"rclone: CRITICAL: NewFs: failed to make FTP connection to \"127.0.0.1:2124\": tls: failed to verify certificate: x509: certificate signed by unknown authority\n",
                "FTPS certificate verification failed",
            ),
            (
                b"rclone: CRITICAL: NewFs: failed to make FTP connection to \"127.0.0.1:2124\": read tcp 127.0.0.1:60933->127.0.0.1:2124: i/o timeout\n",
                "the FTP server did not answer in time",
            ),
            (
                b"Host key verification failed.\nFatal: unable to open repository at sftp://u@h:22//x: unable to start the sftp session\n",
                "SFTP host key verification failed",
            ),
        ];
        for (stderr, expected) in cases {
            let err = ResticFailure::Generic.into_error(stderr);
            let text = err.to_string();
            assert!(text.starts_with(expected), "{text}");
            assert!(
                text.contains("restic failed: "),
                "the raw tail follows: {text}"
            );
            assert_eq!(err.exit_code(), 1);
        }
        let plain = ResticFailure::Generic.into_error(b"Fatal: something else\n");
        assert_eq!(plain.to_string(), "restic failed: Fatal: something else");
    }

    #[test]
    fn summary_line_is_extracted_tolerantly() {
        // A realistic stream: status lines, an unknown line, garbage, then
        // the summary. Garbage must be ignored; the summary must be found.
        let stdout = concat!(
            "{\"message_type\":\"status\",\"percent_done\":0.5}\n",
            "{\"message_type\":\"unknown_future_type\",\"x\":1}\n",
            "not json at all\n",
            "{\"message_type\":\"summary\",\"files_new\":3,\"total_bytes_processed\":42,\"snapshot_id\":\"abc123\"}\n",
        );
        let summary = parse_backup_summary(stdout.as_bytes()).expect("summary found");
        assert_eq!(summary.snapshot_id, "abc123");
        assert_eq!(summary.files_new, 3);
        assert_eq!(summary.total_bytes_processed, 42);
    }

    #[test]
    fn missing_summary_is_a_failure() {
        let stdout = b"{\"message_type\":\"status\",\"percent_done\":1.0}\n";
        let err = parse_backup_summary(stdout).expect_err("no summary");
        assert!(err.to_string().contains("summary"));
    }

    #[test]
    fn malformed_summary_is_a_failure() {
        let stdout = b"{\"message_type\":\"summary\",\"files_new\":1}\n";
        let err = parse_backup_summary(stdout).expect_err("no snapshot_id");
        assert!(err.to_string().contains("snapshot_id"));
    }
}
