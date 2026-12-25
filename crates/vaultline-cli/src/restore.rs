//! The restore command (ADR-V0-3: restore is first-class). Executes the
//! definition's ordered restore procedure against a recorded snapshot,
//! sandbox-then-promote:
//!
//! 1. the whole snapshot is restored by restic into a scratch area under
//!    the target (`<target>/.vaultline/<id>/`),
//! 2. the procedure's steps then promote content into their declared
//!    destinations — files copied (never overwriting), databases restored
//!    through their engine's restore tool, volumes copied, health checks
//!    polled.
//!
//! Safety by default: `--preview` plans without writing; the restore
//! computes the same plan ([`crate::promote`]) and refuses while any
//! destination file already exists, unless `--overwrite` (with `--yes`)
//! says otherwise; the default target is `./vaultline-restore`, never the
//! live paths unless the procedure declares them.

use std::collections::HashSet;
use std::io::Read;
use std::io::Write as IoWrite;
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::Serialize;
use tempfile::TempDir;
use tracing::{info, warn};

use vaultline_core::config;
use vaultline_core::error::{ErrorKind, Result, VaultlineError};
use vaultline_core::history::Finish;
use vaultline_core::model::{
    Application, BackupSnapshot, Database, DatabaseConnection, DatabaseType, RestoreStep,
    SourceKind,
};
use vaultline_core::state::State;

use crate::promote::{self, Action, Change, Overwrite, Unit};

use crate::backup::{repo_url, resolve_password, restic_storage_opts, storage_envs};
use crate::engine::Restic;
use crate::metrics;

#[derive(clap::Args)]
pub struct RestoreArgs {
    /// The configuration file (one application per file).
    #[arg(long, default_value = "vaultline.yml")]
    pub config: PathBuf,

    /// The snapshot: full id, unique prefix, or "latest".
    pub snapshot: String,

    /// Raw recovery (the disaster path, docs/disaster-recovery.md):
    /// restore the ENGINE snapshot directly into the target — no state
    /// file, no restore procedure. The full procedure needs the state
    /// record (back up the state directory). Selects `latest` or a
    /// full/short engine snapshot id.
    #[arg(long)]
    pub from_engine: bool,

    /// The restore destination root (default: ./vaultline-restore).
    /// Restored data is staged under `<target>/.vaultline/<id>/` and then
    /// promoted into the procedure's declared destinations.
    #[arg(long, default_value = "vaultline-restore")]
    pub target: PathBuf,

    /// Preview only: print the plan (what each step will create,
    /// overwrite, skip or refuse at its destination) and write nothing.
    /// `--dry-run` is the 2.x name.
    #[arg(long, visible_alias = "dry-run")]
    pub preview: bool,

    /// A destination file that already exists: `never` refuses the
    /// restore (the default), `if-newer` replaces it when the snapshot's
    /// copy is newer, `always` replaces it. Database files are never
    /// overwritten.
    #[arg(long, value_enum, default_value_t = Overwrite::Never)]
    pub overwrite: Overwrite,

    /// Confirm the overwrites the plan shows (required when there are any).
    #[arg(long)]
    pub yes: bool,

    /// Run only the restore steps for this source, volume or database.
    #[arg(long)]
    pub source: Option<String>,

    /// With --source: only this path inside the source (relative to it;
    /// repeatable).
    #[arg(long, value_parser = promote::parse_include)]
    pub include: Vec<String>,

    /// After restoring, run the definition's checks: SQLite databases get
    /// integrity_check + row counts, health endpoints are polled (they
    /// are part of the procedure).
    #[arg(long)]
    pub verify: bool,

    /// Machine-readable output on stdout.
    #[arg(long)]
    pub json: bool,

    /// Cross-platform path mapping, `from=to` (repeatable): declared
    /// production path prefixes translated to this host's layout.
    /// Entries merge after the configuration's own path_map; the
    /// longest matching prefix wins and later entries break ties, so
    /// these override the configuration.
    #[arg(long = "path-map", value_parser = parse_path_map)]
    pub path_map: Vec<(String, String)>,

    /// The policy whose snapshot `latest` means. Required for `latest`
    /// when the configuration declares more than one policy.
    #[arg(long)]
    pub policy: Option<String>,
}

/// Parse one `from=to` path-map entry (neither half may be empty).
fn parse_path_map(s: &str) -> std::result::Result<(String, String), String> {
    let (from, to) = s
        .split_once('=')
        .ok_or_else(|| "expected FROM=TO".to_string())?;
    if from.is_empty() || to.is_empty() {
        return Err("expected FROM=TO (neither half may be empty)".to_string());
    }
    Ok((from.to_string(), to.to_string()))
}

/// Apply the cross-platform path map to a live-restore target. The
/// longest matching prefix wins; ties go to the LATER entry (CLI entries
/// come last, so they override the configuration on ties). A prefix
/// matches whole path components only: `/srv/app` maps `/srv/app` and
/// `/srv/app/x`, never `/srv/application` (audit M10). The rehearsal
/// mirrors never pass through here — they represent the production
/// layout, not this host's.
pub fn apply_path_map(target: &str, map: &[(String, String)]) -> String {
    let at_boundary = |from: &str| {
        target.len() == from.len()
            || from.ends_with(['/', '\\'])
            || target[from.len()..].starts_with(['/', '\\'])
    };
    let mut best: Option<(usize, &str)> = None;
    for (from, to) in map {
        if target.starts_with(from.as_str())
            && at_boundary(from)
            && best.is_none_or(|(len, _)| from.len() >= len)
        {
            best = Some((from.len(), to.as_str()));
        }
    }
    match best {
        Some((len, to)) => format!("{to}{}", &target[len..]),
        None => target.to_string(),
    }
}

#[derive(clap::Args)]
pub struct BackupVerifyArgs {
    #[arg(long, default_value = "vaultline.yml")]
    pub config: PathBuf,

    /// The snapshot: full id, unique prefix, or "latest".
    pub snapshot: String,

    /// Machine-readable output on stdout.
    #[arg(long)]
    pub json: bool,

    /// The policy whose snapshot `latest` means. Required for `latest`
    /// when the configuration declares more than one policy.
    #[arg(long)]
    pub policy: Option<String>,
}

#[derive(clap::Args)]
pub struct BackupInspectArgs {
    #[arg(long, default_value = "vaultline.yml")]
    pub config: PathBuf,

    /// The snapshot: full id, unique prefix, or "latest".
    pub snapshot: String,

    /// Machine-readable output on stdout.
    #[arg(long)]
    pub json: bool,

    /// The policy whose snapshot `latest` means. Required for `latest`
    /// when the configuration declares more than one policy.
    #[arg(long)]
    pub policy: Option<String>,
}

/// Select a snapshot and the policy view it belongs to (D-4): the
/// snapshot's own policy decides the components, the restore steps and
/// the verification settings. `latest` needs `--policy` when the
/// configuration declares several policies.
pub fn select_for(
    state: &State,
    app: &Application,
    selector: &str,
    policy: Option<&str>,
) -> Result<(BackupSnapshot, Application)> {
    if let Some(name) = policy {
        crate::backup::policy_views(app, Some(name))?;
    } else if selector == "latest" && app.has_policies() {
        return Err(VaultlineError::new(
            ErrorKind::Usage,
            format!(
                "\"latest\" is ambiguous: {} has several policies ({}); name one with --policy",
                app.name,
                app.policy_names().join(", ")
            ),
        ));
    }
    let snapshot = select_snapshot(state, &app.name, selector, policy)?.clone();
    if let Some(name) = policy
        && snapshot.policy != name
    {
        return Err(VaultlineError::new(
            ErrorKind::Usage,
            format!(
                "snapshot {} belongs to policy \"{}\", not \"{name}\"",
                snapshot.id, snapshot.policy
            ),
        ));
    }
    let view = app.policy_view(&snapshot.policy).ok_or_else(|| {
        VaultlineError::new(
            ErrorKind::Config,
            format!(
                "snapshot {} belongs to policy \"{}\", which the configuration no longer declares (its policies: {}). Restore it with `vaultline restore --from-engine`, or declare the policy again",
                snapshot.id,
                snapshot.policy,
                app.policy_names().join(", ")
            ),
        )
    })?;
    Ok((snapshot, view))
}

/// Select a snapshot from the state: full id, unique id prefix, or
/// "latest" (the most recent record, of `policy` when given).
pub fn select_snapshot<'a>(
    state: &'a State,
    app_name: &str,
    selector: &str,
    policy: Option<&str>,
) -> Result<&'a BackupSnapshot> {
    let snapshots = state
        .applications
        .get(app_name)
        .map(|s| s.snapshots.as_slice())
        .unwrap_or(&[]);
    if snapshots.is_empty() {
        return Err(VaultlineError::new(
            ErrorKind::Operational,
            format!("no snapshots recorded for {app_name}"),
        ));
    }
    if selector == "latest" {
        return snapshots
            .iter()
            .rev()
            .find(|s| policy.is_none_or(|p| s.policy == p))
            .ok_or_else(|| {
                VaultlineError::new(
                    ErrorKind::Operational,
                    format!(
                        "no snapshots recorded for {app_name} under policy \"{}\"",
                        policy.unwrap_or_default()
                    ),
                )
            });
    }
    let matches: Vec<&BackupSnapshot> = snapshots
        .iter()
        .filter(|s| s.id == selector || s.id.starts_with(selector))
        .collect();
    match matches.len() {
        1 => Ok(matches[0]),
        0 => Err(VaultlineError::new(
            ErrorKind::Operational,
            format!(
                "no snapshot matching \"{selector}\" for {app_name} (list them with `vaultline backup list`)"
            ),
        )),
        _ => Err(VaultlineError::new(
            ErrorKind::Operational,
            format!(
                "snapshot selector \"{selector}\" is ambiguous ({} matches); use a longer prefix",
                matches.len()
            ),
        )),
    }
}

/// Translate a host path into the path form restic stores in the snapshot:
/// backslashes become forward slashes and a Windows drive prefix becomes a
/// leading `/C/...` component (restic drops the colon). The translation is
/// platform-independent so a snapshot made on one OS can be located on
/// another (the cross-platform restore path — see the path map).
pub fn snapshot_path_of(host_path: &str) -> String {
    let slashed = host_path.replace('\\', "/");
    if slashed.len() >= 2 && slashed.as_bytes()[1] == b':' {
        let drive = &slashed[..1];
        return format!("/{drive}{}", &slashed[2..]);
    }
    slashed
}

/// Copy a source into a destination: directories are copied
/// recursively, a single FILE lands as `dst/<file-name>` (the
/// 1.0-finalization smoke finding: file-shaped sources restored as
/// "does not exist"), and an existing destination FILE is an error
/// (safe by default — promotion never silently overwrites).
pub fn copy_tree_into(src: &Path, dst: &Path) -> Result<u64> {
    let mut copied = 0u64;
    let Ok(top) = std::fs::symlink_metadata(src) else {
        return Err(VaultlineError::new(
            ErrorKind::Operational,
            format!(
                "restored source path {} does not exist in the snapshot",
                src.display()
            ),
        ));
    };
    if top.file_type().is_symlink() {
        // Following it would promote whatever the link points at on THIS
        // host — live files, not snapshot content.
        return Err(VaultlineError::new(
            ErrorKind::Operational,
            format!(
                "the snapshot stores the source path {} as a symlink; refusing to follow it during promotion",
                src.display()
            ),
        ));
    }
    if top.is_file() {
        let to = dst.join(src.file_name().ok_or_else(|| {
            VaultlineError::new(
                ErrorKind::Operational,
                "the restored source path has no file name",
            )
        })?);
        std::fs::create_dir_all(dst).map_err(|e| {
            VaultlineError::with_source(
                ErrorKind::Io,
                format!("cannot create {}", dst.display()),
                e,
            )
        })?;
        return copy_without_overwrite(src, &to).map(|_| 1);
    }
    std::fs::create_dir_all(dst).map_err(|e| {
        VaultlineError::with_source(ErrorKind::Io, format!("cannot create {}", dst.display()), e)
    })?;
    for entry in std::fs::read_dir(src).map_err(|e| {
        VaultlineError::with_source(ErrorKind::Io, format!("cannot read {}", src.display()), e)
    })? {
        let entry = entry.map_err(|e| {
            VaultlineError::with_source(ErrorKind::Io, "cannot read directory entry", e)
        })?;
        let from = entry.path();
        let to = dst.join(entry.file_name());

        // The malicious-archive defense: decide on the link metadata, NOT
        // the followed type. `is_dir`/`fs::copy` follow symlinks — a link
        // to a directory would recurse outside the snapshot tree, a link
        // to a file would copy the target's bytes. Symlinks are restored
        // AS symlinks (recreated pointing where the archive declared),
        // never followed and never written through.
        let metadata = std::fs::symlink_metadata(&from).map_err(|e| {
            VaultlineError::with_source(ErrorKind::Io, format!("cannot stat {}", from.display()), e)
        })?;
        if metadata.file_type().is_symlink() {
            // symlink_metadata, not exists(): a dangling link is occupied too.
            if std::fs::symlink_metadata(&to).is_ok() {
                return Err(refuse_overwrite(&to));
            }
            let link_target = std::fs::read_link(&from).map_err(|e| {
                VaultlineError::with_source(
                    ErrorKind::Io,
                    format!("cannot read the symlink {}", from.display()),
                    e,
                )
            })?;
            create_symlink(&link_target, &to, metadata.file_type().is_dir())
                .map_err(|e| {
                    VaultlineError::with_source(
                        ErrorKind::Operational,
                        format!(
                            "cannot recreate the symlink {} ({} → {}): the archive declares a link this host refuses to create",
                            to.display(),
                            from.display(),
                            link_target.display()
                        ),
                        e,
                    )
                })?;
            copied += 1;
            continue;
        }

        if metadata.is_dir() {
            let existed = std::fs::symlink_metadata(&to).is_ok();
            copied += copy_tree_into(&from, &to)?;
            if !existed {
                restore_dir_metadata(&metadata, &to)?;
            }
        } else {
            copy_file_new(&from, &to)?;
            copied += 1;
        }
    }
    Ok(copied)
}

/// Create a symlink the way the platform demands (Windows distinguishes
/// file and directory links and may refuse both without privileges —
/// the refusal is the point: a host that cannot honor links fails
/// loudly, never silently follows them).
pub(crate) fn create_symlink(target: &Path, link: &Path, is_dir: bool) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        // Unix symlinks carry no file/directory distinction — the
        // parameter exists for the Windows arm's contract.
        let _ = is_dir;
        std::os::unix::fs::symlink(target, link)
    }
    #[cfg(windows)]
    {
        if is_dir {
            std::os::windows::fs::symlink_dir(target, link)
        } else {
            std::os::windows::fs::symlink_file(target, link)
        }
    }
}

/// A minimal HTTP health probe (std only — no client dependency for one
/// GET): connect, send a GET, check for a 2xx status. Plain `http://`
/// only: there is no TLS client, and an `https://` URL used to be probed
/// as plain HTTP on port 80 — a different endpoint than declared (audit
/// M8). It is now refused before any probe.
pub fn wait_healthy(url: &str, timeout: Duration) -> Result<()> {
    let parsed = parse_url(url)?;
    let deadline = Instant::now() + timeout;
    let last_error = loop {
        match probe_once(&parsed) {
            Ok(()) => return Ok(()),
            Err(e) => {
                if Instant::now() >= deadline {
                    break e;
                }
                std::thread::sleep(Duration::from_millis(500));
            }
        }
    };
    Err(VaultlineError::new(
        ErrorKind::Operational,
        format!(
            "health endpoint {url} did not become healthy within {}s: {last_error}",
            timeout.as_secs()
        ),
    ))
}

struct Url {
    host: String,
    port: u16,
    path: String,
}

fn parse_url(url: &str) -> Result<Url> {
    if url.starts_with("https://") {
        return Err(VaultlineError::new(
            ErrorKind::Config,
            format!(
                "health endpoint \"{url}\": https is not supported (Vaultline 2.0.x has no TLS client, and probing it as plain HTTP would check a different endpoint). Use the application's plain http:// endpoint, e.g. http://127.0.0.1:<port>/health"
            ),
        ));
    }
    let rest = url.strip_prefix("http://").ok_or_else(|| {
        VaultlineError::new(
            ErrorKind::Config,
            format!("health endpoint \"{url}\" must be an http:// URL"),
        )
    })?;
    let (hostport, path) = match rest.split_once('/') {
        Some((h, p)) => (h, format!("/{p}")),
        None => (rest, "/".to_string()),
    };
    let (host, port) = match hostport.rsplit_once(':') {
        Some((h, p)) => (
            h.to_string(),
            p.parse::<u16>().map_err(|_| {
                VaultlineError::new(ErrorKind::Config, format!("invalid port in \"{url}\""))
            })?,
        ),
        None => (hostport.to_string(), 80),
    };
    Ok(Url { host, port, path })
}

/// The connect, read and write bound of one probe: without it a
/// black-holed host held one connect for the OS timeout (minutes),
/// ignoring the caller's deadline (audit M8).
const PROBE_TIMEOUT: Duration = Duration::from_secs(3);

fn probe_once(url: &Url) -> std::result::Result<(), String> {
    use std::net::ToSocketAddrs;
    let addrs = (url.host.as_str(), url.port)
        .to_socket_addrs()
        .map_err(|e| e.to_string())?;
    let mut last = "the host resolved to no address".to_string();
    let mut connected = None;
    for addr in addrs {
        match TcpStream::connect_timeout(&addr, PROBE_TIMEOUT) {
            Ok(stream) => {
                connected = Some(stream);
                break;
            }
            Err(e) => last = e.to_string(),
        }
    }
    let mut stream = connected.ok_or(last)?;
    stream
        .set_read_timeout(Some(PROBE_TIMEOUT))
        .map_err(|e| e.to_string())?;
    stream
        .set_write_timeout(Some(PROBE_TIMEOUT))
        .map_err(|e| e.to_string())?;
    let request = format!(
        "GET {} HTTP/1.1\r\nHost: {}:{}\r\nConnection: close\r\n\r\n",
        url.path, url.host, url.port
    );
    stream
        .write_all(request.as_bytes())
        .map_err(|e| e.to_string())?;
    let mut response = Vec::new();
    let mut buf = [0u8; 1024];
    loop {
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => response.extend_from_slice(&buf[..n]),
            Err(_) => break,
        }
    }
    let head = String::from_utf8_lossy(&response).to_string();
    let status_line = head.lines().next().unwrap_or("");
    if status_line.contains(" 200") || status_line.contains(" 204") {
        Ok(())
    } else {
        Err(format!("unhealthy response: {}", status_line))
    }
}

/// One planned restore step (for --dry-run and the executor).
#[derive(Debug, Serialize)]
struct PlannedStep {
    index: usize,
    kind: &'static str,
    detail: String,
}

fn plan_steps(
    app: &Application,
    snapshot: &BackupSnapshot,
    path_map: &[(String, String)],
) -> Result<Vec<PlannedStep>> {
    let mut steps = Vec::new();
    let declared: HashSet<&str> = snapshot
        .restore_metadata
        .reconstructs
        .iter()
        .map(|s| s.as_str())
        .collect();
    for (index, step) in app.restore.steps.iter().enumerate() {
        let (kind, detail) = match step {
            RestoreStep::RestoreFiles { source, target } => {
                let mapped = apply_path_map(target, path_map);
                if mapped == *target {
                    ("restore_files", format!("source \"{source}\" → {target}"))
                } else {
                    (
                        "restore_files",
                        format!("source \"{source}\" → {mapped} (mapped from {target})"),
                    )
                }
            }
            RestoreStep::RestoreDatabase {
                database,
                target_database,
            } => (
                "restore_database",
                format!(
                    "database \"{database}\"{}",
                    target_database
                        .as_deref()
                        .map(|t| format!(" → \"{t}\""))
                        .unwrap_or_default()
                ),
            ),
            RestoreStep::RestoreVolume { volume } => {
                ("restore_volume", format!("volume \"{volume}\""))
            }
            RestoreStep::WaitHealthy { url } => ("wait_healthy", url.clone()),
        };
        if !declared.contains(match step {
            RestoreStep::RestoreFiles { source, .. } => source.as_str(),
            RestoreStep::RestoreDatabase { database, .. } => database.as_str(),
            RestoreStep::RestoreVolume { volume } => volume.as_str(),
            RestoreStep::WaitHealthy { .. } => continue,
        }) {
            return Err(VaultlineError::new(
                ErrorKind::Operational,
                format!(
                    "restore step {index} references \"{}\", which snapshot {} does not contain (its reconstructs list: {})",
                    match step {
                        RestoreStep::RestoreFiles { source, .. } => source,
                        RestoreStep::RestoreDatabase { database, .. } => database,
                        RestoreStep::RestoreVolume { volume, .. } => volume,
                        RestoreStep::WaitHealthy { .. } => unreachable!(),
                    },
                    snapshot.id,
                    declared.iter().cloned().collect::<Vec<_>>().join(", "),
                ),
            ));
        }
        steps.push(PlannedStep {
            index,
            kind,
            detail,
        });
    }
    Ok(steps)
}

/// The raw-recovery path (`--from-engine`): the state file died with the
/// destroyed host, so the engine's own snapshot list is the record.
/// Restores the WHOLE engine snapshot into the target without the
/// procedure — the manifest names live in the state record, so the
/// operator gets the data back and picks the pieces (docs/
/// disaster-recovery.md). Honest about its limits: the procedure-driven
/// restore returns once the state directory is recovered from its
/// offsite copy.
fn run_engine_recovery(app: &Application, args: &RestoreArgs) -> Result<()> {
    let restic = Restic::locate()?;
    let password = resolve_password(app)?;
    let repo = repo_url(app)?;
    let extra_envs = storage_envs(app)?;
    let storage_opts = restic_storage_opts(app)?;
    let snapshots = restic.list_snapshots(&repo, &password, &extra_envs, &storage_opts)?;
    if snapshots.is_empty() {
        return Err(VaultlineError::new(
            ErrorKind::Operational,
            "the repository holds no snapshots — nothing to recover",
        ));
    }
    // restic lists SHORT ids, oldest first; match a full id, a unique
    // short prefix, or "latest" (the most recent entry).
    let engine_id = if args.snapshot == "latest" {
        snapshots
            .last()
            .and_then(|s| s["id"].as_str())
            .ok_or_else(|| {
                VaultlineError::new(
                    ErrorKind::Operational,
                    "the engine snapshot record lacks an id",
                )
            })?
            .to_string()
    } else {
        let matches: Vec<String> = snapshots
            .iter()
            .filter_map(|s| s["id"].as_str())
            .filter(|id| *id == args.snapshot || id.starts_with(args.snapshot.as_str()))
            .map(str::to_string)
            .collect();
        match matches.len() {
            1 => matches.into_iter().next().expect("one"),
            0 => {
                return Err(VaultlineError::new(
                    ErrorKind::Operational,
                    format!(
                        "no engine snapshot matching \"{}\" in the repository",
                        args.snapshot
                    ),
                ));
            }
            _ => {
                return Err(VaultlineError::new(
                    ErrorKind::Operational,
                    format!(
                        "snapshot selector \"{}\" is ambiguous ({} matches); use a longer prefix",
                        args.snapshot,
                        matches.len()
                    ),
                ));
            }
        }
    };

    if args.preview {
        println!(
            "raw recovery plan: engine snapshot {engine_id} → {} (the whole snapshot; the procedure-driven restore needs the state record)",
            args.target.display()
        );
        return Ok(());
    }
    std::fs::create_dir_all(&args.target).map_err(|e| {
        VaultlineError::with_source(
            ErrorKind::Io,
            format!(
                "cannot create the recovery target {}",
                args.target.display()
            ),
            e,
        )
    })?;
    info!(
        engine_snapshot = engine_id,
        target = %args.target.display(),
        "raw engine recovery"
    );
    // Stage, then promote with the never-overwrite rule: restic itself
    // overwrites existing files by default (≥ 0.17), and the target may
    // be a live root such as /srv.
    let stage_root = args
        .target
        .join(".vaultline")
        .join(format!("raw-{engine_id}"));
    std::fs::create_dir_all(&stage_root).map_err(|e| {
        VaultlineError::with_source(
            ErrorKind::Io,
            format!(
                "cannot create the recovery staging directory {}",
                stage_root.display()
            ),
            e,
        )
    })?;
    let staging = TempDir::new_in(&stage_root).map_err(|e| {
        VaultlineError::with_source(
            ErrorKind::Io,
            "cannot create the recovery staging directory",
            e,
        )
    })?;
    restic_restore(
        &restic,
        &engine_id,
        &repo,
        &password,
        &extra_envs,
        &storage_opts,
        staging.path(),
    )?;
    let promoted = copy_tree_into(staging.path(), &args.target);
    // The staging area never stays behind (success or not): remove it and
    // the then-empty `.vaultline` parents (remove_dir refuses non-empty).
    // restic restores read-only files, which TempDir's drop cannot delete
    // on Windows.
    let _ = remove_tree_robust(staging.path());
    drop(staging);
    let _ = std::fs::remove_dir(&stage_root);
    let _ = std::fs::remove_dir(args.target.join(".vaultline"));
    let copied = promoted.map_err(|e| {
        VaultlineError::new(
            e.kind,
            format!(
                "{} — raw recovery stopped part-way: the files promoted before the error are in place and nothing was overwritten; move the conflicting files aside or recover into an empty --target",
                e.message
            ),
        )
    })?;
    println!(
        "raw recovery complete: engine snapshot {engine_id} → {} ({copied} entries; the restore PROCEDURE was not run — it needs the state record; see docs/disaster-recovery.md)",
        args.target.display()
    );
    Ok(())
}

pub fn run_restore(args: RestoreArgs) -> Result<()> {
    let full = config::load(&args.config)?;
    let usage = |message: String| VaultlineError::new(ErrorKind::Config, message);
    if args.from_engine {
        if args.source.is_some() || !args.include.is_empty() || args.overwrite != Overwrite::Never {
            return Err(usage(
                "--from-engine restores the whole snapshot without the procedure: --source, --include and --overwrite do not apply".into(),
            ));
        }
        return run_engine_recovery(&full, &args);
    }
    if !args.include.is_empty() && args.source.is_none() {
        return Err(usage(
            "--include needs --source (the source its paths are inside)".into(),
        ));
    }
    if let Some(name) = &args.source {
        let named: Vec<&str> = full.restore.steps.iter().filter_map(step_name).collect();
        if !named.contains(&name.as_str()) {
            return Err(usage(format!(
                "--source {name}: no restore step restores it (the steps restore: {})",
                named.join(", ")
            )));
        }
    }
    let state_dir = crate::backup::state_dir()?;
    let forbidden = forbidden_places(&full, &state_dir)?;
    check_target(&args.target, &full, &forbidden)?;

    let state = State::load(&state_dir.join("state.json"))?;
    let (snapshot, app) = select_for(&state, &full, &args.snapshot, args.policy.as_deref())?;
    let snapshot = &snapshot;
    // The cross-platform path map: configuration entries first, CLI
    // entries appended (ties go to the later entry — the CLI).
    let mut path_map: Vec<(String, String)> = app
        .restore
        .path_map
        .iter()
        .map(|entry| (entry.from.clone(), entry.to.clone()))
        .collect();
    path_map.extend(args.path_map.iter().cloned());
    let steps = plan_steps(&app, snapshot, &path_map)?;
    let units = promotion_units(&app, snapshot, &path_map, args.source.as_deref())?;
    for unit in &units {
        check_destination(&unit.dest, &forbidden)?;
    }

    let lock = crate::backup::state_lock(&state_dir)?;
    let kind = if args.preview {
        "restore-preview"
    } else {
        "restore"
    };
    let job = Job {
        args: &args,
        app: &app,
        snapshot,
        path_map: &path_map,
        steps: &steps,
        units: &units,
        forbidden: &forbidden,
    };
    crate::history::recorded(&lock, &state_dir, &app, kind, Some(&app.policy), |finish| {
        finish.snapshot_ids.push(snapshot.id.clone());
        restore_into(&job, finish)
    })
}

/// The application, source, volume or database a restore step restores.
fn step_name(step: &RestoreStep) -> Option<&str> {
    match step {
        RestoreStep::RestoreFiles { source, .. } => Some(source),
        RestoreStep::RestoreDatabase { database, .. } => Some(database),
        RestoreStep::RestoreVolume { volume } => Some(volume),
        RestoreStep::WaitHealthy { .. } => None,
    }
}

/// Every step without `--source`; with it, only the steps restoring it
/// (a health wait belongs to the whole procedure, so it is skipped).
fn step_selected(step: &RestoreStep, source: Option<&str>) -> bool {
    source.is_none_or(|name| step_name(step) == Some(name))
}

/// Places no restore may write into, with their names.
fn forbidden_places(app: &Application, state_dir: &Path) -> Result<Vec<(PathBuf, &'static str)>> {
    let mut places = vec![(state_dir.to_path_buf(), "state directory")];
    // shortcut: only a local repository is known by path; an SFTP
    // repository on this host is not detected.
    if matches!(
        app.storage.kind,
        vaultline_core::model::StorageKind::Local { .. }
    ) {
        places.push((PathBuf::from(repo_url(app)?), "repository"));
    }
    Ok(places)
}

fn refuse(message: String) -> VaultlineError {
    VaultlineError::new(ErrorKind::Config, message)
}

/// The staging target: not the root, the state directory, the repository,
/// or inside a backed-up source (the next backup would capture it).
fn check_target(target: &Path, app: &Application, forbidden: &[(PathBuf, &str)]) -> Result<()> {
    check_destination(target, forbidden).map_err(|e| {
        refuse(
            e.message
                .replacen("the restore destination", "the restore target", 1),
        )
    })?;
    for source in &app.sources {
        if let SourceKind::Files(files) = &source.kind {
            for path in &files.paths {
                if promote::inside(target, Path::new(path)) {
                    return Err(refuse(format!(
                        "the restore target {} is inside the backed-up source \"{}\" ({path}); choose a target outside it",
                        target.display(),
                        source.name
                    )));
                }
            }
        }
    }
    Ok(())
}

/// A procedure destination: not the filesystem root, the state directory
/// or the repository.
fn check_destination(dest: &Path, forbidden: &[(PathBuf, &str)]) -> Result<()> {
    if promote::normalize(dest).parent().is_none() {
        return Err(refuse(format!(
            "the restore destination {} is the filesystem root; restore into a directory",
            dest.display()
        )));
    }
    for (place, what) in forbidden {
        if promote::inside(dest, place) {
            return Err(refuse(format!(
                "the restore destination {} is inside the {what} ({})",
                dest.display(),
                place.display()
            )));
        }
    }
    Ok(())
}

/// The snapshot path and the (live restore) destination of every
/// promotion the selected steps make: file sources, host-directory
/// volumes, and SQLite files (written by their step, planned here so the
/// preview shows them). Docker volumes and server databases restore
/// through their tools and are not in the plan.
fn promotion_units(
    app: &Application,
    snapshot: &BackupSnapshot,
    path_map: &[(String, String)],
    source: Option<&str>,
) -> Result<Vec<Unit>> {
    let root_of = |host_path: &str| {
        let path = snapshot_path_of(host_path);
        match path.trim_end_matches('/') {
            "" => "/".to_string(),
            trimmed => trimmed.to_string(),
        }
    };
    let mut units = Vec::new();
    for (step, s) in app.restore.steps.iter().enumerate() {
        if !step_selected(s, source) {
            continue;
        }
        match s {
            RestoreStep::RestoreFiles { source, target } => {
                let dest = PathBuf::from(apply_path_map(target, path_map));
                for path in file_source_paths(app, source)? {
                    units.push(Unit {
                        step,
                        root: root_of(&path),
                        dest: dest.clone(),
                        exact: false,
                    });
                }
            }
            RestoreStep::RestoreVolume { volume } => {
                let (source_form, from_docker) = volume_source(snapshot, volume)?;
                if !from_docker {
                    units.push(Unit {
                        step,
                        root: root_of(&source_form),
                        dest: PathBuf::from(apply_path_map(volume, path_map)),
                        exact: false,
                    });
                }
            }
            RestoreStep::RestoreDatabase {
                database,
                target_database: Some(target),
            } => {
                let sqlite = app
                    .databases
                    .iter()
                    .any(|d| d.name == *database && d.kind == DatabaseType::Sqlite);
                let recorded = snapshot
                    .database_metadata
                    .iter()
                    .find(|m| m.name == *database)
                    .and_then(|m| m.snapshot_path.clone());
                if let (true, Some(root)) = (sqlite, recorded) {
                    units.push(Unit {
                        step,
                        root,
                        dest: PathBuf::from(apply_path_map(target, path_map)),
                        exact: true,
                    });
                }
            }
            _ => {}
        }
    }
    Ok(units)
}

/// The paths restic stages for a selective restore of file sources: only
/// what the plan promotes. Anything else stages the whole snapshot.
fn restic_includes(
    app: &Application,
    source: Option<&str>,
    units: &[Unit],
    include: &[String],
) -> Vec<String> {
    let Some(source) = source else {
        return Vec::new();
    };
    let files_only = app
        .restore
        .steps
        .iter()
        .filter(|s| step_selected(s, Some(source)))
        .all(|s| matches!(s, RestoreStep::RestoreFiles { .. }));
    if !files_only {
        return Vec::new();
    }
    let mut paths = Vec::new();
    for unit in units {
        if include.is_empty() {
            paths.push(unit.root.clone());
        }
        for path in include {
            paths.push(format!("{}/{path}", unit.root.trim_end_matches('/')));
        }
    }
    // restic reads --include as a pattern: a path with pattern characters
    // stages the whole snapshot instead (the plan still selects).
    if paths.iter().any(|p| p.contains(['*', '?', '[', '\\'])) {
        return Vec::new();
    }
    // restic matches Windows patterns in `\C\Users\...` form (verified
    // against 0.20.0: the `/C/...` form matches nothing).
    if cfg!(windows) {
        paths = paths.into_iter().map(|p| p.replace('/', "\\")).collect();
    }
    paths
}

/// Everything one restore (or preview) works from.
struct Job<'a> {
    args: &'a RestoreArgs,
    app: &'a Application,
    snapshot: &'a BackupSnapshot,
    path_map: &'a [(String, String)],
    steps: &'a [PlannedStep],
    units: &'a [Unit],
    forbidden: &'a [(PathBuf, &'static str)],
}

/// The plan's promotions, for [`execute_steps`].
struct Promotion<'a> {
    changes: &'a [Change],
    source: Option<&'a str>,
    policy: Overwrite,
    forbidden: &'a [(PathBuf, &'static str)],
}

/// The restore (or the preview) proper, under the state lock.
fn restore_into(job: &Job, finish: &mut Finish) -> Result<()> {
    let Job {
        args,
        app,
        snapshot,
        path_map,
        ..
    } = *job;
    let restic = Restic::locate()?;
    let password = resolve_password(app)?;
    let repo = repo_url(app)?;
    let extra_envs = storage_envs(app)?;
    let storage_opts = restic_storage_opts(app)?;
    let started = Instant::now();

    let listing = restic.ls(
        &snapshot.engine_snapshot.snapshot_id,
        &repo,
        &password,
        &extra_envs,
        &storage_opts,
    )?;
    let changes = promote::plan(
        &promote::nodes(&listing),
        job.units,
        &args.include,
        args.overwrite,
        job.forbidden,
    )?;
    let counts = promote::counts(&changes);
    for (key, value) in [
        ("create", counts.create),
        ("overwrite", counts.overwrite),
        ("skip", counts.skip),
        ("conflict", counts.conflict),
        ("bytes", counts.bytes),
    ] {
        finish.counts.insert(key.to_string(), value);
    }
    finish
        .reasons
        .push(format!("overwrite: {}", args.overwrite.as_str()));
    if let Some(source) = &args.source {
        finish.reasons.push(format!("source: {source}"));
        finish
            .reasons
            .extend(args.include.iter().map(|path| format!("include: {path}")));
    }
    let conflicts: Vec<&Change> = changes
        .iter()
        .filter(|c| c.action == Action::Conflict)
        .collect();
    finish.reasons.extend(conflicts.iter().take(5).map(|c| {
        format!(
            "conflict: {}: {}",
            c.path,
            c.reason.as_deref().unwrap_or_default()
        )
    }));
    let steps: Vec<&PlannedStep> = job
        .steps
        .iter()
        .filter(|s| step_selected(&app.restore.steps[s.index], args.source.as_deref()))
        .collect();
    let mut doc = serde_json::json!({
        "application": app.name,
        "snapshot": snapshot.id,
        "engine_snapshot": snapshot.engine_snapshot.snapshot_id,
        "policy": app.policy,
        "overwrite": args.overwrite,
        "steps": steps,
        "files": counts,
        "changes": changes,
    });

    if args.preview {
        if args.json {
            crate::output::json(doc);
        } else {
            print_preview(snapshot, args.overwrite, &steps, &counts, &changes);
        }
        return Ok(());
    }
    if let Some(first) = conflicts.first() {
        if args.json {
            crate::output::json(doc);
        }
        return Err(VaultlineError::new(
            ErrorKind::Operational,
            format!(
                "refusing to overwrite existing file {} during promotion ({}); {} conflict(s) in all, nothing was restored. List them with --preview, then move them aside, choose another target, or choose --overwrite",
                first.path,
                first.reason.as_deref().unwrap_or_default(),
                conflicts.len()
            ),
        ));
    }
    if counts.overwrite > 0 && !args.yes {
        if args.json {
            crate::output::json(doc);
        }
        return Err(refuse(format!(
            "the restore would overwrite {} existing file(s) (--overwrite {}); nothing was restored. Re-run with --yes to confirm, or list them with --preview",
            counts.overwrite,
            args.overwrite.as_str()
        )));
    }

    let stage_root = args.target.join(".vaultline").join(&snapshot.id);
    std::fs::create_dir_all(&stage_root).map_err(|e| {
        VaultlineError::with_source(
            ErrorKind::Io,
            format!(
                "cannot create the restore staging directory {}",
                stage_root.display()
            ),
            e,
        )
    })?;
    let _data_temp = TempDir::new_in(&stage_root).map_err(|e| {
        VaultlineError::with_source(
            ErrorKind::Io,
            "cannot create the restore staging directory",
            e,
        )
    })?; // restic wants an empty target

    info!(
        snapshot = snapshot.id,
        target = %args.target.display(),
        "restoring snapshot into the staging area"
    );
    let restored_root = _data_temp.path().to_path_buf();

    // restic restore (the snapshot, or a selective restore's paths;
    // promotion follows the plan). A data error aborts here, before
    // promotion: nothing partial is promoted into the destinations.
    restic_restore_including(
        &restic,
        &snapshot.engine_snapshot.snapshot_id,
        &repo,
        &password,
        &extra_envs,
        &storage_opts,
        &restored_root,
        &restic_includes(app, args.source.as_deref(), job.units, &args.include),
    )?;

    let promotion = Promotion {
        changes: &changes,
        source: args.source.as_deref(),
        policy: args.overwrite,
        forbidden: job.forbidden,
    };
    let (restored_files, restored_databases, restored_volumes) = execute_steps(
        app,
        &restored_root,
        None,
        snapshot,
        path_map,
        Some(&promotion),
    )
    .map_err(|e| {
        // The partial-restore guidance (ADR-007): promotion may have
        // stopped part-way. The never-overwrite contract means a retry
        // into this target would collide on what was already promoted —
        // the operator must know.
        VaultlineError::new(
            ErrorKind::Operational,
            format!(
                "{e} (the restore stopped part-way: earlier steps may have promoted content; retry into a fresh target or remove the promoted content first)"
            ),
        )
    })?;

    let duration_ms = started.elapsed().as_millis() as u64;
    metrics::emit_u64("restore_duration_ms", duration_ms);
    metrics::emit_u64("restore_rehearsals_run", 1);

    let mut summary = format!(
        "restore complete: snapshot {} → {} ({} files, {} database(s), {} volume(s); {} created, {} overwritten, {} skipped)",
        snapshot.id,
        args.target.display(),
        restored_files,
        restored_databases.len(),
        restored_volumes,
        counts.create,
        counts.overwrite,
        counts.skip,
    );

    if args.verify {
        match run_restore_checks(app, &snapshot.id, &restored_databases) {
            Ok(notes) => {
                summary.push_str(&format!("\nverification: {}", notes.join("; ")));
                // L5: a restored SQLite copy passed its integrity check.
                if restored_databases.iter().any(|(_, path)| path.is_some()) {
                    finish.level_reached = Some(5);
                }
            }
            Err(e) => {
                metrics::emit_u64("restore_rehearsal_failures", 1);
                return Err(e);
            }
        }
        // The app checks run against the restore target (ADR-006: CWD is
        // the target, VAULTLINE_REHEARSAL_DIR names it).
        match run_app_checks(app, &args.target) {
            Ok(notes) => {
                summary.push_str(&format!("\napp checks: {}", notes.join("; ")));
            }
            Err(e) => {
                metrics::emit_u64("restore_rehearsal_failures", 1);
                return Err(e);
            }
        }
    }

    if args.json {
        doc["files_restored"] = restored_files.into();
        doc["databases_restored"] = restored_databases
            .iter()
            .map(|(name, _)| name.clone())
            .collect::<Vec<_>>()
            .into();
        doc["volumes_restored"] = restored_volumes.into();
        doc["duration_ms"] = duration_ms.into();
        doc["level_reached"] = finish.level_reached.into();
        crate::output::json(doc);
    } else {
        println!("{summary}");
    }
    Ok(())
}

/// The preview's text form: the steps, the counts, then every conflict,
/// overwrite and skip (the first 50 of each; `--json` lists all).
fn print_preview(
    snapshot: &BackupSnapshot,
    overwrite: Overwrite,
    steps: &[&PlannedStep],
    counts: &promote::Counts,
    changes: &[Change],
) {
    println!(
        "restore preview for snapshot {} ({}), overwrite policy {}:",
        snapshot.id,
        snapshot.engine_snapshot.snapshot_id,
        overwrite.as_str()
    );
    for step in steps {
        println!("  {}: {}", step.kind, step.detail);
    }
    println!(
        "files: {} to create, {} to overwrite, {} to skip, {} conflict(s); {} byte(s) to write",
        counts.create, counts.overwrite, counts.skip, counts.conflict, counts.bytes
    );
    for (label, action) in [
        (
            "conflicts (the restore refuses while any remain)",
            Action::Conflict,
        ),
        ("to overwrite (needs --yes)", Action::Overwrite),
        ("skipped", Action::Skip),
    ] {
        let list: Vec<&Change> = changes.iter().filter(|c| c.action == action).collect();
        if list.is_empty() {
            continue;
        }
        println!("{label}:");
        for change in list.iter().take(50) {
            match &change.reason {
                Some(reason) => println!("  {}: {reason}", change.path),
                None => println!("  {}", change.path),
            }
        }
        if list.len() > 50 {
            println!("  … and {} more (--json lists them all)", list.len() - 50);
        }
    }
    println!("(preview: nothing was written)");
}

/// Execute the definition's ordered restore procedure against a restored
/// snapshot tree. With `rehearsal_root: None` the procedure promotes into
/// its declared destinations — translated by the cross-platform path map
/// — (the live restore); with `Some(root)` the path targets are mirrored
/// under the root — a scratch clone of the application layout for the L6
/// rehearsal, never the live paths, and the map does NOT apply (the
/// mirror represents the production layout). Wait-health steps run as
/// declared in both modes (the rehearsal's endpoint is the operator's
/// rehearsal environment).
/// The procedure's database outcomes: the name and, for SQLite, the
/// restored FILE path (the restore-side checks verify the restored copy).
type RestoredDatabases = Vec<(String, Option<PathBuf>)>;

/// Restore a docker volume: the bytes enter through a throwaway
/// container — argv-only, no shell. Uniform for every docker volume
/// because the docker-reported mountpoint may be unreachable from the
/// host (Desktop VMs) or unwritable (root-owned docker-data on native
/// hosts). The never-overwrite contract is preserved by a read-only
/// listing pass FIRST: any file the volume already holds that the
/// snapshot would restore is an error naming the file, exactly like the
/// direct copy's collision (the 1.0-finalization DR-proof findings:
/// the earlier restore wrote the bytes to a phantom host path on
/// Desktop, and hit PermissionDenied on the hosted runner's root-owned
/// docker data).
/// `image` is the volume's declared container image (`image:`, default
/// `alpine`), the one its capture uses — an offline or mirrored host may
/// have no `alpine` to pull (audit M9). `docker run -v <name>:…` creates a
/// missing named volume, so a fresh host needs no prior `docker volume
/// create`.
fn restore_docker_volume_through_container(
    volume_name: &str,
    snapshot_dir: &Path,
    image: &str,
) -> Result<u64> {
    // 1. The volume's existing files (a read-only listing container).
    let listed = crate::process::Cmd::new("docker")
        .args(volume_list_argv(volume_name, image))
        .output_or(|e| {
            VaultlineError::with_source(
                ErrorKind::Operational,
                format!("cannot list the volume \"{volume_name}\" for the restore"),
                e,
            )
        })?;
    if !listed.status.success() {
        return Err(VaultlineError::new(
            ErrorKind::Operational,
            format!(
                "cannot list the volume \"{volume_name}\" for the restore: {}",
                String::from_utf8_lossy(&listed.stderr)
                    .lines()
                    .rev()
                    .take(2)
                    .collect::<Vec<_>>()
                    .join(" | ")
            ),
        ));
    }
    let existing: HashSet<String> = String::from_utf8_lossy(&listed.stdout)
        .lines()
        .filter_map(|line| line.strip_prefix("/vaultline-out"))
        .map(|rest| rest.trim_start_matches('/').to_string())
        .collect();

    // 2. The snapshot's relative files.
    let mut incoming: Vec<String> = Vec::new();
    collect_relative_files(snapshot_dir, "", &mut incoming);

    // 3. Never-overwrite: any intersection is an error naming the file.
    for file in &incoming {
        if existing.contains(file) {
            return Err(VaultlineError::new(
                ErrorKind::Operational,
                format!(
                    "refusing to overwrite existing file /{file} in volume \"{volume_name}\" during promotion (remove it or choose another target)"
                ),
            ));
        }
    }

    // 4. The copy (the reverse of the sidecar capture).
    let host_half = snapshot_dir.display().to_string().replace('\\', "/");
    info!(
        volume = volume_name,
        "the volume's mountpoint is not reachable from this host — restoring through a throwaway container"
    );
    let copied = crate::process::Cmd::new("docker")
        .args(volume_copy_argv(volume_name, &host_half, image))
        .output_or(|e| {
            VaultlineError::with_source(
                ErrorKind::Operational,
                format!("cannot run the restore container for volume \"{volume_name}\""),
                e,
            )
        })?;
    if !copied.status.success() {
        return Err(VaultlineError::new(
            ErrorKind::Operational,
            format!(
                "the restore of volume \"{volume_name}\" failed: {}",
                String::from_utf8_lossy(&copied.stderr)
                    .lines()
                    .rev()
                    .take(2)
                    .collect::<Vec<_>>()
                    .join(" | ")
            ),
        ));
    }
    Ok(incoming.len() as u64)
}

/// The read-only listing container of a volume restore.
fn volume_list_argv(volume_name: &str, image: &str) -> Vec<String> {
    [
        "run",
        "--rm",
        "-v",
        &format!("{volume_name}:/vaultline-out:ro"),
        image,
        "find",
        "/vaultline-out",
        "-type",
        "f",
    ]
    .map(str::to_string)
    .to_vec()
}

/// The copy container of a volume restore (the reverse of the sidecar).
fn volume_copy_argv(volume_name: &str, host_half: &str, image: &str) -> Vec<String> {
    [
        "run",
        "--rm",
        "-v",
        &format!("{volume_name}:/vaultline-out:rw"),
        "-v",
        &format!("{host_half}:/vaultline-src:ro"),
        image,
        "cp",
        "-a",
        "/vaultline-src/.",
        "/vaultline-out/",
    ]
    .map(str::to_string)
    .to_vec()
}

/// SQLite's `PRAGMA integrity_check` prints exactly `ok` for a sound
/// database and one line per problem otherwise. A substring test passed
/// corruption reports such as "btree page 5 is broken" (b-r-OK-en) or an
/// index named `ok_idx` (audit Low).
fn integrity_ok(stdout: &str) -> bool {
    stdout.trim() == "ok"
}

/// How the restore host treats a declared volume name: an existing path,
/// or anything path-shaped, is a host directory; a bare name is a docker
/// volume. This is the capture's own rule (`resolve_volume_path`: an
/// existing path first, otherwise docker), decided without asking docker,
/// because on a fresh host the volume does not exist yet. Docker volume
/// names cannot contain path separators.
fn is_docker_volume_name(name: &str) -> bool {
    !Path::new(name).exists() && !name.contains(['/', '\\'])
}

/// Collect the relative paths of every file under `dir` (the
/// never-overwrite listing check's walk).
fn collect_relative_files(dir: &Path, prefix: &str, out: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_string();
        let rel = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        if path.is_dir() {
            collect_relative_files(&path, &rel, out);
        } else {
            out.push(rel);
        }
    }
}

fn execute_steps(
    app: &Application,
    restored_root: &Path,
    rehearsal_root: Option<&Path>,
    snapshot: &BackupSnapshot,
    path_map: &[(String, String)],
    promotion: Option<&Promotion>,
) -> Result<(u64, RestoredDatabases, u64)> {
    let remap_path = |target: &str| -> String {
        match rehearsal_root {
            None => apply_path_map(target, path_map),
            Some(root) => {
                // Mirror the absolute target under the root: strip the
                // leading slashes AND a Windows drive prefix, so the join
                // stays relative and the root is always the prefix.
                let mut trimmed = target.trim_start_matches(['/', '\\']);
                if trimmed.len() >= 2
                    && trimmed.as_bytes()[0].is_ascii_alphabetic()
                    && trimmed.as_bytes()[1] == b':'
                {
                    trimmed = trimmed[2..].trim_start_matches(['/', '\\']);
                }
                if trimmed.is_empty() {
                    root.display().to_string()
                } else {
                    root.join(trimmed).display().to_string()
                }
            }
        }
    };

    let mut restored_files = 0u64;
    // (database name, the restored SQLite FILE path) — the second half
    // lets the restore-side checks verify the RESTORED copy, never the
    // live definition path (the 1.0-finalization finding).
    let mut restored_databases: RestoredDatabases = Vec::new();
    let mut restored_volumes = 0u64;

    // The live restore promotes the plan's entries; a rehearsal copies
    // into its fresh scratch root.
    let promote_step = |index: usize| {
        promotion.map(|p| promote::execute(p.changes, index, restored_root, p.policy, p.forbidden))
    };
    for (index, step) in app.restore.steps.iter().enumerate() {
        if promotion.is_some_and(|p| !step_selected(step, p.source)) {
            continue;
        }
        match step {
            RestoreStep::RestoreFiles { source, target } => {
                let source_paths = file_source_paths(app, source)?;
                let target = remap_path(target);
                let count = match promote_step(index) {
                    Some(written) => written?,
                    None => {
                        let mut count = 0u64;
                        for path in source_paths {
                            let in_snapshot =
                                restored_root.join(trim_root(&snapshot_path_of(&path)));
                            count += copy_tree_into(&in_snapshot, Path::new(&target))?;
                        }
                        count
                    }
                };
                info!(source, target, files = count, "restored files");
                restored_files += count;
            }
            RestoreStep::RestoreDatabase {
                database,
                target_database,
            } => {
                // Only a SQLite target is a path (server targets are
                // database names) — remap the path kind under the root.
                let db = app
                    .databases
                    .iter()
                    .find(|d| d.name == *database)
                    .ok_or_else(|| {
                        VaultlineError::new(
                            ErrorKind::Operational,
                            format!("no database named \"{database}\" in the definition"),
                        )
                    })?;
                let target = match (db.kind, target_database.as_deref()) {
                    (DatabaseType::Sqlite, Some(path)) => Some(remap_path(path)),
                    (_, other) => other.map(String::from),
                };
                restore_database(app, snapshot, database, target.as_deref(), restored_root)?;
                let sqlite_target = if db.kind == DatabaseType::Sqlite {
                    target.clone().map(PathBuf::from)
                } else {
                    None
                };
                restored_databases.push((database.clone(), sqlite_target));
            }
            RestoreStep::RestoreVolume { volume } => {
                let (source_form, from_docker) = volume_source(snapshot, volume)?;
                let in_snapshot = restored_root.join(trim_root(&snapshot_path_of(&source_form)));
                // Docker volumes ALWAYS restore through a throwaway
                // container (the reverse of the sidecar capture): the
                // docker-reported mountpoint may be unreachable from the
                // host (Docker Desktop keeps it inside its VM — the
                // 1.0-finalization DR-proof finding: the old direct copy
                // wrote to a PHANTOM host path) or unwritable (native
                // hosts where the docker-data directory is root-only —
                // the hosted CI's first run of the proof). Host-path
                // volumes (operator-writable directories) restore
                // directly.
                // A rehearsal mirrors the volume under its root like any
                // path target; only the live restore writes into the
                // docker volume itself. (Before 2.0.2 a rehearsal wrote
                // into the LIVE volume.)
                let count = if from_docker && rehearsal_root.is_none() {
                    let image = app
                        .volumes
                        .iter()
                        .find(|v| v.name == *volume)
                        .and_then(|v| v.sidecar_image.as_deref())
                        .unwrap_or("alpine");
                    restore_docker_volume_through_container(volume, &in_snapshot, image)?
                } else if let Some(written) = promote_step(index).filter(|_| !from_docker) {
                    written?
                } else {
                    // copy_tree_into creates a missing destination. A
                    // docker volume's mirror is its recorded mountpoint.
                    let declared = if from_docker { &source_form } else { volume };
                    let target = remap_path(declared);
                    copy_tree_into(&in_snapshot, Path::new(&target))?
                };
                info!(volume, files = count, "restored volume");
                restored_volumes += count;
            }
            RestoreStep::WaitHealthy { url } => {
                wait_healthy(url, Duration::from_secs(30))?;
                info!(url, "health endpoint reported healthy");
            }
        }
    }
    Ok((restored_files, restored_databases, restored_volumes))
}

/// Where a volume's bytes are in the snapshot, and whether it is a docker
/// volume. The bytes were captured at the path RECORDED in the snapshot's
/// manifest (hosts differ). The destination need not exist yet: a fresh
/// host has neither the docker volume nor the host directory, and asking
/// docker to inspect a missing volume failed the restore before any copy
/// (audit M9). Only snapshots recorded before the manifest path still need
/// the restore host's resolution.
fn volume_source(snapshot: &BackupSnapshot, volume: &str) -> Result<(String, bool)> {
    let recorded = snapshot
        .source_manifest
        .entries
        .iter()
        .find(|entry| entry.name == *volume)
        .and_then(|entry| entry.path.clone());
    Ok(match recorded {
        Some(path) => (path, is_docker_volume_name(volume)),
        None => {
            let resolved = crate::backup::resolve_volume_path(volume)?;
            (resolved.path.display().to_string(), resolved.from_docker)
        }
    })
}

/// Run the definition's app checks against a rehearsed (or restored)
/// tree (ADR-006): CWD is the root, `VAULTLINE_REHEARSAL_DIR` names it.
/// A check that cannot start or exits non-zero fails the rehearsal — the
/// stderr tail is the diagnosis.
fn run_app_checks(app: &Application, root: &Path) -> Result<Vec<String>> {
    let mut notes = Vec::new();
    for check in &app.verification.app_checks {
        let output = crate::process::Cmd::new(&check.command)
            .args(&check.args)
            .current_dir(root)
            .env("VAULTLINE_REHEARSAL_DIR", root)
            .timeout(Some(Duration::from_secs(
                check
                    .timeout_secs
                    .unwrap_or(vaultline_core::model::DEFAULT_HOOK_TIMEOUT_SECS),
            )))
            .output_or(|e| {
                VaultlineError::with_source(
                    ErrorKind::Operational,
                    format!(
                        "cannot start app check \"{}\" ({}): {}",
                        check.name, check.command, e
                    ),
                    e,
                )
            })?;
        if output.status.success() {
            notes.push(format!("app check \"{}\" passed", check.name));
        } else {
            return Err(VaultlineError::categorized(
                ErrorKind::Operational,
                vaultline_core::error::Category::VerificationFailed,
                format!(
                    "app check \"{}\" FAILED: {}",
                    check.name,
                    String::from_utf8_lossy(&output.stderr)
                        .lines()
                        .rev()
                        .take(3)
                        .collect::<Vec<_>>()
                        .join(" | ")
                ),
            ));
        }
    }
    Ok(notes)
}

/// Remove a directory tree robustly. On Windows, restic-restored
/// directories carry mode-derived restrictive ACLs — the same root
/// cause as its restore-timestamp "Access is denied" quirk recorded in
/// the suite: not even the read-only attribute can be changed on them
/// (verified empirically). The owner can reset the ACLs (icacls
/// /reset), after which the read-only attributes clear and
/// `remove_dir_all` succeeds. Transient locks (antivirus real-time
/// scans on freshly written files) get a brief retry. Elsewhere this is
/// a plain `remove_dir_all`.
pub(crate) fn remove_tree_robust(path: &Path) -> std::io::Result<()> {
    let mut last_error = None;
    for _ in 0..5 {
        #[cfg(windows)]
        make_tree_removable(path);
        match std::fs::remove_dir_all(path) {
            Ok(()) => return Ok(()),
            Err(e) => {
                last_error = Some(e);
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        }
    }
    Err(last_error.expect("an attempt ran"))
}

#[cfg(windows)]
fn make_tree_removable(dir: &Path) {
    // ACL reset first (best effort — the owner can always reset; if
    // not, the removal failure reports it), then clear read-only
    // attributes depth-first.
    let _ = crate::process::Cmd::new("icacls")
        .arg(dir)
        .args(["/reset", "/t", "/c", "/q"])
        .output();
    let _ = clear_readonly_attributes(dir);
}

#[cfg(windows)]
// The permissions-set-readonly-false lint warns about Unix
// world-writability; this is Windows-only code where set_readonly(false)
// clears FILE_ATTRIBUTE_READONLY — exactly the intent.
#[allow(clippy::permissions_set_readonly_false)]
fn clear_readonly_attributes(dir: &Path) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let metadata = std::fs::symlink_metadata(&path)?;
        if metadata.file_type().is_symlink() {
            continue; // never follow links, even for cleanup
        }
        if metadata.is_dir() {
            clear_readonly_attributes(&path)?;
        }
        if metadata.permissions().readonly() {
            let mut permissions = metadata.permissions();
            permissions.set_readonly(false);
            std::fs::set_permissions(&path, permissions)?;
        }
    }
    Ok(())
}

/// The L6 executor: a full recovery rehearsal into the declared scratch
/// root — `<target>/.vaultline-rehearsal/<snapshot-id>/` with the
/// procedure's path targets mirrored under the root — then the app
/// checks. The per-snapshot directory is cleared first: it holds only
/// this snapshot's previous rehearsal, never user data.
fn run_rehearsal(
    app: &Application,
    snapshot: &BackupSnapshot,
    restic: &Restic,
    repo: &str,
    password: &str,
    extra_envs: &[(String, String)],
    opts: &[String],
) -> Result<Vec<String>> {
    let root = app.rehearsal.as_ref().ok_or_else(|| {
        VaultlineError::new(
            ErrorKind::Internal,
            "L6 rehearsal without application.rehearsal — validation should have refused this",
        )
    })?;
    let root_path = Path::new(&root.target);
    let run_dir = root_path.join(".vaultline-rehearsal").join(&snapshot.id);
    if run_dir.exists() {
        info!(
            dir = %run_dir.display(),
            "clearing this snapshot's previous rehearsal"
        );
        remove_tree_robust(&run_dir).map_err(|e| {
            VaultlineError::with_source(
                ErrorKind::Io,
                format!(
                    "cannot clear the previous rehearsal directory {}",
                    run_dir.display()
                ),
                e,
            )
        })?;
    }
    std::fs::create_dir_all(&run_dir).map_err(|e| {
        VaultlineError::with_source(
            ErrorKind::Io,
            format!(
                "cannot create the rehearsal directory {}",
                run_dir.display()
            ),
            e,
        )
    })?;
    let data_temp = TempDir::new_in(&run_dir).map_err(|e| {
        VaultlineError::with_source(
            ErrorKind::Io,
            "cannot create the rehearsal staging directory",
            e,
        )
    })?;
    let restored_root = data_temp.path().to_path_buf();

    restic_restore(
        restic,
        &snapshot.engine_snapshot.snapshot_id,
        repo,
        password,
        extra_envs,
        opts,
        &restored_root,
    )?;
    // The remap root is THIS snapshot's rehearsal directory — staging and
    // promotion both live here, so rehearsals of different snapshots
    // never collide on the mirrored layout. The app checks run with this
    // directory as CWD and VAULTLINE_REHEARSAL_DIR.
    // The rehearsal mirrors the PRODUCTION layout — the path map never
    // applies there — but the manifest lookup does (volumes restore
    // through their recorded capture path).
    let rehearsal_path_map: Vec<(String, String)> = app
        .restore
        .path_map
        .iter()
        .map(|entry| (entry.from.clone(), entry.to.clone()))
        .collect();
    let (files, databases, volumes) = execute_steps(
        app,
        &restored_root,
        Some(&run_dir),
        snapshot,
        &rehearsal_path_map,
        None,
    )?;

    let mut notes = vec![format!(
        "L6: rehearsed {} file(s), {} database(s), {} volume(s) under {}",
        files,
        databases.len(),
        volumes,
        run_dir.display()
    )];
    notes.extend(run_app_checks(app, &run_dir)?);
    Ok(notes)
}

/// The engine restore: full snapshot into an empty target directory.
/// Fails unless every file's content was restored (see
/// [`restore_outcome`]).
fn restic_restore(
    restic: &Restic,
    engine_snapshot_id: &str,
    repo: &str,
    password: &str,
    extra_envs: &[(String, String)],
    opts: &[String],
    target: &Path,
) -> Result<()> {
    restic_restore_including(
        restic,
        engine_snapshot_id,
        repo,
        password,
        extra_envs,
        opts,
        target,
        &[],
    )
}

/// [`restic_restore`] of only the `includes` paths (none: everything).
#[allow(clippy::too_many_arguments)]
fn restic_restore_including(
    restic: &Restic,
    engine_snapshot_id: &str,
    repo: &str,
    password: &str,
    extra_envs: &[(String, String)],
    opts: &[String],
    target: &Path,
    includes: &[String],
) -> Result<()> {
    let mut values = vec![target.display().to_string()];
    for path in includes {
        values.push("--include".to_string());
        values.push(path.clone());
    }
    let output = restic.run(
        &["restore", engine_snapshot_id, "--target"],
        &values,
        repo,
        password,
        extra_envs,
        opts,
    )?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    match restore_outcome(&stderr) {
        RestoreOutcome::MetadataOnly(count) => {
            // restic restores content first, metadata after; on Windows
            // the staging root's timestamp is always refused (Access is
            // denied), so a clean restore still exits 1 there.
            warn!(
                errors = count,
                "restic could not restore some file metadata (timestamps, attributes, ownership); the content was restored"
            );
            Ok(())
        }
        RestoreOutcome::DataErrors(errors) => Err(VaultlineError::new(
            ErrorKind::Operational,
            format!(
                "restic restore failed: {} file(s) or blob(s) could not be restored (first: {}). Nothing restored from this snapshot can be trusted — check the repository with `restic check --read-data`",
                errors.len(),
                errors[0]
            ),
        )),
        // No per-item errors: a whole-run failure (password, lock, missing
        // snapshot) — the engine's classification names it.
        RestoreOutcome::RunFailed => match output.status.code() {
            Some(code) => Err(crate::engine::classify_failure(code).into_error(&output.stderr)),
            None => Err(VaultlineError::new(
                ErrorKind::Operational,
                "restic was terminated by a signal",
            )),
        },
    }
}

#[derive(Debug, PartialEq)]
enum RestoreOutcome {
    /// Every reported error was file metadata, never content.
    MetadataOnly(usize),
    /// At least one item's content was not restored (the messages).
    DataErrors(Vec<String>),
    /// restic failed without per-item errors.
    RunFailed,
}

/// Classify a failed `restic restore` from its stderr. restic reports each
/// item as `ignoring error for <item>: <message>` (continuation lines
/// belong to the item above). Only messages known to concern metadata are
/// tolerated; any other message — a blob that fails to decrypt, a missing
/// pack, a write error — means content was lost.
fn restore_outcome(stderr: &str) -> RestoreOutcome {
    const METADATA: [&str; 8] = [
        "failed to restore timestamp",
        "error restoring creation time",
        "error restoring file attributes",
        "error restoring security descriptor",
        "error restoring extended attributes",
        "lchown",
        "chown",
        "failed to restore extended attribute",
    ];
    let mut metadata = 0usize;
    let mut data: Vec<String> = Vec::new();
    for line in stderr.lines() {
        let Some(rest) = line.trim().strip_prefix("ignoring error for ") else {
            continue;
        };
        // Match the message, never the item's path (a file may be called
        // "chown-notes.txt"); an entry without a message counts as data.
        let message = rest.split_once(": ").map(|(_, m)| m.to_ascii_lowercase());
        if message.is_some_and(|m| METADATA.iter().any(|known| m.contains(known))) {
            metadata += 1;
        } else {
            data.push(rest.trim().to_string());
        }
    }
    if !data.is_empty() {
        RestoreOutcome::DataErrors(data)
    } else if metadata > 0 {
        RestoreOutcome::MetadataOnly(metadata)
    } else {
        RestoreOutcome::RunFailed
    }
}

fn trim_root(path: &str) -> String {
    path.trim_start_matches('/').to_string()
}

fn file_source_paths(app: &Application, source: &str) -> Result<Vec<String>> {
    for s in &app.sources {
        if s.name == source {
            if let SourceKind::Files(files) = &s.kind {
                return Ok(files.paths.clone());
            }
            return Err(VaultlineError::new(
                ErrorKind::Operational,
                format!(
                    "restore step references \"{source}\", which is a {:?} source, not files",
                    std::mem::discriminant(&s.kind)
                ),
            ));
        }
    }
    Err(VaultlineError::new(
        ErrorKind::Operational,
        format!("no source named \"{source}\" in the definition"),
    ))
}

fn restore_database(
    app: &Application,
    snapshot: &BackupSnapshot,
    database: &str,
    target_database: Option<&str>,
    restored_root: &Path,
) -> Result<()> {
    let db = app
        .databases
        .iter()
        .find(|d| d.name == database)
        .ok_or_else(|| {
            VaultlineError::new(
                ErrorKind::Operational,
                format!("no database named \"{database}\" in the definition"),
            )
        })?;
    let dump = locate_dump(snapshot, db, restored_root)?;

    match db.kind {
        DatabaseType::Sqlite => {
            let target_path = target_database.ok_or_else(|| {
                VaultlineError::new(
                    ErrorKind::Config,
                    format!(
                        "restoring sqlite database \"{database}\" requires a target_database (the destination file path)"
                    ),
                )
            })?;
            copy_without_overwrite(&dump, Path::new(target_path))?;
            info!(database, target = target_path, "sqlite database restored");
        }
        DatabaseType::PostgreSql => {
            let DatabaseConnection::Url(secret) = &db.connection else {
                return Err(VaultlineError::new(
                    ErrorKind::Internal,
                    "postgresql database without a connection string source — this is a bug"
                        .to_string(),
                ));
            };
            let conninfo = crate::secret::resolve(secret, "the restore target connection")?;
            let parsed = crate::database::parse_conninfo(&conninfo)?;
            let sanitized = with_dbname(&parsed, target_database).sanitized();
            let pg_restore = locate_tool("VAULTLINE_PGRESTORE", "pg_restore")?;
            let mut command = crate::process::Cmd::new(&pg_restore);
            command.arg("--dbname").arg(&sanitized);
            // The passfile must match the connection pg_restore actually
            // makes — the TARGET database (pgpass matches per database).
            let auth =
                crate::database::PgPassfile::for_conninfo_targeting(&parsed, target_database)?;
            if let Some(passfile) = &auth {
                command.env("PGPASSFILE", passfile.path());
            }
            // The dump is streamed on stdin (mirroring pg_dump's stdout
            // capture) — the archive never appears in argv.
            let dump_bytes = std::fs::read(&dump).map_err(|e| {
                VaultlineError::with_source(
                    ErrorKind::Io,
                    format!("cannot read the dump {}", dump.display()),
                    e,
                )
            })?;
            let status = command
                .input(dump_bytes)
                .inherit_output()
                .output_or(|e| {
                    VaultlineError::with_source(
                        ErrorKind::Operational,
                        format!(
                            "cannot start pg_restore ({}): install it or set VAULTLINE_PGRESTORE",
                            pg_restore.display()
                        ),
                        e,
                    )
                })?
                .status;
            if !status.success() {
                return Err(VaultlineError::new(
                    ErrorKind::Operational,
                    format!("pg_restore failed for database \"{database}\""),
                ));
            }
            info!(database, "postgresql database restored via pg_restore");
        }
        DatabaseType::MySql | DatabaseType::MariaDb => {
            let DatabaseConnection::Url(secret) = &db.connection else {
                return Err(VaultlineError::new(
                    ErrorKind::Internal,
                    "mysql database without a connection string source — this is a bug".to_string(),
                ));
            };
            let conninfo = crate::secret::resolve(secret, "the restore target connection")?;
            let parsed = crate::database::parse_conninfo(&conninfo)?;
            let mysql = locate_tool("VAULTLINE_MYSQL", "mysql")?;
            let mut command = crate::process::Cmd::new(&mysql);
            if let Some(host) = &parsed.host {
                command.arg("--host").arg(host);
            }
            if let Some(port) = parsed.port {
                command.arg("--port").arg(port.to_string());
            }
            if let Some(user) = &parsed.user {
                command.arg("--user").arg(user);
            }
            if let Some(password) = &parsed.password {
                command.env("MYSQL_PWD", password);
            }
            if let Some(target) = target_database {
                command.arg(target);
            }
            let dump_bytes = std::fs::read(&dump).map_err(|e| {
                VaultlineError::with_source(ErrorKind::Io, "cannot read the dump", e)
            })?;
            let status = command
                .input(dump_bytes)
                .inherit_output()
                .output_or(|e| {
                    VaultlineError::with_source(
                        ErrorKind::Operational,
                        format!(
                            "cannot start mysql ({}): install it or set VAULTLINE_MYSQL",
                            mysql.display()
                        ),
                        e,
                    )
                })?
                .status;
            if !status.success() {
                return Err(VaultlineError::new(
                    ErrorKind::Operational,
                    format!("mysql restore failed for database \"{database}\""),
                ));
            }
            info!(database, "mysql database restored");
        }
    }
    Ok(())
}

/// The connection retargeted at the restore's target database (the
/// declared one when none is given); every other parameter is kept.
fn with_dbname(
    conn: &crate::database::ConnInfo,
    target: Option<&str>,
) -> crate::database::ConnInfo {
    let mut conn = conn.clone();
    if let Some(target) = target {
        conn.dbname = Some(target.to_string());
    }
    conn
}

fn refuse_overwrite(path: &Path) -> VaultlineError {
    VaultlineError::new(
        ErrorKind::Operational,
        format!(
            "refusing to overwrite existing file {} during promotion (remove it or choose another target)",
            path.display()
        ),
    )
}

/// Copy one file's content to a path that must not exist yet. The
/// exclusive create refuses an existing entry of any kind — a dangling
/// symlink included — in one step (no exists-then-copy gap) and never
/// writes through a link. The setuid, setgid and sticky bits are dropped:
/// a root restore must not mint privileged binaries from snapshot content.
pub(crate) fn copy_file_new(src: &Path, dst: &Path) -> Result<()> {
    let io = |what: &str, e: std::io::Error| {
        VaultlineError::with_source(
            ErrorKind::Io,
            format!("cannot copy {} to {}: {what}", src.display(), dst.display()),
            e,
        )
    };
    let mut reader = std::fs::File::open(src).map_err(|e| io("open the source", e))?;
    let mut writer = match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dst)
    {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            return Err(refuse_overwrite(dst));
        }
        Err(e) => return Err(io("create the destination", e)),
    };
    std::io::copy(&mut reader, &mut writer).map_err(|e| io("write", e))?;
    let source = reader
        .metadata()
        .map_err(|e| io("read the source mode", e))?;
    #[allow(unused_mut)]
    let mut permissions = source.permissions();
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        // Owner before mode: a chown can clear mode bits.
        unless_eperm(std::os::unix::fs::fchown(
            &writer,
            Some(source.uid()),
            Some(source.gid()),
        ))
        .map_err(|e| io("set the owner", e))?;
        permissions = std::fs::Permissions::from_mode(permissions.mode() & 0o777);
    }
    writer
        .set_permissions(permissions)
        .map_err(|e| io("set the mode", e))
}

/// Give a promoted directory the owner and mode the snapshot recorded, as
/// restic does: the owner where the system allows it, the mode without the
/// setuid, setgid and sticky bits. Called once the directory's entries are
/// written, so a read-only directory still receives them.
pub(crate) fn restore_dir_metadata(snapshot: &std::fs::Metadata, dest: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let io = |what: &str, e: std::io::Error| {
            VaultlineError::with_source(
                ErrorKind::Io,
                format!("cannot set the {what} of {}", dest.display()),
                e,
            )
        };
        unless_eperm(std::os::unix::fs::lchown(
            dest,
            Some(snapshot.uid()),
            Some(snapshot.gid()),
        ))
        .map_err(|e| io("owner", e))?;
        std::fs::set_permissions(
            dest,
            std::fs::Permissions::from_mode(snapshot.mode() & 0o777),
        )
        .map_err(|e| io("mode", e))?;
    }
    #[cfg(not(unix))]
    let _ = (snapshot, dest);
    Ok(())
}

/// A restore without root cannot give entries another user's owner; like
/// restic, it keeps its own then (EPERM), and fails on anything else.
#[cfg(unix)]
fn unless_eperm(result: std::io::Result<()>) -> std::io::Result<()> {
    match result {
        Err(e) if e.raw_os_error() == Some(libc::EPERM) => Ok(()),
        other => other,
    }
}

fn copy_without_overwrite(src: &Path, dst: &Path) -> Result<()> {
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent).map_err(|e| {
            VaultlineError::with_source(
                ErrorKind::Io,
                format!("cannot create {}", parent.display()),
                e,
            )
        })?;
    }
    copy_file_new(src, dst)
}

/// The restored dump of `db`: at the snapshot path recorded at backup time
/// (a user file with the same name elsewhere in the snapshot can never
/// stand in for it), or — for snapshots recorded before that path was — by
/// its file name.
fn locate_dump(snapshot: &BackupSnapshot, db: &Database, restored_root: &Path) -> Result<PathBuf> {
    let dump_name = match db.kind {
        DatabaseType::PostgreSql => format!("{}.dump", db.name),
        DatabaseType::MySql | DatabaseType::MariaDb => format!("{}.sql", db.name),
        DatabaseType::Sqlite => format!("{}.db", db.name),
    };
    let recorded = snapshot
        .database_metadata
        .iter()
        .find(|m| m.name == db.name)
        .and_then(|m| m.snapshot_path.as_deref());
    let found = match recorded {
        Some(path) => {
            let at = restored_root.join(trim_root(path));
            std::fs::symlink_metadata(&at)
                .is_ok_and(|m| m.is_file())
                .then_some(at)
        }
        None => find_file(restored_root, &dump_name),
    };
    found.ok_or_else(|| {
        VaultlineError::new(
            ErrorKind::Operational,
            format!(
                "the snapshot does not contain the dump \"{dump_name}\" — was the database captured when it was taken?"
            ),
        )
    })
}

/// Find a restored file by name. Never follows symlinks: a link inside a
/// snapshot can neither loop the search nor lead it out of the restore.
fn find_file(dir: &Path, name: &str) -> Option<PathBuf> {
    for entry in std::fs::read_dir(dir).ok()? {
        let entry = entry.ok()?;
        let path = entry.path();
        let file_type = entry.file_type().ok()?;
        if file_type.is_symlink() {
            continue;
        }
        if file_type.is_dir() {
            if let Some(found) = find_file(&path, name) {
                return Some(found);
            }
        } else if path.file_name().and_then(|n| n.to_str()) == Some(name) {
            return Some(path);
        }
    }
    None
}

fn locate_tool(env_name: &str, tool_name: &str) -> Result<PathBuf> {
    if let Some(bin) = std::env::var_os(env_name) {
        let path = PathBuf::from(bin);
        if !path.is_file() {
            return Err(VaultlineError::new(
                ErrorKind::Operational,
                format!(
                    "{env_name} points to {}, which does not exist",
                    path.display()
                ),
            ));
        }
        return Ok(path);
    }
    Ok(PathBuf::from(tool_name))
}

/// The restore-side checks (--verify): SQLite databases get integrity_check
/// with row counts against the RESTORED copy (the promoted target path,
/// not the live definition path — the 1.0-finalization finding); the
/// summary is returned for the report.
fn run_restore_checks(
    app: &Application,
    snapshot_id: &str,
    restored_databases: &RestoredDatabases,
) -> Result<Vec<String>> {
    let mut notes = Vec::new();
    for (db_name, restored_path) in restored_databases {
        let Some(db) = app.databases.iter().find(|d| &d.name == db_name) else {
            continue;
        };
        if db.kind != DatabaseType::Sqlite {
            notes.push(format!(
                "database \"{db_name}\": engine restore reported success (restore-side semantic checks for server engines arrive with verification L5)"
            ));
            continue;
        }
        let Some(target_path) = restored_path else {
            continue;
        };
        let sqlite3 = locate_tool("VAULTLINE_SQLITE3", "sqlite3")?;
        let output = crate::process::Cmd::new(&sqlite3)
            .arg(target_path)
            .arg("PRAGMA integrity_check;")
            .output_or(|e| {
                VaultlineError::with_source(
                    ErrorKind::Operational,
                    "cannot run sqlite3 for the restore check",
                    e,
                )
            })?;
        let out = String::from_utf8_lossy(&output.stdout);
        if !output.status.success() || !integrity_ok(&out) {
            return Err(VaultlineError::new(
                ErrorKind::Operational,
                format!(
                    "restore verification FAILED for database \"{db_name}\": integrity_check reported: {out}"
                ),
            ));
        }
        notes.push(format!("database \"{db_name}\": integrity_check ok"));
    }
    let _ = snapshot_id;
    Ok(notes)
}

pub fn run_verify(args: BackupVerifyArgs) -> Result<()> {
    let app = config::load(&args.config)?;
    let state_dir = crate::backup::state_dir()?;
    let lock = crate::backup::state_lock(&state_dir)?;
    // Which snapshot and policy: a selection error is a usage error, not
    // an operation, so it is not recorded.
    let (snapshot, view) = select_for(
        &State::load(&state_dir.join("state.json"))?,
        &app,
        &args.snapshot,
        args.policy.as_deref(),
    )?;
    crate::history::recorded(
        &lock,
        &state_dir,
        &app,
        "verify",
        Some(&view.policy),
        |finish| {
            finish.snapshot_ids.push(snapshot.id.clone());
            verify(&args, &app, &state_dir, finish)
        },
    )
}

/// The verification proper, under the state lock. `finish` records the
/// highest level proven, also when a higher one then fails.
fn verify(
    args: &BackupVerifyArgs,
    app: &Application,
    state_dir: &Path,
    finish: &mut vaultline_core::history::Finish,
) -> Result<()> {
    let state_path = state_dir.join("state.json");
    let mut state = State::load(&state_path)?;
    let (snapshot, app) = select_for(&state, app, &args.snapshot, args.policy.as_deref())?;

    let restic = Restic::locate()?;
    let password = resolve_password(&app)?;
    let repo = repo_url(&app)?;
    let extra_envs = storage_envs(&app)?;
    let storage_opts = restic_storage_opts(&app)?;

    // L3: the engine still has the snapshot we recorded.
    let engine_snapshots = restic.list_snapshots(&repo, &password, &extra_envs, &storage_opts)?;
    // restic's `snapshots --json` lists SHORT ids (8 chars); the state
    // records the full 64-char id — match by the full id's prefix.
    let engine_has_snapshot = engine_snapshots.iter().any(|line| {
        line.get("id")
            .and_then(|v| v.as_str())
            .is_some_and(|listed| {
                listed == snapshot.engine_snapshot.snapshot_id
                    || snapshot.engine_snapshot.snapshot_id.starts_with(listed)
            })
    });
    if !engine_has_snapshot {
        return Err(VaultlineError::categorized(
            ErrorKind::Operational,
            vaultline_core::error::Category::VerificationFailed,
            format!(
                "verification FAILED at L3: the engine no longer has snapshot {}",
                snapshot.engine_snapshot.snapshot_id
            ),
        ));
    }

    let mut checks = vec![format!(
        "L3: engine still holds snapshot {}",
        snapshot.engine_snapshot.snapshot_id
    )];
    let mut reached = vaultline_core::model::VerificationLevel::L3;
    finish.level_reached = Some(reached.to_number());

    let level = app.verification.level;

    // L4: restore files sources to scratch and compare content hashes
    // against the live files.
    if level >= vaultline_core::model::VerificationLevel::L4 {
        let scratch = tempfile::tempdir().map_err(|e| {
            VaultlineError::with_source(ErrorKind::Io, "cannot create the L4 scratch directory", e)
        })?;
        restic_restore(
            &restic,
            &snapshot.engine_snapshot.snapshot_id,
            &repo,
            &password,
            &extra_envs,
            &storage_opts,
            scratch.path(),
        )?;
        let mut matched = 0usize;
        let mut mismatches: Vec<String> = Vec::new();
        let mut missing_live: Vec<String> = Vec::new();
        for source in &app.sources {
            if let SourceKind::Files(files) = &source.kind {
                for path in &files.paths {
                    let live = Path::new(path);
                    if !live.exists() {
                        missing_live.push(path.clone());
                        continue;
                    }
                    let restored = scratch.path().join(trim_root(&snapshot_path_of(path)));
                    if !restored.exists() {
                        mismatches.push(format!("{path}: not present in the snapshot"));
                        continue;
                    }
                    // Source paths are directories or files; compare
                    // recursively — every file's content must match.
                    compare_paths(live, &restored, path, &mut matched, &mut mismatches)?;
                }
            }
        }
        let mut l4_notes = vec![format!("L4: {matched} file path(s) matched")];
        for m in &mismatches {
            l4_notes.push(format!("L4 mismatch: {m}"));
        }
        for m in &missing_live {
            l4_notes.push(format!(
                "L4 note: {m} no longer exists locally (cannot compare)"
            ));
        }
        checks.extend(l4_notes);
        reached = vaultline_core::model::VerificationLevel::L4;
        if !mismatches.is_empty() {
            return Err(VaultlineError::categorized(
                ErrorKind::Operational,
                vaultline_core::error::Category::VerificationFailed,
                format!(
                    "verification FAILED at L4: {} mismatch(es)",
                    mismatches.len()
                ),
            ));
        }
        finish.level_reached = Some(reached.to_number());
    }

    // L5: SQLite databases get a scratch restore + integrity_check + row
    // counts. Server engines: honest note (their rehearsal is the restore
    // command against a scratch instance).
    if level >= vaultline_core::model::VerificationLevel::L5 {
        for db in &app.databases {
            match db.kind {
                DatabaseType::Sqlite => {
                    let scratch = tempfile::tempdir().map_err(|e| {
                        VaultlineError::with_source(
                            ErrorKind::Io,
                            "cannot create the L5 scratch directory",
                            e,
                        )
                    })?;
                    restic_restore(
                        &restic,
                        &snapshot.engine_snapshot.snapshot_id,
                        &repo,
                        &password,
                        &extra_envs,
                        &storage_opts,
                        scratch.path(),
                    )?;
                    let dump = locate_dump(&snapshot, db, scratch.path())?;
                    let sqlite3 = locate_tool("VAULTLINE_SQLITE3", "sqlite3")?;
                    let check = crate::process::Cmd::new(&sqlite3)
                        .arg(&dump)
                        .arg("PRAGMA integrity_check;")
                        .output_or(|e| {
                            VaultlineError::with_source(
                                ErrorKind::Operational,
                                "cannot run sqlite3 for the L5 check",
                                e,
                            )
                        })?;
                    let out = String::from_utf8_lossy(&check.stdout);
                    if !check.status.success() || !integrity_ok(&out) {
                        return Err(VaultlineError::categorized(
                            ErrorKind::Operational,
                            vaultline_core::error::Category::VerificationFailed,
                            format!(
                                "verification FAILED at L5 for database \"{}\": {}",
                                db.name, out
                            ),
                        ));
                    }
                    checks.push(format!("L5: database \"{}\" integrity_check ok", db.name));
                }
                _ => {
                    checks.push(format!(
                        "L5 note: database \"{}\" rehearsal for {} engines is executed by `vaultline restore --verify` against a scratch instance; not run here",
                        db.name, db.kind.as_str()
                    ));
                }
            }
        }
        reached = vaultline_core::model::VerificationLevel::L5;
        finish.level_reached = Some(reached.to_number());
    }

    // The durability of verification: record the level reached so far
    // BEFORE attempting L6 — a rehearsal failure must not erase the L5
    // that was actually proven.
    record_reached(&mut state, &state_path, &app.name, &snapshot.id, reached);

    // L6: the full recovery rehearsal (ADR-006) — the policy's top level,
    // executed against the declared rehearsal root with the app checks.
    if level >= vaultline_core::model::VerificationLevel::L6 {
        checks.extend(run_rehearsal(
            &app,
            &snapshot,
            &restic,
            &repo,
            &password,
            &extra_envs,
            &storage_opts,
        )?);
        reached = vaultline_core::model::VerificationLevel::L6;
        finish.level_reached = Some(reached.to_number());
        record_reached(&mut state, &state_path, &app.name, &snapshot.id, reached);
    }

    metrics::emit_u64("verification_level_reached", reached.to_number() as u64);
    metrics::emit_u64("restore_rehearsals_run", 1);

    if args.json {
        crate::output::json(serde_json::json!({
            "snapshot": snapshot.id,
            "verification_level_reached": reached.to_number(),
            "checks": checks,
        }));
    } else {
        println!(
            "verification reached L{} for snapshot {}:",
            reached.to_number(),
            snapshot.id
        );
        for check in &checks {
            println!("  {check}");
        }
    }
    Ok(())
}

/// Raise a snapshot's recorded verification level (durably, only upward).
fn record_reached(
    state: &mut State,
    state_path: &Path,
    app_name: &str,
    snapshot_id: &str,
    reached: vaultline_core::model::VerificationLevel,
) {
    if let Some(recorded) = state
        .applications
        .get_mut(app_name)
        .and_then(|s| s.snapshots.iter_mut().find(|s| s.id == snapshot_id))
        && reached > recorded.integrity.highest_verified_level
    {
        recorded.integrity.highest_verified_level = reached;
        recorded.integrity.verified_at = Some(chrono::Utc::now());
        if let Err(e) = state.save(state_path) {
            warn!(error = %e, "cannot persist the verification record — the level reached this run is not recorded");
        }
    }
}

pub fn run_inspect(args: BackupInspectArgs) -> Result<()> {
    let app = config::load(&args.config)?;
    let state = State::load(&crate::backup::state_dir()?.join("state.json"))?;
    let (snapshot, _) = select_for(&state, &app, &args.snapshot, args.policy.as_deref())?;
    let snapshot = &snapshot;
    if args.json {
        crate::output::json(serde_json::to_value(snapshot).expect("snapshot serializes"));
    } else {
        println!(
            "{}",
            serde_json::to_string_pretty(snapshot).expect("serializes")
        );
    }
    Ok(())
}

/// Compare a live path against its restored counterpart, recursively.
/// Every file's content must hash identically; directories are walked.
fn compare_paths(
    live: &Path,
    restored: &Path,
    label: &str,
    matched: &mut usize,
    mismatches: &mut Vec<String>,
) -> Result<()> {
    if live.is_dir() {
        for entry in std::fs::read_dir(live).map_err(|e| {
            VaultlineError::with_source(
                ErrorKind::Io,
                format!("cannot read {} for comparison", live.display()),
                e,
            )
        })? {
            let entry = entry.map_err(|e| {
                VaultlineError::with_source(ErrorKind::Io, "cannot read directory entry", e)
            })?;
            let name = entry.file_name();
            let sub_live = entry.path();
            let sub_restored = restored.join(&name);
            let sub_label = format!("{}/{}", label.trim_end_matches('/'), name.to_string_lossy());
            if !sub_restored.exists() {
                mismatches.push(format!("{sub_label}: not present in the snapshot"));
                continue;
            }
            compare_paths(&sub_live, &sub_restored, &sub_label, matched, mismatches)?;
        }
        Ok(())
    } else {
        if file_hash(live)? == file_hash(restored)? {
            *matched += 1;
        } else {
            mismatches.push(format!("{label}: content differs"));
        }
        Ok(())
    }
}

/// A stable content hash (std only; comparison-grade, not cryptographic).
fn file_hash(path: &Path) -> Result<u64> {
    use std::hash::{Hash, Hasher};
    let bytes = std::fs::read(path).map_err(|e| {
        VaultlineError::with_source(
            ErrorKind::Io,
            format!("cannot read {} for comparison", path.display()),
            e,
        )
    })?;
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut hasher);
    Ok(hasher.finish())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_path_translation_windows_drive() {
        // The translation is platform-independent: a Windows-form path
        // maps to the stored /C/... form on EVERY host, and a Unix path
        // passes through — that is what lets a snapshot made on one OS
        // be located on another.
        assert_eq!(snapshot_path_of("C:/Users/me/data"), "/C/Users/me/data");
        assert_eq!(snapshot_path_of(r"C:\Users\me\data"), "/C/Users/me/data");
        assert_eq!(snapshot_path_of("/srv/app/data"), "/srv/app/data");
    }

    #[test]
    fn path_map_longest_prefix_wins_and_later_entries_break_ties() {
        let map = vec![
            ("/srv".to_string(), "C:/srv".to_string()),
            ("/srv/app".to_string(), "D:/app".to_string()),
        ];
        assert_eq!(apply_path_map("/srv/app/uploads", &map), "D:/app/uploads");
        assert_eq!(apply_path_map("/srv/other", &map), "C:/srv/other");
        assert_eq!(apply_path_map("/opt/x", &map), "/opt/x");

        // Ties go to the LATER entry (CLI entries come last).
        let tie = vec![
            ("/srv".to_string(), "C:/srv".to_string()),
            ("/srv".to_string(), "E:/srv".to_string()),
        ];
        assert_eq!(apply_path_map("/srv/app", &tie), "E:/srv/app");

        // An exact match replaces the whole path; an empty map changes
        // nothing.
        let exact = vec![("/srv/app".to_string(), "F:/app".to_string())];
        assert_eq!(apply_path_map("/srv/app", &exact), "F:/app");
        assert_eq!(apply_path_map("/srv/app", &[]), "/srv/app");
    }

    #[test]
    fn integrity_check_passes_only_on_exactly_ok() {
        assert!(integrity_ok("ok\n"));
        assert!(integrity_ok("ok\r\n"));
        assert!(!integrity_ok(
            "*** in database main ***\nPage 5: btree page is broken\n"
        ));
        assert!(!integrity_ok("row 3 missing from index ok_idx\n"));
        assert!(!integrity_ok(""));
        assert!(!integrity_ok("ok\nok\n"));
    }

    #[test]
    fn volume_restore_containers_use_the_declared_image() {
        // Audit M9: both restore containers were hardcoded to alpine.
        let list = volume_list_argv("data", "registry.lan/busybox:1");
        assert_eq!(list[3], "data:/vaultline-out:ro");
        assert_eq!(list[4], "registry.lan/busybox:1");
        let copy = volume_copy_argv("data", "/tmp/snap", "registry.lan/busybox:1");
        assert_eq!(copy[3], "data:/vaultline-out:rw");
        assert_eq!(copy[5], "/tmp/snap:/vaultline-src:ro");
        assert_eq!(copy[6], "registry.lan/busybox:1");
        assert!(!list.iter().chain(&copy).any(|a| a == "alpine"));
    }

    #[test]
    fn bare_volume_names_are_docker_volumes_and_paths_are_directories() {
        // Decided without docker: a fresh host has no volume to inspect.
        assert!(is_docker_volume_name("thornwa_data"));
        assert!(!is_docker_volume_name("/srv/thornwa/data"));
        assert!(!is_docker_volume_name(r"D:\\data"));
        let dir = tempfile::tempdir().expect("tempdir");
        let existing = dir.path().join("plain");
        std::fs::create_dir(&existing).expect("dir");
        // An existing relative-looking path is a directory, as at capture.
        assert!(!is_docker_volume_name(existing.to_str().expect("utf8")));
    }

    #[test]
    fn path_map_matches_whole_path_components_only() {
        // Audit M10: a raw string prefix rewrote a sibling directory.
        let map = vec![("/srv/app".to_string(), "D:/app".to_string())];
        assert_eq!(
            apply_path_map("/srv/application/x", &map),
            "/srv/application/x"
        );
        assert_eq!(apply_path_map("/srv/app2", &map), "/srv/app2");
        assert_eq!(apply_path_map("/srv/app/x", &map), "D:/app/x");
        // Windows separators count as boundaries too.
        let win = vec![(r"C:\data".to_string(), "/mnt/data".to_string())];
        assert_eq!(
            apply_path_map(r"C:\data\uploads", &win),
            r"/mnt/data\uploads"
        );
        assert_eq!(apply_path_map(r"C:\database", &win), r"C:\database");
        // A prefix that ends in a separator (a root) matches what follows.
        let root = vec![("/".to_string(), "E:/".to_string())];
        assert_eq!(apply_path_map("/srv/app", &root), "E:/srv/app");
    }

    #[test]
    fn copy_tree_into_never_follows_symlinks() {
        let dir = tempfile::tempdir().expect("tempdir");
        let src = dir.path().join("src");
        std::fs::create_dir_all(&src).expect("src dir");
        std::fs::write(src.join("real.txt"), "real content").expect("real file");

        // The secret lives OUTSIDE the tree; the link points at it.
        let secret = dir.path().join("secret.txt");
        std::fs::write(&secret, "TOP-SECRET").expect("secret");
        let link = src.join("leak");
        #[cfg(unix)]
        let created = std::os::unix::fs::symlink(&secret, &link);
        #[cfg(windows)]
        let created = std::os::windows::fs::symlink_file(&secret, &link);
        if created.is_err() {
            eprintln!("skipping: this host cannot create symlinks");
            return;
        }

        let dst = dir.path().join("dst");
        copy_tree_into(&src, &dst).expect("copy");

        // The destination contains the real file and a LINK — never the
        // secret's bytes.
        fn contains(dir: &Path, needle: &str) -> bool {
            let Ok(entries) = std::fs::read_dir(dir) else {
                return false;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_symlink() {
                    continue;
                }
                if path.is_dir() {
                    if contains(&path, needle) {
                        return true;
                    }
                } else if std::fs::read_to_string(&path)
                    .map(|c| c.contains(needle))
                    .unwrap_or(false)
                {
                    return true;
                }
            }
            false
        }
        assert!(!contains(&dst, "TOP-SECRET"), "the secret leaked");
        let dst_link = dst.join("leak");
        assert!(
            std::fs::symlink_metadata(&dst_link)
                .expect("link metadata")
                .file_type()
                .is_symlink(),
            "the link must be recreated as a link"
        );
    }

    #[test]
    fn copy_tree_into_refuses_overwrites() {
        let dir = tempfile::tempdir().expect("tempdir");
        let src = dir.path().join("src");
        let dst = dir.path().join("dst");
        std::fs::create_dir_all(&src).expect("src");
        std::fs::write(src.join("a.txt"), "a").expect("a");
        std::fs::create_dir_all(&dst).expect("dst");
        std::fs::write(dst.join("a.txt"), "old").expect("existing");

        let err = copy_tree_into(&src, &dst).expect_err("collision");
        assert!(err.to_string().contains("refusing to overwrite"));
        assert_eq!(
            std::fs::read_to_string(dst.join("a.txt")).expect("read"),
            "old"
        );
    }

    /// restic 0.20's real stderr (paths shortened): the Windows staging
    /// root's timestamp is metadata; a blob that fails to decrypt is lost
    /// content and must fail the restore (audit H1).
    #[test]
    fn restore_outcome_tolerates_only_metadata_errors() {
        let metadata_only = "ignoring error for \\C\\Users: failed to restore timestamp of \"C:\\\\stage\\\\C\\\\Users\": Access is denied.\nFatal: There were 1 errors\n";
        assert_eq!(
            restore_outcome(metadata_only),
            RestoreOutcome::MetadataOnly(1)
        );

        let corrupt = "ignoring error for \\C\\data\\big.bin: decrypting blob <data/4ff01abd> from pack 8a02 failed: ciphertext verification failed\n\
            ignoring error for \\C\\data\\big.bin: error restoring creation time for: C:\\stage\\C\\data\\big.bin: The system cannot find the file specified.\n\
            error restoring file attributes for: C:\\stage\\C\\data\\big.bin: The system cannot find the file specified.\n\
            ignoring error for \\C\\Users: failed to restore timestamp of \"C:\\\\stage\": Access is denied.\n\
            Fatal: There were 3 errors\n";
        match restore_outcome(corrupt) {
            RestoreOutcome::DataErrors(errors) => {
                assert_eq!(errors.len(), 1, "{errors:?}");
                assert!(errors[0].contains("decrypting blob"), "{errors:?}");
            }
            other => panic!("a decrypt failure is a data error, got {other:?}"),
        }

        // Unix ownership errors (a non-root restore) are metadata too.
        assert_eq!(
            restore_outcome(
                "ignoring error for /srv/a: lchown /t/srv/a: operation not permitted\n"
            ),
            RestoreOutcome::MetadataOnly(1)
        );
        // The path never decides: a file named like a metadata error whose
        // content failed is still a data error.
        assert!(matches!(
            restore_outcome("ignoring error for /srv/chown-notes.txt: pack 1234 not found\n"),
            RestoreOutcome::DataErrors(_)
        ));
        // No per-item errors at all: the run itself failed.
        assert_eq!(
            restore_outcome("Fatal: wrong password or no key found\n"),
            RestoreOutcome::RunFailed
        );
    }

    /// Audit H7: a dangling symlink at the destination must not be written
    /// through (exists() is false for it, so the old check let fs::copy
    /// follow it out of the target).
    #[cfg(unix)]
    #[test]
    fn promotion_never_writes_through_a_dangling_symlink() {
        let dir = tempfile::tempdir().expect("tempdir");
        let src = dir.path().join("src");
        let dst = dir.path().join("dst");
        std::fs::create_dir_all(&src).expect("src");
        std::fs::create_dir_all(&dst).expect("dst");
        std::fs::write(src.join("job"), "planted").expect("file");
        let outside = dir.path().join("outside-the-target");
        std::os::unix::fs::symlink(&outside, dst.join("job")).expect("dangling link");

        let err = copy_tree_into(&src, &dst).expect_err("occupied by a link");
        assert!(err.to_string().contains("refusing to overwrite"), "{err}");
        assert!(!outside.exists(), "the link target must never be created");
    }

    /// Audit H7: setuid/setgid/sticky bits never survive promotion.
    #[cfg(unix)]
    #[test]
    fn promotion_drops_setuid_setgid_and_sticky_bits() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().expect("tempdir");
        let src = dir.path().join("src");
        let dst = dir.path().join("dst");
        std::fs::create_dir_all(&src).expect("src");
        let file = src.join("tool");
        std::fs::write(&file, "#!/bin/sh\n").expect("file");
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o7755)).expect("chmod");
        assert_eq!(
            std::fs::metadata(&file).expect("stat").permissions().mode() & 0o7000,
            0o7000,
            "fixture: the special bits are set on the source"
        );

        copy_tree_into(&src, &dst).expect("copy");
        let mode = std::fs::metadata(dst.join("tool"))
            .expect("stat")
            .permissions()
            .mode();
        assert_eq!(mode & 0o7000, 0, "special bits dropped: {mode:o}");
        assert_eq!(mode & 0o777, 0o755, "ordinary bits kept: {mode:o}");
    }

    /// A source path the snapshot stores as a symlink is refused, never
    /// followed into the restore host's own files.
    #[cfg(unix)]
    #[test]
    fn promotion_refuses_a_symlinked_source_root() {
        let dir = tempfile::tempdir().expect("tempdir");
        let live = dir.path().join("live");
        std::fs::create_dir_all(&live).expect("live");
        std::fs::write(live.join("host-secret"), "x").expect("file");
        let src = dir.path().join("uploads");
        std::os::unix::fs::symlink(&live, &src).expect("link");

        let dst = dir.path().join("dst");
        let err = copy_tree_into(&src, &dst).expect_err("symlinked root");
        assert!(err.to_string().contains("as a symlink"), "{err}");
        assert!(!dst.join("host-secret").exists());
    }

    #[test]
    fn copy_tree_into_copies_nested_content() {
        let dir = tempfile::tempdir().expect("tempdir");
        let src = dir.path().join("src");
        let dst = dir.path().join("dst");
        std::fs::create_dir_all(src.join("sub")).expect("src");
        std::fs::write(src.join("sub/b.txt"), "b").expect("b");
        let copied = copy_tree_into(&src, &dst).expect("copy");
        assert_eq!(copied, 1);
        assert_eq!(
            std::fs::read_to_string(dst.join("sub/b.txt")).expect("read"),
            "b"
        );
    }

    #[test]
    fn retargeting_swaps_the_dbname_in_both_forms_and_keeps_the_rest() {
        use crate::database::parse_conninfo;
        let swap =
            |c: &str| with_dbname(&parse_conninfo(c).expect("parse"), Some("new")).sanitized();
        assert_eq!(
            swap("postgresql://user:pw@host:5432/old"),
            "postgresql://user@host:5432/new"
        );
        assert_eq!(
            swap("postgresql://user@host/old?sslmode=require"),
            "postgresql://user@host/new?sslmode=require"
        );
        assert_eq!(
            swap("host=h port=1 dbname=old user=u application_name='a b'"),
            "host=h port=1 user=u dbname=new application_name='a b'"
        );
        let keep = with_dbname(&parse_conninfo("host=h dbname=old").expect("parse"), None);
        assert_eq!(keep.sanitized(), "host=h dbname=old");
    }

    #[test]
    fn parse_url_accepts_host_port_path_and_defaults() {
        let url = parse_url("http://127.0.0.1:8080/health").expect("parse");
        assert_eq!(url.host, "127.0.0.1");
        assert_eq!(url.port, 8080);
        assert_eq!(url.path, "/health");
        let url = parse_url("http://example.com").expect("parse");
        assert_eq!(url.port, 80);
        assert_eq!(url.path, "/");
        assert!(parse_url("ftp://nope").is_err());
    }

    #[test]
    fn https_health_endpoints_are_refused_not_probed_as_plain_http() {
        // Audit M8: https://host/x used to become plain HTTP on port 80.
        let err = parse_url("https://app.example.com/health")
            .err()
            .expect("refused");
        assert!(
            err.message.contains("https is not supported"),
            "{}",
            err.message
        );
        let err = wait_healthy("https://127.0.0.1:1/health", Duration::from_secs(5))
            .expect_err("refused before probing");
        assert!(
            err.message.contains("https is not supported"),
            "{}",
            err.message
        );
    }

    #[test]
    fn a_health_probe_never_outlives_its_deadline_on_a_silent_host() {
        // Audit M8: connect had no timeout. A listener that never answers
        // stands in for a black-holed host: the read bound applies, and a
        // non-routable address exercises the connect bound.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let started = Instant::now();
        let err = wait_healthy(&format!("http://127.0.0.1:{port}/"), Duration::from_secs(1))
            .expect_err("silent endpoint is unhealthy");
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "{:?}",
            started.elapsed()
        );
        assert!(
            err.message.contains("did not become healthy"),
            "{}",
            err.message
        );
        drop(listener);

        // 10.255.255.1 is not routed on CI runners or here: connect must
        // give up at the probe bound instead of the OS default.
        let started = Instant::now();
        let _ = wait_healthy("http://10.255.255.1:9/", Duration::from_secs(1));
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "{:?}",
            started.elapsed()
        );
    }

    #[test]
    fn selector_prefers_exact_then_unique_prefix() {
        use chrono::DateTime;
        let mut state = State::new();
        let snap = |id: &str| BackupSnapshot {
            id: id.to_string(),
            application: "thornwa".to_string(),
            timestamp: DateTime::parse_from_rfc3339("2026-09-07T10:00:00Z")
                .expect("rfc3339")
                .to_utc(),
            source_manifest: vaultline_core::model::SourceManifest { entries: vec![] },
            database_metadata: vec![],
            configuration_metadata: vaultline_core::model::ConfigMetadata {
                note: "full capture declared".to_string(),
            },
            engine_snapshot: vaultline_core::model::EngineSnapshotRef {
                engine: "restic".to_string(),
                snapshot_id: "abc".to_string(),
            },
            integrity: vaultline_core::model::IntegrityInfo {
                engine_verified: true,
                highest_verified_level: vaultline_core::model::VerificationLevel::L1,
                verified_at: None,
            },
            restore_metadata: vaultline_core::model::RestoreMetadata {
                reconstructs: vec![],
            },
            incomplete: Vec::new(),
            completeness_unknown: false,
            policy: "default".to_string(),
        };
        state.record_snapshot("thornwa", snap("thornwa-111"));
        state.record_snapshot("thornwa", snap("thornwa-222"));

        assert_eq!(
            select_snapshot(&state, "thornwa", "latest", None)
                .expect("latest")
                .id,
            "thornwa-222"
        );
        assert_eq!(
            select_snapshot(&state, "thornwa", "thornwa-111", None)
                .expect("full")
                .id,
            "thornwa-111"
        );
        assert_eq!(
            select_snapshot(&state, "thornwa", "thornwa-2", None)
                .expect("prefix")
                .id,
            "thornwa-222"
        );
        assert!(
            select_snapshot(&state, "thornwa", "thornwa-", None).is_err(),
            "ambiguous"
        );
        assert!(
            select_snapshot(&state, "thornwa", "nope", None).is_err(),
            "not found"
        );
        assert!(
            select_snapshot(&state, "other", "latest", None).is_err(),
            "no app"
        );
    }
}
