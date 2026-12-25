//! The backup command: `vaultline backup run` executes the Application
//! Recovery Definition against restic (ADR-V0-2), records the resulting
//! `BackupSnapshot` in the state file, and emits the named metrics.
//! `vaultline backup list` reads the state file.
//!
//! Honesty contract (failure-first): a snapshot record states exactly what
//! it captured — every declared source, database, and volume executes
//! (the three volume capture semantics included, ADR-V0-8), and the
//! snapshot's manifest records each capture path. The pre-flight defends
//! the run: a vanished source aborts the backup naming the path rather
//! than recording a silently-incomplete snapshot.

use std::path::{Path, PathBuf};
use std::time::Instant;

use chrono::Utc;
use tempfile::TempDir;
use tracing::{info, warn};

use vaultline_core::config;
use vaultline_core::error::{ErrorKind, Result, VaultlineError};
use vaultline_core::manifest::{
    MANIFEST_RELATIVE_PATH, MANIFEST_SCHEMA, RepositoryManifest, snapshot_tags,
};
use vaultline_core::model::{
    Application, BackupSnapshot, CaptureSemantics, ConfigMetadata, EngineSnapshotRef, FtpTls,
    IntegrityInfo, RestoreMetadata, SourceKind, SourceManifest, SourceManifestEntry, StorageKind,
    VerificationLevel,
};
use vaultline_core::state::State;

use crate::engine::Restic;
use crate::metrics;

#[derive(clap::Args)]
pub struct BackupRunArgs {
    /// The configuration file (one application per file).
    #[arg(long, default_value = "vaultline.yml")]
    pub config: PathBuf,

    /// Machine-readable result on stdout (exit code unchanged).
    #[arg(long)]
    pub json: bool,

    /// Back up only this policy's components (default: every policy,
    /// one snapshot each).
    #[arg(long)]
    pub policy: Option<String>,
}

#[derive(clap::Args)]
pub struct BackupListArgs {
    #[arg(long, default_value = "vaultline.yml")]
    pub config: PathBuf,

    /// Machine-readable result on stdout.
    #[arg(long)]
    pub json: bool,
}

/// Whether the process with the given pid is alive on this host
/// (ADR-007, the stale-lock liveness check). Fail-safe: when the
/// platform probe cannot run, the answer is "alive" — a lock is never
/// reclaimed without evidence of the holder's death.
pub fn process_is_alive(pid: u32) -> bool {
    // /proc answers for every user's processes; `kill -0` reports EPERM —
    // "dead" — for a live process owned by someone else.
    #[cfg(target_os = "linux")]
    {
        Path::new(&format!("/proc/{pid}")).exists()
    }
    #[cfg(all(unix, not(target_os = "linux")))]
    {
        crate::process::Cmd::new("kill")
            .args(["-0", &pid.to_string()])
            .output()
            .map(|output| output.status.success())
            .unwrap_or(true)
    }
    #[cfg(windows)]
    {
        crate::process::Cmd::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH"])
            .output()
            .map(|output| String::from_utf8_lossy(&output.stdout).contains(&pid.to_string()))
            .unwrap_or(true)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = pid;
        true
    }
}

/// The start time of the process with the given pid, as the platform can
/// best express it (ADR-007's pid-reuse defense: a live pid whose start
/// time differs from the lock's record is a REUSED pid, not the holder).
/// Linux reads /proc/<pid>/stat directly (no spawn); Windows asks
/// PowerShell for StartTime (a spawn — paid once per command at lock
/// acquisition, and only on contention after that; recorded cost). None
/// when the platform has no probe (non-Linux unix) or the probe cannot
/// answer — the lock then degrades to liveness-only, honestly.
pub fn process_started(pid: u32) -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        // The stat line is "pid (comm) rest...": the comm may contain
        // spaces and parens, so everything after the LAST ')' holds the
        // numeric fields — field 3 (state) onwards. Starttime is field
        // 22, i.e. index 19 of that tail.
        let after = stat.rsplit_once(')')?.1;
        Some(after.split_whitespace().nth(19)?.to_string())
    }
    #[cfg(windows)]
    {
        let output = crate::process::Cmd::new("powershell")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                &format!("(Get-Process -Id {pid}).StartTime.ToFileTimeUtc()"),
            ])
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        let text = String::from_utf8_lossy(&output.stdout);
        Some(text.trim().to_string()).filter(|s| !s.is_empty())
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        let _ = pid;
        None
    }
}

/// The contention checker (ADR-007): a holder is alive when it is the
/// SAME process the lock recorded — the pid is live AND (when the lock
/// recorded a start time) the current process at that pid started at the
/// recorded time. A pid-only lock (an earlier build's) falls back to
/// liveness alone. Fail-safe: an unanswerable probe reads as alive —
/// never reclaim without evidence.
pub(crate) fn holder_is_alive(pid: u32, recorded_started: Option<&str>) -> bool {
    // A pid that no longer exists is dead whatever the lock recorded: the
    // start-time probe cannot answer for it, and reading that silence as
    // "alive" kept every crashed run's lock forever (the ADR-011 finding).
    if !process_is_alive(pid) {
        return false;
    }
    match recorded_started {
        Some(recorded) => process_started(pid).is_none_or(|current| current == recorded),
        None => true,
    }
}

/// The state lock with the platform probes wired: the holder's start
/// time is recorded at acquisition and verified at contention.
pub fn state_lock(state_dir: &Path) -> Result<vaultline_core::state::StateLock> {
    vaultline_core::state::StateLock::acquire_with(
        state_dir,
        &|| process_started(std::process::id()),
        &holder_is_alive,
    )
}

/// The state directory: `VAULTLINE_STATE_DIR` overrides, else the platform
/// data directory (e.g. `~/.local/share/vaultline` on Linux,
/// `%LOCALAPPDATA%\vaultline` on Windows).
pub fn state_dir() -> Result<PathBuf> {
    if let Some(dir) = std::env::var_os("VAULTLINE_STATE_DIR") {
        return Ok(PathBuf::from(dir));
    }
    dirs::data_local_dir()
        .or_else(dirs::data_dir)
        .map(|d| d.join("vaultline"))
        .ok_or_else(|| {
            VaultlineError::new(
                ErrorKind::Internal,
                "cannot determine a state directory on this platform; set VAULTLINE_STATE_DIR",
            )
        })
}

/// The repository password, from its configured source (D-6). Never from
/// the configuration file itself.
pub fn resolve_password(app: &Application) -> Result<String> {
    crate::secret::resolve(&app.storage.password, "application.storage.password")
}

/// The restic repository URL for the declared storage target (ADR-V0-4:
/// thin adapters — restic's own backends carry the connectivity).
pub fn repo_url(app: &Application) -> Result<String> {
    let repo = app.storage.repository.as_deref().unwrap_or(&app.name);
    match &app.storage.kind {
        StorageKind::Local { path } => Ok(format!("{}/{}", path.trim_end_matches('/'), repo)),
        StorageKind::S3Compatible {
            endpoint, bucket, ..
        } => Ok(format!(
            "s3:{}/{}/{}",
            endpoint.trim_end_matches('/'),
            bucket,
            repo
        )),
        StorageKind::Sftp {
            host,
            port,
            user,
            path,
            ..
        } => Ok(format!(
            // The URI form is the ONLY restic sftp shape that carries a
            // port: the bare `sftp:user@host:path` form treats the
            // first colon as the path separator, so an embedded port
            // silently becomes part of the directory and ssh connects
            // to port 22 (verified against restic 0.16.4's config
            // parser — the first hosted SFTP run surfaced the bug the
            // agent-gated test had never executed).
            "sftp://{user}@{host}:{port}//{}/{}",
            path.trim_matches('/'),
            repo
        )),
        // restic's rclone backend with an on-the-fly rclone remote (ADR-011):
        // every non-secret setting lives in the connection string, which
        // outranks any RCLONE_FTP_* variable in the environment (probed: a
        // stray RCLONE_FTP_HOST otherwise redirects the login). host and
        // user are validated free of double quotes.
        StorageKind::Ftp {
            host,
            port,
            user,
            path,
            tls,
            ..
        } => Ok(format!(
            "rclone::ftp,host=\"{host}\",port={port},user=\"{user}\",tls={},explicit_tls={},no_check_certificate=false:{}/{}",
            *tls == FtpTls::Implicit,
            *tls == FtpTls::Explicit,
            path.trim_end_matches('/'),
            repo
        )),
    }
}

/// Environment variables restic needs for non-local backends (credential
/// names resolved from the environment, values forwarded — never literals).
pub fn storage_envs(app: &Application) -> Result<Vec<(String, String)>> {
    match &app.storage.kind {
        StorageKind::Local { .. } => Ok(Vec::new()),
        StorageKind::S3Compatible {
            endpoint,
            region,
            access_key,
            secret_key,
            ..
        } => {
            if config::is_plaintext_s3(Some(endpoint)) {
                warn!("{}", config::PLAINTEXT_S3_WARNING);
            }
            let mut envs = vec![
                (
                    String::from("AWS_ACCESS_KEY_ID"),
                    crate::secret::resolve(access_key, "application.storage.access_key")?,
                ),
                (
                    String::from("AWS_SECRET_ACCESS_KEY"),
                    crate::secret::resolve(secret_key, "application.storage.secret_key")?,
                ),
            ];
            if let Some(region_env) = region {
                envs.push((
                    String::from("AWS_DEFAULT_REGION"),
                    crate::secret::resolve(
                        &vaultline_core::model::Secret::Env(region_env.clone()),
                        "application.storage.region",
                    )?,
                ));
            }
            Ok(envs)
        }
        StorageKind::Sftp {
            key_file,
            known_hosts,
            ..
        } => {
            // The declared files must exist — a missing key surfaces as a
            // named configuration error, not an opaque ssh failure.
            for (field, path) in [("key_file", key_file), ("known_hosts", known_hosts)] {
                if let Some(path) = path {
                    if Path::new(path).is_file() {
                        continue;
                    }
                    return Err(VaultlineError::new(
                        ErrorKind::Config,
                        format!(
                            "application.storage.{field}: {path} does not exist or is not a file"
                        ),
                    ));
                }
            }
            Ok(Vec::new())
        }
        StorageKind::Ftp {
            ftp_password, tls, ..
        } => {
            if *tls == FtpTls::None {
                warn!("{}", config::PLAINTEXT_FTP_WARNING);
            }
            let password =
                crate::secret::resolve(ftp_password, "application.storage.ftp_password")?;
            Ok(vec![
                // The user's rclone.conf never shapes this remote.
                (String::from("RCLONE_CONFIG"), String::new()),
                (String::from("RCLONE_FTP_PASS"), rclone_obscure(&password)?),
                // The one global switch that disables certificate checks
                // even through the connection string (probed) — pinned off.
                (
                    String::from("RCLONE_NO_CHECK_CERTIFICATE"),
                    String::from("false"),
                ),
            ])
        }
    }
}

/// The rclone binary for ftp storage: `VAULTLINE_RCLONE_BIN` overrides,
/// else `rclone` on PATH.
fn rclone_bin() -> Result<PathBuf> {
    crate::database::locate_tool("VAULTLINE_RCLONE_BIN", "rclone")
}

/// rclone accepts passwords only in its obscured form. The value goes in
/// on stdin, never argv; the obscured form is reversible, so it is
/// handled as a secret too (only ever placed in the child environment).
fn rclone_obscure(password: &str) -> Result<String> {
    let bin = rclone_bin()?;
    let output = crate::process::Cmd::new(&bin)
        .args(["obscure", "-"])
        .input(password.as_bytes())
        .timeout(Some(std::time::Duration::from_secs(60)))
        .output_or(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                VaultlineError::new(
                    ErrorKind::Operational,
                    format!(
                        "rclone not found (looked for {}): ftp storage needs rclone — install it or point VAULTLINE_RCLONE_BIN at the binary",
                        bin.display()
                    ),
                )
            } else {
                VaultlineError::with_source(ErrorKind::Operational, "cannot start rclone", e)
            }
        })?;
    let obscured = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if !output.status.success() || obscured.is_empty() {
        return Err(VaultlineError::new(
            ErrorKind::Operational,
            format!(
                "rclone obscure failed (exit {:?}) — check the rclone installation",
                output.status.code()
            ),
        ));
    }
    Ok(obscured)
}

/// The extra restic arguments for an sftp target whose `key_file` /
/// `known_hosts` are declared (ADR-002 amendment part 3): `-o
/// sftp.args=<tokens>` extends the native ssh argv restic builds —
/// `-o BatchMode=yes` (prompts become clean failures: restic's stdin is
/// the sftp pipe) plus `-i '<key_file>'` / `-o
/// 'UserKnownHostsFile=<known_hosts>'`. Evidence (restic source +
/// an argv-capturing ssh shim probe, 2026-09-08): the sftp backend
/// always execs the native ssh client and tokenizes the option string
/// with its shell-splitter, then hands the tokens to exec.Command as
/// argv — no shell executes anywhere in the chain. One tokenizer
/// subtlety the shim probe caught: its quotes are SEPARATORS, not
/// concatenators — `Key='v'` splits into `Key=` and `v`, so an option
/// whose value carries a path must be quoted WHOLE ('Key=v'), while
/// `-i '<path>'` is correct as two tokens (the path is its own
/// argument). Validation rejects quote and newline characters in the
/// paths, so whole-token quoting is unambiguous.
///
/// ADR-011 additions: a declared `known_hosts` is authoritative
/// (`StrictHostKeyChecking=yes` — an unknown or changed key fails
/// whatever `~/.ssh/config` says), and every sftp target gets a connect
/// timeout plus keepalives, so a silent peer fails in about a minute
/// instead of holding the locks. Without `key_file`/`known_hosts` the
/// agent / `~/.ssh/config` path is otherwise unchanged (no BatchMode: an
/// interactive run may still prompt for a key passphrase).
///
/// For ftp storage the option names the rclone binary restic's rclone
/// backend starts. Local and s3 need no options.
pub fn restic_storage_opts(app: &Application) -> Result<Vec<String>> {
    match &app.storage.kind {
        StorageKind::Sftp {
            key_file,
            known_hosts,
            ..
        } => {
            let mut tokens = Vec::new();
            if key_file.is_some() || known_hosts.is_some() {
                tokens.push("-o BatchMode=yes".to_string());
            }
            if let Some(key) = key_file {
                tokens.push(format!("-i '{key}'"));
            }
            if let Some(hosts) = known_hosts {
                tokens.push(format!("-o 'UserKnownHostsFile={hosts}'"));
                tokens.push("-o StrictHostKeyChecking=yes".to_string());
            }
            tokens.extend(
                [
                    "-o ConnectTimeout=30",
                    "-o ServerAliveInterval=15",
                    "-o ServerAliveCountMax=4",
                ]
                .map(String::from),
            );
            Ok(vec![
                "-o".to_string(),
                format!("sftp.args={}", tokens.join(" ")),
            ])
        }
        StorageKind::Ftp { .. } => Ok(vec!["-o".to_string(), rclone_program_opt(&rclone_bin()?)?]),
        StorageKind::Local { .. } | StorageKind::S3Compatible { .. } => Ok(Vec::new()),
    }
}

/// restic shell-splits `rclone.program` like `sftp.args`: an unquoted
/// Windows path loses its backslashes (`C:\x\rclone.exe` runs `C:`), so
/// the value is single-quoted and a path holding `'` is refused.
fn rclone_program_opt(bin: &Path) -> Result<String> {
    let bin = bin.display().to_string();
    if bin.contains('\'') {
        return Err(VaultlineError::new(
            ErrorKind::Operational,
            format!(
                "the rclone path {bin} contains a single quote, which restic cannot be given — move rclone or point VAULTLINE_RCLONE_BIN elsewhere"
            ),
        ));
    }
    Ok(format!("rclone.program='{bin}'"))
}

/// Replace the userinfo of every `scheme://user:token@host` URL in `text`
/// with `***`. git echoes the remote in its errors, and a remote may carry
/// an inline token; the error text reaches logs and stderr (audit Low).
pub(crate) fn redact_url_credentials(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("://") {
        let (head, tail) = rest.split_at(at + 3);
        out.push_str(head);
        let authority_end = tail
            .find(|c: char| c == '/' || c == '\'' || c == '"' || c.is_whitespace())
            .unwrap_or(tail.len());
        match tail[..authority_end].rfind('@') {
            Some(userinfo_end) => {
                out.push_str("***");
                rest = &tail[userinfo_end..];
            }
            None => rest = tail,
        }
    }
    out.push_str(rest);
    out
}

/// Stage a git source as a mirror clone (a bare clone with all refs — the
/// most complete local capture of a remote).
fn stage_git_mirror(name: &str, remote: &str) -> Result<(TempDir, PathBuf)> {
    let staging = tempfile::tempdir().map_err(|e| {
        VaultlineError::with_source(ErrorKind::Io, "cannot create the staging directory", e)
    })?;
    let target = staging.path().join(name);
    // `--`: a remote is always the positional repository, never an option.
    let output = crate::process::Cmd::new("git")
        .args(["clone", "--mirror", "--", remote])
        .arg(&target)
        .output_or(|e| {
            VaultlineError::with_source(
                ErrorKind::Operational,
                "cannot start git (is git installed?)",
                e,
            )
        })?;
    if !output.status.success() {
        let tail = redact_url_credentials(&String::from_utf8_lossy(&output.stderr));
        return Err(VaultlineError::new(
            ErrorKind::Operational,
            format!(
                "git clone --mirror failed for source \"{name}\": {}",
                tail.lines().rev().take(3).collect::<Vec<_>>().join(" | ")
            ),
        ));
    }
    Ok((staging, target))
}

/// Run a source's quiesce rule (shell-free argv). Non-zero exit aborts the
/// backup — a source that did not quiesce is not captured half-way.
fn run_quiesce(name: &str, quiesce: &vaultline_core::model::Quiesce) -> Result<()> {
    info!(source = name, command = %quiesce.command, "running quiesce rule");
    let output = crate::process::Cmd::new(&quiesce.command)
        .args(&quiesce.args)
        .timeout(Some(std::time::Duration::from_secs(
            quiesce
                .timeout_secs
                .unwrap_or(vaultline_core::model::DEFAULT_HOOK_TIMEOUT_SECS),
        )))
        .output_or(|e| {
            VaultlineError::with_source(
                ErrorKind::Operational,
                format!("cannot start quiesce command for source \"{name}\""),
                e,
            )
        })?;
    if !output.status.success() {
        let tail = String::from_utf8_lossy(&output.stderr);
        return Err(VaultlineError::new(
            ErrorKind::Operational,
            format!(
                "quiesce command failed for source \"{name}\": {}",
                tail.lines().rev().take(3).collect::<Vec<_>>().join(" | ")
            ),
        ));
    }
    Ok(())
}

/// The resolution of a volume name to a host-reachable path.
pub struct ResolvedVolumePath {
    pub path: PathBuf,
    /// True when the path came from `docker volume inspect`. On Docker
    /// Desktop such mountpoints live inside the VM and may not be
    /// reachable from the host — the sidecar semantics exist for that.
    pub from_docker: bool,
}

/// Resolve a volume's capture path for direct semantics: a host path that
/// exists is used as-is; otherwise the name is treated as a Docker volume
/// and its mountpoint is resolved via `docker volume inspect`.
pub fn resolve_volume_path(name: &str) -> Result<ResolvedVolumePath> {
    let candidate = Path::new(name);
    if candidate.exists() {
        return Ok(ResolvedVolumePath {
            path: candidate.to_path_buf(),
            from_docker: false,
        });
    }
    info!(volume = name, "resolving docker volume mountpoint");
    let output = crate::process::Cmd::new("docker")
        .args(["volume", "inspect", "--format", "{{.Mountpoint}}", name])
        .output_or(|e| {
            VaultlineError::with_source(
                ErrorKind::Operational,
                format!(
                    "volume \"{name}\" is not an existing path and docker is not available to inspect it"
                ),
                e,
            )
        })?;
    if !output.status.success() {
        return Err(VaultlineError::new(
            ErrorKind::Operational,
            format!(
                "volume \"{name}\" is neither an existing path nor a docker volume: {}",
                String::from_utf8_lossy(&output.stderr)
                    .lines()
                    .rev()
                    .take(2)
                    .collect::<Vec<_>>()
                    .join(" | ")
            ),
        ));
    }
    let mountpoint = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if mountpoint.is_empty() {
        return Err(VaultlineError::new(
            ErrorKind::Operational,
            format!("docker reported no mountpoint for volume \"{name}\""),
        ));
    }
    Ok(ResolvedVolumePath {
        path: PathBuf::from(mountpoint),
        from_docker: true,
    })
}

/// The pause-first guard: unpauses its container when dropped — ALWAYS,
/// including on capture errors. An unpause failure is CRITICAL (the
/// container stays paused) and is logged with the manual fix.
pub struct ContainerPause {
    container: String,
    engaged: bool,
}

impl Drop for ContainerPause {
    fn drop(&mut self) {
        if !self.engaged {
            return;
        }
        // Runs even after a signal: a paused writer must not stay paused.
        match crate::process::Cmd::new("docker")
            .args(["unpause", &self.container])
            .cleanup()
            .timeout(Some(std::time::Duration::from_secs(60)))
            .output()
        {
            Ok(output) if output.status.success() => {
                info!(
                    container = self.container,
                    "writer container unpaused after the capture"
                );
            }
            Ok(output) => {
                tracing::error!(
                    container = self.container,
                    stderr = %String::from_utf8_lossy(&output.stderr).trim(),
                    "CRITICAL: docker unpause FAILED — the container is still paused; run `docker unpause {}`",
                    self.container
                );
            }
            Err(e) => {
                tracing::error!(
                    container = self.container,
                    error = %e,
                    "CRITICAL: docker unpause could not run — the container may still be paused; run `docker unpause {}`",
                    self.container
                );
            }
        }
    }
}

/// Pause the writer container (the pause-first semantics, ADR-V0-3's
/// third capture kind). A running container is paused and the returned
/// guard unpauses it; a container that is NOT running is already
/// quiescent, so the capture proceeds with a note; a running container
/// whose pause fails aborts — never capture live writes under a pause
/// that never happened.
fn pause_container(container: &str) -> Result<ContainerPause> {
    let output = crate::process::Cmd::new("docker")
        .args(["pause", container])
        .output_or(|e| {
            VaultlineError::with_source(
                ErrorKind::Operational,
                format!("docker is not available to pause container \"{container}\""),
                e,
            )
        })?;
    if output.status.success() {
        info!(container, "writer container paused for the capture");
        return Ok(ContainerPause {
            container: container.to_string(),
            engaged: true,
        });
    }
    // The pause failed — is the container even running? Evidence, not
    // stderr-message matching (the messages are docker's, not a contract).
    let running = crate::process::Cmd::new("docker")
        .args(["inspect", "--format", "{{.State.Running}}", container])
        .output();
    match running {
        Ok(state) if state.status.success() => {
            let running = String::from_utf8_lossy(&state.stdout).trim() == "true";
            if running {
                Err(VaultlineError::new(
                    ErrorKind::Operational,
                    format!(
                        "container \"{container}\" is running but docker pause failed: {}",
                        String::from_utf8_lossy(&output.stderr).trim()
                    ),
                ))
            } else {
                warn!(
                    container,
                    "container is not running — the data is already quiescent; capturing without pausing"
                );
                Ok(ContainerPause {
                    container: container.to_string(),
                    engaged: false,
                })
            }
        }
        _ => Err(VaultlineError::new(
            ErrorKind::Operational,
            format!(
                "docker pause failed for container \"{container}\" and its state could not be confirmed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ),
        )),
    }
}

/// The docker argv for a sidecar capture (pure so the image choice is
/// unit-testable): the volume is mounted READ-ONLY into a throwaway
/// container that copies it into a host staging directory (bind-mounted
/// into the container) — argv-only, no shell.
fn sidecar_argv(volume_name: &str, host_half: &str, image: &str) -> Vec<String> {
    vec![
        "run".to_string(),
        "--rm".to_string(),
        "-v".to_string(),
        format!("{volume_name}:/vaultline-src:ro"),
        "-v".to_string(),
        format!("{host_half}:/vaultline-out:rw"),
        image.to_string(),
        "cp".to_string(),
        "-a".to_string(),
        "/vaultline-src/.".to_string(),
        "/vaultline-out/".to_string(),
    ]
}

/// Sidecar capture (the second of ADR-V0-3's volume semantics): the
/// volume is mounted READ-ONLY into a throwaway container that copies it
/// into a host staging directory (bind-mounted into the container) —
/// argv-only, no shell. This is the semantics that works where the host
/// cannot reach the volume's mountpoint (Docker Desktop keeps volumes
/// inside its VM). The image is the volume's declared sidecar image (or
/// `alpine`); it is pulled on first use. The staging dir must stay alive
/// for the backup run.
pub fn stage_sidecar_capture(
    volume_name: &str,
    image: &str,
) -> Result<(tempfile::TempDir, PathBuf)> {
    let staging = tempfile::tempdir().map_err(|e| {
        VaultlineError::with_source(
            ErrorKind::Io,
            format!(
                "cannot create the staging directory for the sidecar capture of \"{volume_name}\""
            ),
            e,
        )
    })?;
    let target = staging.path().to_path_buf();
    // Forward slashes so the Windows path parses unambiguously as the
    // host half of the bind mount.
    let host_half = target.display().to_string().replace('\\', "/");
    info!(
        volume = volume_name,
        image, "capturing the volume through a read-only sidecar container"
    );
    let output = crate::process::Cmd::new("docker")
        .args(sidecar_argv(volume_name, &host_half, image))
        .output_or(|e| {
            VaultlineError::with_source(
                ErrorKind::Operational,
                format!("cannot run the sidecar container for volume \"{volume_name}\""),
                e,
            )
        })?;
    if !output.status.success() {
        return Err(VaultlineError::new(
            ErrorKind::Operational,
            format!(
                "the sidecar capture of volume \"{volume_name}\" failed: {} (the {image} image must be present or pullable)",
                String::from_utf8_lossy(&output.stderr)
                    .lines()
                    .rev()
                    .take(2)
                    .collect::<Vec<_>>()
                    .join(" | ")
            ),
        ));
    }
    Ok((staging, target))
}

/// A files source's exclude patterns, scoped to that source's own paths.
/// restic applies `--exclude` to the whole run, and one run captures the
/// files AND the database dumps — so `*.db` (meant for a live SQLite file
/// in the uploads) silently dropped the `<name>.db` dump too (audit H6).
/// A relative pattern becomes `<path>/**/<pattern>` for each source path
/// (restic's `**` also matches zero directories); an absolute pattern is
/// already anchored and kept as written.
pub fn scoped_excludes(paths: &[String], patterns: &[String]) -> Vec<String> {
    let absolute =
        |p: &str| p.starts_with('/') || p.starts_with('\\') || p.as_bytes().get(1) == Some(&b':');
    let mut scoped = Vec::new();
    for pattern in patterns {
        if absolute(pattern) {
            scoped.push(pattern.clone());
            continue;
        }
        let relative = pattern.trim_start_matches("**/");
        for path in paths {
            let base = path.trim_end_matches(['/', '\\']);
            scoped.push(format!("{base}/**/{relative}"));
        }
    }
    scoped
}

pub fn run_backup(args: BackupRunArgs) -> Result<()> {
    let app = config::load(&args.config)?;
    let views = policy_views(&app, args.policy.as_deref())?;
    // From the whole application: a view lacks other policies' databases.
    let secrets = crate::timer::secret_env_names(&app);

    let state_dir = state_dir()?;
    let lock = state_lock(&state_dir)?;
    if let [view] = views.as_slice() {
        let mut doc = None;
        let result = recorded_group(&lock, view, &secrets, &state_dir, args.json, &mut doc);
        if let (true, Some(doc)) = (args.json, doc) {
            crate::output::json(doc);
        }
        return result;
    }

    // One snapshot per policy group (D-4). A failed group does not stop
    // the others; the run is then partial.
    let mut snapshots = Vec::new();
    let mut failed = Vec::new();
    let mut first_error = None;
    for view in &views {
        let mut doc = None;
        let result = recorded_group(&lock, view, &secrets, &state_dir, args.json, &mut doc);
        snapshots.extend(doc);
        if let Err(e) = result {
            warn!(policy = view.policy, error = %e, "policy group failed");
            failed.push(serde_json::json!({
                "policy": view.policy,
                "category": e.category().as_str(),
                "message": e.to_string(),
            }));
            first_error.get_or_insert(e);
        }
    }
    if args.json {
        crate::output::json(serde_json::json!({ "snapshots": snapshots, "failed": failed }));
    }
    match first_error {
        None => Ok(()),
        Some(e) if snapshots.is_empty() => Err(e),
        Some(_) => Err(VaultlineError::categorized(
            ErrorKind::Operational,
            vaultline_core::error::Category::Partial,
            format!(
                "{} of {} policy group(s) did not complete: {}",
                failed.len(),
                views.len(),
                failed
                    .iter()
                    .map(|f| format!(
                        "{} ({})",
                        f["policy"].as_str().unwrap_or("?"),
                        f["message"].as_str().unwrap_or("?")
                    ))
                    .collect::<Vec<_>>()
                    .join("; ")
            ),
        )),
    }
}

/// The policy views a command runs over: every policy, or the one named
/// (an unknown name is a usage error).
pub fn policy_views(app: &Application, only: Option<&str>) -> Result<Vec<Application>> {
    app.policy_views(only).map_err(|message| {
        VaultlineError::categorized(
            ErrorKind::Usage,
            vaultline_core::error::Category::Usage,
            message,
        )
    })
}

/// [`backup_group`] as one recorded `backup` operation.
///
/// A run that failed for a transient reason before producing a snapshot
/// is retried up to the policy's `retry.attempts`, waiting `backoff`,
/// then twice that, and so on (D-5). Each attempt is its own operation.
fn recorded_group(
    lock: &vaultline_core::state::StateLock,
    app: &Application,
    secrets: &[String],
    state_dir: &Path,
    json: bool,
    doc: &mut Option<serde_json::Value>,
) -> Result<()> {
    let retry = app.execution.retry;
    let mut attempt = 1;
    loop {
        let result = attempt_group(lock, app, secrets, state_dir, json, doc, attempt);
        match &result {
            Err(e) if attempt < retry.attempts && doc.is_none() && is_transient(e.category()) => {
                let wait = std::time::Duration::from_secs(
                    retry
                        .backoff_secs
                        .saturating_mul(1 << (attempt - 1).min(16)),
                );
                warn!(
                    policy = app.policy,
                    attempt,
                    error = %e,
                    "transient failure: retrying in {}",
                    crate::process::human(wait)
                );
                crate::process::sleep(wait, "the wait before a retry")?;
                attempt += 1;
            }
            _ => return result,
        }
    }
}

/// The failures worth another attempt (D-5): never configuration,
/// credentials or a missing repository.
fn is_transient(category: vaultline_core::error::Category) -> bool {
    use vaultline_core::error::Category;
    matches!(
        category,
        Category::LockBusy | Category::StorageIo | Category::Network
    )
}

/// One attempt: pre hooks, the backup, post hooks.
fn attempt_group(
    lock: &vaultline_core::state::StateLock,
    app: &Application,
    secrets: &[String],
    state_dir: &Path,
    json: bool,
    doc: &mut Option<serde_json::Value>,
    attempt: u32,
) -> Result<()> {
    crate::history::recorded_attempt(
        lock,
        state_dir,
        app,
        "backup",
        Some(&app.policy),
        attempt,
        |finish, op| {
            let op = op.unwrap_or_default();
            let hooks = &app.execution.hooks;
            run_hooks(
                app,
                secrets,
                "pre",
                &hooks.pre,
                &[("VAULTLINE_OPERATION_ID", op)],
                finish,
            )?;
            let result = backup_group(app, state_dir, json, doc);
            if let Some(record) = doc.as_ref() {
                finish.snapshot_ids = record["id"]
                    .as_str()
                    .map(str::to_string)
                    .into_iter()
                    .collect();
                finish.level_reached = serde_json::from_value::<VerificationLevel>(
                    record["integrity"]["highest_verified_level"].clone(),
                )
                .ok()
                .map(VerificationLevel::to_number);
            }
            let outcome = crate::output::outcome_for(
                result.as_ref().err().map_or(0, VaultlineError::exit_code),
            );
            // A post hook never changes the backup's result (D-5).
            let _ = run_hooks(
                app,
                secrets,
                "post",
                &hooks.post,
                &[
                    ("VAULTLINE_OPERATION_ID", op),
                    ("VAULTLINE_OUTCOME", outcome),
                ],
                finish,
            );
            result
        },
    )
}

/// Run a policy's hooks for `phase` (D-5): argv only, no secret in the
/// environment, each with its own limit. Every hook's result and output
/// tail becomes a reason in the history. A failed `pre` hook with
/// `on_failure: abort` stops the backup; a failed `post` hook with
/// `abort` stops the hooks after it.
fn run_hooks(
    app: &Application,
    secrets: &[String],
    phase: &str,
    hooks: &[vaultline_core::model::Hook],
    env: &[(&str, &str)],
    finish: &mut vaultline_core::history::Finish,
) -> Result<()> {
    use vaultline_core::model::{DEFAULT_HOOK_TIMEOUT_SECS, OnFailure};
    for hook in hooks {
        let program = &hook.command[0];
        let mut cmd = crate::process::Cmd::new(program);
        cmd.args(&hook.command[1..])
            .without_env(secrets)
            .timeout(Some(std::time::Duration::from_secs(
                hook.timeout_secs.unwrap_or(DEFAULT_HOOK_TIMEOUT_SECS),
            )));
        for (key, value) in env {
            cmd.env(key, value);
        }
        let result = cmd.output_or(|e| {
            VaultlineError::with_source(
                ErrorKind::Operational,
                format!("cannot start the {phase} hook {program}"),
                e,
            )
        });
        let failure = match result {
            Ok(out) => {
                let tail = output_tail(&out);
                if out.status.success() {
                    finish
                        .reasons
                        .push(format!("{phase} hook {program}: ok{tail}"));
                    continue;
                }
                format!(
                    "{phase} hook {program} failed (exit {}){tail}",
                    out.status
                        .code()
                        .map_or_else(|| "by a signal".to_string(), |c| c.to_string())
                )
            }
            Err(e) if e.category() == vaultline_core::error::Category::Interrupted => {
                finish
                    .reasons
                    .push(format!("{phase} hook {program}: not run, interrupted"));
                return Err(e);
            }
            Err(e) => format!("{phase} hook {program} failed: {e}"),
        };
        warn!(policy = app.policy, "{failure}");
        finish.reasons.push(failure.clone());
        if hook.on_failure == OnFailure::Abort {
            return Err(VaultlineError::categorized(
                ErrorKind::Operational,
                vaultline_core::error::Category::HookFailed,
                if phase == "pre" {
                    format!("{failure}; the backup did not run (on_failure: abort)")
                } else {
                    failure
                },
            ));
        }
    }
    Ok(())
}

/// `: <last lines of stderr, else stdout>` for a hook's reason.
fn output_tail(out: &std::process::Output) -> String {
    let text = if out.stderr.is_empty() {
        &out.stdout
    } else {
        &out.stderr
    };
    let text = String::from_utf8_lossy(text);
    let lines: Vec<&str> = text.lines().rev().take(3).collect();
    if lines.is_empty() {
        String::new()
    } else {
        format!(
            ": {}",
            lines.into_iter().rev().collect::<Vec<_>>().join(" | ")
        )
    }
}

/// Back up one policy group into one snapshot. `doc` receives the JSON
/// record once a snapshot is recorded, even when the result is an error
/// (an incomplete backup is still a snapshot).
fn backup_group(
    app: &Application,
    state_dir: &Path,
    json: bool,
    doc: &mut Option<serde_json::Value>,
) -> Result<()> {
    let restic = Restic::locate()?;
    let password = resolve_password(app)?;
    let repo = repo_url(app)?;
    let extra_envs = storage_envs(app)?;
    let storage_opts = restic_storage_opts(app)?;
    // The id is fixed before capture: the in-snapshot manifest and the
    // `vl-id` tag carry it (DECISIONS §2).
    let started_at = Utc::now();
    let snapshot_id = format!(
        "{}-{}-{:08x}",
        app.name,
        started_at.timestamp(),
        started_at.timestamp_subsec_nanos()
    );

    // Capture plan: walk the declared sources, stage what needs staging,
    // and record the manifest exactly.
    let mut backup_paths: Vec<PathBuf> = Vec::new();
    let mut excludes: Vec<String> = Vec::new();
    let mut manifest_entries: Vec<SourceManifestEntry> = Vec::new();
    let mut reconstructs: Vec<String> = Vec::new();
    // Keep staging dirs alive until the backup finishes.
    let mut _staging: Vec<TempDir> = Vec::new();

    for source in &app.sources {
        match &source.kind {
            SourceKind::Files(files) => {
                if let Some(quiesce) = &files.quiesce {
                    run_quiesce(&source.name, quiesce)?;
                }
                for path in &files.paths {
                    backup_paths.push(PathBuf::from(path));
                }
                excludes.extend(scoped_excludes(&files.paths, &files.excludes));
                manifest_entries.push(SourceManifestEntry {
                    name: source.name.clone(),
                    kind: "files".to_string(),
                    path: None,
                });
                reconstructs.push(source.name.clone());
            }
            SourceKind::Git(git) => {
                match git.capture {
                    vaultline_core::model::GitCapture::Mirror => {
                        let (staging, target) = stage_git_mirror(&source.name, &git.remote)?;
                        backup_paths.push(target);
                        _staging.push(staging);
                        manifest_entries.push(SourceManifestEntry {
                            name: source.name.clone(),
                            kind: "git-mirror".to_string(),
                            path: None,
                        });
                        reconstructs.push(source.name.clone());
                    }
                    vaultline_core::model::GitCapture::Reference => {
                        // Recorded, not cloned: the remote + reference are in
                        // the definition; restore re-fetches them.
                        manifest_entries.push(SourceManifestEntry {
                            name: source.name.clone(),
                            kind: "git-reference".to_string(),
                            path: None,
                        });
                        reconstructs.push(source.name.clone());
                    }
                }
            }
            SourceKind::ConfigRef(config_ref) => {
                // The redaction contract: config references are recorded as
                // pointers, never copied into the backup.
                manifest_entries.push(SourceManifestEntry {
                    name: source.name.clone(),
                    kind: "config_ref".to_string(),
                    path: None,
                });
                let note = config_ref
                    .note
                    .clone()
                    .unwrap_or_else(|| "recorded, not captured".to_string());
                info!(
                    source = source.name,
                    path = config_ref.path,
                    note,
                    "config reference recorded, not captured"
                );
            }
        }
    }

    // Databases: capture each through its engine's consistency mechanism
    // into a staging dump, then let the dumps enter this same backup run
    // (one engine snapshot covers files + dumps — ADR-V0-3).
    let mut database_metadata: Vec<vaultline_core::model::DatabaseSnapshotMeta> = Vec::new();
    let mut _dump_staging: Vec<tempfile::TempDir> = Vec::new();
    for db in &app.databases {
        let capture = crate::database::capture_database(db)?;
        backup_paths.push(capture.dump_path);
        database_metadata.push(capture.meta);
        _dump_staging.push(capture.staging);
        reconstructs.push(db.name.clone());
    }

    // Volumes: all three capture semantics are executable now. Direct
    // resolves to a path (host path or docker volume mountpoint) and
    // joins the backup run; sidecar copies the volume out through a
    // read-only sidecar container into a staging dir (the semantics for
    // hosts that cannot reach docker mountpoints — Desktop VMs);
    // pause-first pauses the declared writer container around a direct
    // capture and ALWAYS unpauses (the guard's drop does it even on
    // error paths). Each entry records WHERE the bytes were captured —
    // restores locate the content through the record, never through the
    // restore host's own resolution.
    let mut pause_guards: Vec<ContainerPause> = Vec::new();
    // Paths docker reported as mountpoints — the pre-flight below
    // phrases their absence as the Desktop-VM signature, not a vanished
    // source.
    let mut docker_resolved: Vec<PathBuf> = Vec::new();
    for volume in &app.volumes {
        match volume.capture {
            CaptureSemantics::Direct => {
                let resolved = resolve_volume_path(&volume.name)?;
                backup_paths.push(resolved.path.clone());
                if resolved.from_docker {
                    docker_resolved.push(resolved.path.clone());
                }
                manifest_entries.push(SourceManifestEntry {
                    name: volume.name.clone(),
                    kind: "volume-direct".to_string(),
                    path: Some(resolved.path.display().to_string()),
                });
                reconstructs.push(volume.name.clone());
            }
            CaptureSemantics::PauseFirst => {
                let container = volume
                    .container
                    .as_deref()
                    .expect("validated: pause-first capture requires the writer container");
                pause_guards.push(pause_container(container)?);
                let resolved = resolve_volume_path(&volume.name)?;
                backup_paths.push(resolved.path.clone());
                if resolved.from_docker {
                    docker_resolved.push(resolved.path.clone());
                }
                manifest_entries.push(SourceManifestEntry {
                    name: volume.name.clone(),
                    kind: "volume-pause-first".to_string(),
                    path: Some(resolved.path.display().to_string()),
                });
                reconstructs.push(volume.name.clone());
            }
            CaptureSemantics::Sidecar => {
                let image = volume.sidecar_image.as_deref().unwrap_or("alpine");
                let (staging, target) = stage_sidecar_capture(&volume.name, image)?;
                backup_paths.push(target.clone());
                _staging.push(staging);
                manifest_entries.push(SourceManifestEntry {
                    name: volume.name.clone(),
                    kind: "volume-sidecar".to_string(),
                    path: Some(target.display().to_string()),
                });
                reconstructs.push(volume.name.clone());
            }
        }
    }

    // The vanished-source defense (ADR-007): restic SKIPS missing paths
    // silently ("does not exist, skipping" — verified empirically,
    // 2026-09-07), which would produce a silently-incomplete snapshot.
    // Every declared capture path is existence-checked first: a vanished
    // source aborts the backup naming the path.
    for path in &backup_paths {
        if !path.exists() {
            if docker_resolved.contains(path) {
                return Err(VaultlineError::new(
                    ErrorKind::Operational,
                    format!(
                        "the docker-reported mountpoint {} is not reachable from this host (Docker Desktop keeps volumes inside its VM; on native hosts the docker-data directory may not be traversable by this user) — declare the volume with capture = \"sidecar\" instead",
                        path.display()
                    ),
                ));
            }
            return Err(VaultlineError::new(
                ErrorKind::Operational,
                format!(
                    "source path {} does not exist (it vanished or the definition points nowhere) — the backup is aborted rather than recording an incomplete snapshot",
                    path.display()
                ),
            ));
        }
    }

    // Load the state BEFORE restic writes anything: a state file that is
    // corrupt or from a newer Vaultline fails here, not after the engine
    // has made a snapshot nothing would record.
    let state_path = state_dir.join("state.json");
    let known: std::collections::HashSet<String> = State::load(&state_path)?
        .applications
        .get(&app.name)
        .map(|a| a.snapshots.iter().map(|s| s.id.clone()).collect())
        .unwrap_or_default();

    // The repository-recoverable manifest, staged into this snapshot.
    let source_manifest = SourceManifest {
        entries: manifest_entries,
    };
    let configuration_metadata = ConfigMetadata {
        // Every declared capture semantics is executable now — the
        // declared-but-not-captured era is over (Phase 8).
        note: "full capture declared — every declared source, database, and volume captured"
            .to_string(),
    };
    let restore_metadata = RestoreMetadata { reconstructs };
    let manifest = RepositoryManifest {
        schema: MANIFEST_SCHEMA.to_string(),
        vaultline_version: env!("CARGO_PKG_VERSION").to_string(),
        id: snapshot_id.clone(),
        application: app.name.clone(),
        policy: app.policy.clone(),
        started_at,
        source_manifest: source_manifest.clone(),
        database_metadata: database_metadata.clone(),
        configuration_metadata: configuration_metadata.clone(),
        restore_metadata: restore_metadata.clone(),
    };
    let manifest_bytes = manifest.to_bytes();
    let manifest_stage = stage_manifest(state_dir, &app.name, &app.policy, &manifest_bytes)?;
    let manifest_snapshot_path = crate::restore::snapshot_path_of(
        &manifest_stage
            .path()
            .join(MANIFEST_RELATIVE_PATH)
            .display()
            .to_string(),
    );
    backup_paths.push(manifest_stage.path().to_path_buf());
    let tags = snapshot_tags(
        &app.name,
        &snapshot_id,
        &app.policy,
        &manifest_snapshot_path,
    );

    let started = Instant::now();
    restic.init_if_needed(&repo, &password, &extra_envs, &storage_opts)?;
    // A snapshot an interrupted run left in the repository but not in
    // state is adopted now (cheap path only: tag + dump, no tree walk).
    match crate::rebuild::discover(
        &restic,
        &app.name,
        &repo,
        &password,
        &extra_envs,
        &storage_opts,
        &known,
        false,
    ) {
        Ok(found) if !found.recovered.is_empty() => {
            info!(
                adopted = found.recovered.len(),
                "recording snapshot(s) an interrupted run left unrecorded"
            );
            let mut state = State::load(&state_path)?;
            crate::rebuild::adopt(&mut state, &app.name, found.recovered);
            state.save(&state_path)?;
        }
        Ok(_) => {}
        Err(e) => warn!(error = %e, "cannot check the repository for unrecorded snapshots"),
    }
    let path_refs: Vec<&Path> = backup_paths.iter().map(|p| p.as_path()).collect();
    let summary = restic.backup(
        &repo,
        &password,
        &path_refs,
        &excludes,
        &tags,
        &extra_envs,
        &storage_opts,
        app.execution
            .timeout_secs
            .map(std::time::Duration::from_secs),
    )?;
    let duration_ms = started.elapsed().as_millis() as u64;

    // Read-back: the manifest must come out of the snapshot byte for byte,
    // or `state rebuild` could not recover this snapshot.
    let manifest_problem = match restic.dump(
        &summary.snapshot_id,
        &manifest_snapshot_path,
        &repo,
        &password,
        &extra_envs,
        &storage_opts,
    ) {
        Ok(read) if read == manifest_bytes => None,
        Ok(_) => Some("the manifest read back differs from the one written".to_string()),
        Err(e) => Some(format!("the manifest cannot be read back: {e}")),
    };
    drop(manifest_stage);

    // The verification policy: L2 (repository integrity) runs inline when
    // the policy demands it. Higher levels are the verification phase's job.
    let mut engine_verified = false;
    let mut highest_level = VerificationLevel::L1;
    if app.verification.level >= VerificationLevel::L2 {
        match restic.check(&repo, &password, &extra_envs, &storage_opts) {
            Ok(()) => {
                engine_verified = true;
                highest_level = VerificationLevel::L2;
                info!("repository integrity check passed (L2)");
            }
            Err(e) => {
                warn!(error = %e, "repository integrity check FAILED — the snapshot is recorded at L1, not L2")
            }
        }
    }

    let now = Utc::now();
    let snapshot = BackupSnapshot {
        id: snapshot_id,
        application: app.name.clone(),
        timestamp: now,
        source_manifest,
        database_metadata,
        configuration_metadata,
        engine_snapshot: EngineSnapshotRef {
            engine: "restic".to_string(),
            snapshot_id: summary.snapshot_id.clone(),
        },
        integrity: IntegrityInfo {
            engine_verified,
            highest_verified_level: highest_level,
            verified_at: engine_verified.then_some(now),
        },
        restore_metadata,
        incomplete: summary.unreadable.clone(),
        completeness_unknown: false,
        policy: app.policy.clone(),
    };

    let mut state = State::load(&state_path)?;
    state.record_snapshot(&app.name, snapshot.clone());
    state.save(&state_path)?;

    metrics::emit_u64("backups_run", 1);
    metrics::emit_u64("backup_duration_ms", duration_ms);
    metrics::emit_u64(
        "verification_level_reached",
        highest_level.to_number() as u64,
    );
    metrics::emit_u64("backup_files_new", summary.files_new);
    metrics::emit_u64("backup_bytes_processed", summary.total_bytes_processed);

    let verdict = if snapshot.incomplete.is_empty() {
        "backup complete"
    } else {
        "backup INCOMPLETE"
    };
    let mut record = serde_json::to_value(&snapshot).expect("snapshot serializes");
    record["manifest"] = serde_json::json!({
        "path": manifest_snapshot_path,
        "verified": manifest_problem.is_none(),
    });
    *doc = Some(record);
    if !json {
        let policy = if snapshot.policy == vaultline_core::model::DEFAULT_POLICY {
            String::new()
        } else {
            format!("policy {}, ", snapshot.policy)
        };
        println!(
            "{verdict}: {} ({policy}engine snapshot {}, verification L{}, {} files, {} bytes)",
            snapshot.id,
            snapshot.engine_snapshot.snapshot_id,
            highest_level.to_number(),
            summary.files_new,
            summary.total_bytes_processed
        );
    }
    if !snapshot.incomplete.is_empty() {
        metrics::emit_u64("backup_unreadable_items", snapshot.incomplete.len() as u64);
        // Recorded (it is a real snapshot holding everything else), but
        // never reported as success: the exit code says so.
        return Err(VaultlineError::categorized(
            ErrorKind::Operational,
            vaultline_core::error::Category::Partial,
            format!(
                "the backup is INCOMPLETE: snapshot {} was recorded, but {} source item(s) could not be read (first: {}). Fix the access problem and back up again",
                snapshot.id,
                snapshot.incomplete.len(),
                snapshot.incomplete[0]
            ),
        ));
    }
    if let Some(problem) = manifest_problem {
        return Err(VaultlineError::categorized(
            ErrorKind::Operational,
            vaultline_core::error::Category::ManifestUnverified,
            format!(
                "snapshot {} was recorded, but it is not self-describing: {problem}. It restores through this host's state; `vaultline state rebuild` on another host may not recover it",
                snapshot.id
            ),
        ));
    }
    Ok(())
}

/// Write the manifest into a fresh staging directory that joins the
/// backup paths (kept alive by the caller until restic finishes).
/// The manifest's staging directory, removed when the run ends.
struct ManifestStage(PathBuf);

impl ManifestStage {
    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for ManifestStage {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Stage the manifest at the same path on every run of this application
/// and policy (inside the owner-only state directory, which the state lock
/// guards), so the backup's path set is stable and restic finds the
/// previous snapshot as its parent instead of re-reading every file.
fn stage_manifest(
    state_dir: &Path,
    app: &str,
    policy: &str,
    bytes: &[u8],
) -> Result<ManifestStage> {
    let io = |e: std::io::Error| {
        VaultlineError::with_source(ErrorKind::Io, "cannot stage the snapshot manifest", e)
    };
    let stage = ManifestStage(state_dir.join("manifest-stage").join(app).join(policy));
    // A run that was killed leaves its stage behind: start empty.
    match std::fs::remove_dir_all(stage.path()) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(io(e)),
        _ => {}
    }
    let path = stage.path().join(MANIFEST_RELATIVE_PATH);
    vaultline_core::state::create_owner_only_dir(path.parent().expect("has a parent"))
        .map_err(io)?;
    std::fs::write(&path, bytes).map_err(io)?;
    Ok(stage)
}

pub fn run_list(args: BackupListArgs) -> Result<()> {
    let app = config::load(&args.config)?;
    let state = State::load(&state_dir()?.join("state.json"))?;
    let snapshots = state
        .applications
        .get(&app.name)
        .map(|s| s.snapshots.as_slice())
        .unwrap_or(&[]);

    if args.json {
        crate::output::json(serde_json::json!({ "snapshots": snapshots }));
        return Ok(());
    }

    if snapshots.is_empty() {
        println!("no snapshots recorded for {}", app.name);
        return Ok(());
    }
    for snapshot in snapshots {
        println!(
            "{}\t{}\tL{}\treconstructs: {}",
            snapshot.id,
            snapshot.timestamp.to_rfc3339(),
            snapshot.integrity.highest_verified_level.to_number(),
            snapshot.restore_metadata.reconstructs.join(", "),
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use vaultline_core::model::{StorageKind, StorageTarget};

    #[test]
    fn excludes_are_scoped_to_their_own_source_paths() {
        let paths = vec!["/srv/app/uploads/".to_string(), "C:/data".to_string()];
        let patterns = vec![
            "*.db".to_string(),
            "**/*.tmp".to_string(),
            "/var/cache/x".to_string(),
        ];
        assert_eq!(
            scoped_excludes(&paths, &patterns),
            vec![
                "/srv/app/uploads/**/*.db",
                "C:/data/**/*.db",
                "/srv/app/uploads/**/*.tmp",
                "C:/data/**/*.tmp",
                "/var/cache/x",
            ]
        );
    }

    fn app_with(storage: StorageTarget) -> Application {
        Application {
            name: "thornwa".to_string(),
            description: None,
            schedule: None,
            sources: Vec::new(),
            databases: Vec::new(),
            volumes: Vec::new(),
            storage,
            retention: vaultline_core::model::RetentionPolicy {
                keep_last: 7,
                keep_daily: 0,
                keep_weekly: 0,
                keep_monthly: 0,
                keep_yearly: 0,
            },
            verification: vaultline_core::model::VerificationPolicy {
                level: VerificationLevel::L1,
                schedule: None,
                app_checks: Vec::new(),
            },
            rehearsal: None,
            policy: "default".to_string(),
            policies: Vec::new(),
            component_policies: Default::default(),
            execution: Default::default(),
            restore: vaultline_core::model::RestoreProcedure {
                steps: Vec::new(),
                path_map: Vec::new(),
            },
        }
    }

    #[test]
    fn local_repo_url_is_path_plus_repository() {
        let app = app_with(StorageTarget {
            kind: StorageKind::Local {
                path: "/var/backups".to_string(),
            },
            repository: None,
            password: vaultline_core::model::Secret::Env("PW".to_string()),
        });
        assert_eq!(repo_url(&app).expect("url"), "/var/backups/thornwa");
    }

    #[test]
    fn local_repo_url_honors_repository_name_and_trailing_slash() {
        let app = app_with(StorageTarget {
            kind: StorageKind::Local {
                path: "/var/backups/".to_string(),
            },
            repository: Some("repo-a".to_string()),
            password: vaultline_core::model::Secret::Env("PW".to_string()),
        });
        assert_eq!(repo_url(&app).expect("url"), "/var/backups/repo-a");
    }

    #[test]
    fn s3_repo_url_is_a_restic_s3_url() {
        let app = app_with(StorageTarget {
            kind: StorageKind::S3Compatible {
                endpoint: "https://s3.example.com".to_string(),
                bucket: "backups".to_string(),
                region: None,
                access_key: vaultline_core::model::Secret::Env("AK".to_string()),
                secret_key: vaultline_core::model::Secret::Env("SK".to_string()),
            },
            repository: Some("repo-a".to_string()),
            password: vaultline_core::model::Secret::Env("PW".to_string()),
        });
        assert_eq!(
            repo_url(&app).expect("url"),
            "s3:https://s3.example.com/backups/repo-a"
        );
    }

    #[test]
    fn sftp_repo_url_includes_user_host_port_path() {
        let app = app_with(StorageTarget {
            kind: StorageKind::Sftp {
                host: "backup.example.com".to_string(),
                port: 2222,
                user: "backup".to_string(),
                path: "/srv/backups".to_string(),
                key_file: None,
                known_hosts: None,
            },
            repository: None,
            password: vaultline_core::model::Secret::Env("PW".to_string()),
        });
        assert_eq!(
            repo_url(&app).expect("url"),
            // The URI form: the bare sftp: form would swallow the port
            // into the directory (restic's parser — recorded).
            "sftp://backup@backup.example.com:2222//srv/backups/thornwa"
        );
    }

    /// The tail every sftp target carries since ADR-011: a connect timeout
    /// and keepalives (a silent peer fails in ~1 minute).
    const SFTP_TIMEOUTS: &str =
        "-o ConnectTimeout=30 -o ServerAliveInterval=15 -o ServerAliveCountMax=4";

    #[test]
    fn sftp_agent_path_gets_timeouts_only() {
        let app = app_with(StorageTarget {
            kind: StorageKind::Sftp {
                host: "backup.example.com".to_string(),
                port: 2222,
                user: "backup".to_string(),
                path: "/srv/backups".to_string(),
                key_file: None,
                known_hosts: None,
            },
            repository: None,
            password: vaultline_core::model::Secret::Env("PW".to_string()),
        });
        // No BatchMode, key, or known-hosts override: the agent /
        // ~/.ssh/config path is otherwise unchanged (an interactive run may
        // still prompt for a key passphrase).
        assert_eq!(
            restic_storage_opts(&app).expect("opts"),
            vec!["-o".to_string(), format!("sftp.args={SFTP_TIMEOUTS}")]
        );
    }

    #[test]
    fn sftp_opts_quote_the_key_and_hosts_file_argv_safely() {
        let app = app_with(StorageTarget {
            kind: StorageKind::Sftp {
                host: "backup.example.com".to_string(),
                port: 2222,
                user: "backup".to_string(),
                path: "/srv/backups".to_string(),
                key_file: Some("/home/me/key".to_string()),
                known_hosts: Some("/home/me/known hosts".to_string()),
            },
            repository: None,
            password: vaultline_core::model::Secret::Env("PW".to_string()),
        });
        assert_eq!(
            restic_storage_opts(&app).expect("opts"),
            // The single restic argv pair: the tokens extend the native
            // ssh invocation restic builds. The tokenizer's quotes are
            // separators, not concatenators (the shim-probed subtlety),
            // so the option carrying the path is quoted WHOLE; the key
            // path is its own token after -i. No shell executes
            // anywhere; BatchMode turns prompts into clean failures; a
            // declared known_hosts is authoritative (ADR-011).
            vec![
                "-o".to_string(),
                format!(
                    "sftp.args=-o BatchMode=yes -i '/home/me/key' -o 'UserKnownHostsFile=/home/me/known hosts' -o StrictHostKeyChecking=yes {SFTP_TIMEOUTS}"
                ),
            ]
        );
    }

    #[test]
    fn sftp_opts_cover_each_field_independently() {
        let app = app_with(StorageTarget {
            kind: StorageKind::Sftp {
                host: "backup.example.com".to_string(),
                port: 22,
                user: "backup".to_string(),
                path: "/srv/backups".to_string(),
                key_file: Some("/home/me/key".to_string()),
                known_hosts: None,
            },
            repository: None,
            password: vaultline_core::model::Secret::Env("PW".to_string()),
        });
        // key_file alone: no StrictHostKeyChecking override — the user's
        // ssh configuration still governs host keys.
        assert_eq!(
            restic_storage_opts(&app).expect("opts"),
            vec![
                "-o".to_string(),
                format!("sftp.args=-o BatchMode=yes -i '/home/me/key' {SFTP_TIMEOUTS}")
            ]
        );
        let app = app_with(StorageTarget {
            kind: StorageKind::Sftp {
                host: "backup.example.com".to_string(),
                port: 22,
                user: "backup".to_string(),
                path: "/srv/backups".to_string(),
                key_file: None,
                known_hosts: Some("/home/me/known_hosts".to_string()),
            },
            repository: None,
            password: vaultline_core::model::Secret::Env("PW".to_string()),
        });
        assert_eq!(
            restic_storage_opts(&app).expect("opts"),
            vec![
                "-o".to_string(),
                format!(
                    "sftp.args=-o BatchMode=yes -o 'UserKnownHostsFile=/home/me/known_hosts' -o StrictHostKeyChecking=yes {SFTP_TIMEOUTS}"
                )
            ]
        );
    }

    fn ftp_app(tls: FtpTls) -> Application {
        app_with(StorageTarget {
            kind: StorageKind::Ftp {
                host: "ftp.example.com".to_string(),
                port: 21,
                user: "user@host,x".to_string(),
                ftp_password: vaultline_core::model::Secret::Env("FTP_PW".to_string()),
                path: "/backups/".to_string(),
                tls,
            },
            repository: Some("repo-a".to_string()),
            password: vaultline_core::model::Secret::Env("PW".to_string()),
        })
    }

    /// The ftp repository is an on-the-fly rclone remote with every
    /// non-secret setting in the connection string (ADR-011: it outranks
    /// stray RCLONE_FTP_* variables); certificate checks are pinned on;
    /// the password is never part of it.
    #[test]
    fn ftp_repo_url_pins_every_setting_in_the_connection_string() {
        assert_eq!(
            repo_url(&ftp_app(FtpTls::Explicit)).expect("url"),
            "rclone::ftp,host=\"ftp.example.com\",port=21,user=\"user@host,x\",tls=false,explicit_tls=true,no_check_certificate=false:/backups/repo-a"
        );
        assert_eq!(
            repo_url(&ftp_app(FtpTls::Implicit)).expect("url"),
            "rclone::ftp,host=\"ftp.example.com\",port=21,user=\"user@host,x\",tls=true,explicit_tls=false,no_check_certificate=false:/backups/repo-a"
        );
        assert_eq!(
            repo_url(&ftp_app(FtpTls::None)).expect("url"),
            "rclone::ftp,host=\"ftp.example.com\",port=21,user=\"user@host,x\",tls=false,explicit_tls=false,no_check_certificate=false:/backups/repo-a"
        );
    }

    /// A missing FTP password variable is a named configuration error that
    /// names the VARIABLE, never a value.
    #[test]
    fn ftp_missing_password_variable_is_named() {
        let mut app = ftp_app(FtpTls::Explicit);
        if let StorageKind::Ftp { ftp_password, .. } = &mut app.storage.kind {
            *ftp_password = vaultline_core::model::Secret::Env(
                "VAULTLINE_TEST_SURELY_UNSET_FTP_PW".to_string(),
            );
        }
        let err = storage_envs(&app).expect_err("unset variable");
        // 3.0 contract (DECISIONS §4): a missing secret is `credentials`, exit 6.
        assert_eq!(err.exit_code(), 6);
        assert!(
            err.to_string()
                .contains("VAULTLINE_TEST_SURELY_UNSET_FTP_PW"),
            "{err}"
        );
    }

    #[test]
    fn rclone_program_is_quoted_so_windows_paths_survive_restic_splitting() {
        assert_eq!(
            rclone_program_opt(Path::new(r"C:\Program Files\rclone\rclone.exe")).expect("opt"),
            r"rclone.program='C:\Program Files\rclone\rclone.exe'"
        );
        assert_eq!(
            rclone_program_opt(Path::new("rclone")).expect("opt"),
            "rclone.program='rclone'"
        );
        let err = rclone_program_opt(Path::new("/opt/it's/rclone")).expect_err("quote refused");
        assert!(err.to_string().contains("single quote"), "{err}");
    }

    #[test]
    fn local_and_s3_need_no_restic_options() {
        let app = app_with(StorageTarget {
            kind: StorageKind::Local {
                path: "/var/backups".to_string(),
            },
            repository: None,
            password: vaultline_core::model::Secret::Env("PW".to_string()),
        });
        assert!(restic_storage_opts(&app).expect("opts").is_empty());
    }

    #[test]
    fn sftp_missing_key_file_is_a_named_configuration_error() {
        let app = app_with(StorageTarget {
            kind: StorageKind::Sftp {
                host: "backup.example.com".to_string(),
                port: 22,
                user: "backup".to_string(),
                path: "/srv/backups".to_string(),
                key_file: Some("/definitely/not/a/real/key".to_string()),
                known_hosts: None,
            },
            repository: None,
            password: vaultline_core::model::Secret::Env("PW".to_string()),
        });
        let err = storage_envs(&app).expect_err("missing file");
        assert!(err.to_string().contains("key_file"));
        assert_eq!(err.exit_code(), 2);
    }

    #[test]
    fn git_errors_never_carry_url_credentials() {
        let stderr = "Cloning into bare repository '/tmp/x'...\nfatal: repository 'https://oauth2:ghp_SECRET@github.com/o/r.git/' not found\n";
        let redacted = redact_url_credentials(stderr);
        assert!(!redacted.contains("ghp_SECRET"), "{redacted}");
        assert!(
            redacted.contains("'https://***@github.com/o/r.git/'"),
            "{redacted}"
        );
        // URLs without credentials and plain text are unchanged.
        let plain = "fatal: unable to access 'https://github.com/o/r.git/': 403";
        assert_eq!(redact_url_credentials(plain), plain);
        assert_eq!(
            redact_url_credentials("a ssh://git@host/x b https://u:p@h"),
            "a ssh://***@host/x b https://***@h"
        );
    }

    #[test]
    fn sidecar_argv_uses_the_declared_image_and_defaults_to_alpine() {
        let args = sidecar_argv("data", "/tmp/stage", "alpine:3.20");
        assert_eq!(args[0], "run");
        assert_eq!(args[1], "--rm");
        assert_eq!(args[2], "-v");
        assert_eq!(args[3], "data:/vaultline-src:ro");
        assert_eq!(args[4], "-v");
        assert_eq!(args[5], "/tmp/stage:/vaultline-out:rw");
        assert_eq!(args[6], "alpine:3.20", "the declared image is used");
        assert_eq!(args[7], "cp");
        assert_eq!(args[8], "-a");
        assert_eq!(args[9], "/vaultline-src/.");
        assert_eq!(args[10], "/vaultline-out/");
    }

    #[test]
    fn missing_password_env_names_the_variable() {
        let app = app_with(StorageTarget {
            kind: StorageKind::Local {
                path: "/tmp/x".to_string(),
            },
            repository: None,
            password: vaultline_core::model::Secret::Env("RESTIC_PASSWORD_THORNWA".to_string()),
        });
        let err = resolve_password(&app).expect_err("unset");
        assert!(err.to_string().contains("RESTIC_PASSWORD_THORNWA"));
        // 3.0 contract (DECISIONS §4): a missing secret is `credentials`, exit 6.
        assert_eq!(err.exit_code(), 6);
    }
}
