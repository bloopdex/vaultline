//! Rebuilding host state from the repository (D-1, DECISIONS §2).
//!
//! `vaultline state rebuild` lists the application's tagged snapshots,
//! reads each manifest back with `restic dump` (the `ls` walk is the
//! fallback), validates it against the tags, and records every snapshot
//! the state does not know yet. It never deletes or forgets anything.
//! `backup run` runs the same discovery (without the costly fallback) to
//! adopt a snapshot a crashed run left unrecorded.

use std::collections::HashSet;
use std::path::PathBuf;

use chrono::{DateTime, Utc};
use clap::{Args, Subcommand};
use serde_json::{Value, json};
use tracing::{info, warn};

use vaultline_core::config;
use vaultline_core::error::{Category, ErrorKind, Result, VaultlineError};
use vaultline_core::manifest::{ManifestProblem, RepositoryManifest, tag_value};
use vaultline_core::model::BackupSnapshot;
use vaultline_core::state::State;

use crate::backup::{
    repo_url, resolve_password, restic_storage_opts, state_dir, state_lock, storage_envs,
};
use crate::engine::Restic;

#[derive(Args)]
pub struct StateArgs {
    #[command(subcommand)]
    pub command: StateCommand,
}

#[derive(Subcommand)]
pub enum StateCommand {
    /// Rebuild this host's state from the repository: every tagged
    /// snapshot whose manifest can be read is recorded (nothing is ever
    /// deleted). For a new host, or after losing the state directory.
    Rebuild(StateRebuildArgs),
}

#[derive(Args)]
pub struct StateRebuildArgs {
    #[arg(long, default_value = "vaultline.yml")]
    pub config: PathBuf,
    /// Machine-readable report on stdout.
    #[arg(long)]
    pub json: bool,
}

/// One tagged snapshot whose manifest could not be used.
#[derive(Debug, Clone)]
pub struct Problem {
    pub engine_id: String,
    pub kind: &'static str,
    pub reason: String,
}

/// The discovery result.
#[derive(Debug, Default)]
pub struct Discovery {
    pub recovered: Vec<BackupSnapshot>,
    pub already_known: usize,
    pub problems: Vec<Problem>,
    /// Engine ids of every tagged snapshot listed.
    pub tagged_engine_ids: HashSet<String>,
}

/// Discover the tagged snapshots of `app` that `known` (Vaultline ids)
/// does not hold. `ls_fallback` enables the tree walk for a missing or
/// stale `vl-manifest` tag.
#[allow(clippy::too_many_arguments)]
pub fn discover(
    restic: &Restic,
    app: &str,
    repo: &str,
    password: &str,
    extra_envs: &[(String, String)],
    opts: &[String],
    known: &HashSet<String>,
    ls_fallback: bool,
) -> Result<Discovery> {
    let mut found = Discovery::default();
    for listed in restic.list_tagged(app, repo, password, extra_envs, opts)? {
        let Some(engine_id) = listed.get("id").and_then(Value::as_str).map(str::to_string) else {
            continue;
        };
        found.tagged_engine_ids.insert(engine_id.clone());
        let tags: Vec<String> = listed
            .get("tags")
            .and_then(Value::as_array)
            .map(|t| {
                t.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        if tag_value(&tags, "vl-id").is_some_and(|id| known.contains(id)) {
            found.already_known += 1;
            continue;
        }
        let time = listed
            .get("time")
            .and_then(Value::as_str)
            .and_then(|t| DateTime::parse_from_rfc3339(t).ok())
            .map(|t| t.with_timezone(&Utc));
        let mut problem = |kind: &'static str, reason: String| {
            found.problems.push(Problem {
                engine_id: engine_id.clone(),
                kind,
                reason,
            })
        };
        let Some(time) = time else {
            problem(
                "corrupt",
                "the engine listing has no readable time".to_string(),
            );
            continue;
        };
        let dump = |path: &str| restic.dump(&engine_id, path, repo, password, extra_envs, opts);
        let mut bytes = tag_value(&tags, "vl-manifest").and_then(|p| dump(p).ok());
        if bytes.is_none() && ls_fallback {
            match restic.find_manifest_path(&engine_id, repo, password, extra_envs, opts) {
                Ok(Some(path)) => bytes = dump(&path).ok(),
                Ok(None) => {}
                Err(e) => warn!(snapshot = engine_id, error = %e, "cannot list the snapshot"),
            }
        }
        let Some(bytes) = bytes else {
            problem(
                "orphaned",
                "tagged by Vaultline, but its manifest cannot be read".to_string(),
            );
            continue;
        };
        match RepositoryManifest::parse(&bytes).and_then(|m| m.check_tags(&tags).map(|()| m)) {
            Ok(manifest) => found
                .recovered
                .push(manifest.into_snapshot(engine_id.clone(), time)),
            Err(ManifestProblem::Unsupported(schema)) => problem(
                "unsupported",
                format!("manifest schema {schema} is newer than this Vaultline"),
            ),
            Err(other @ ManifestProblem::Corrupt(_)) => problem("corrupt", other.to_string()),
        }
    }
    Ok(found)
}

/// Record recovered snapshots, keeping each application's list in time
/// order (`latest` is the last element).
pub fn adopt(state: &mut State, app: &str, recovered: Vec<BackupSnapshot>) {
    let entry = state.applications.entry(app.to_string()).or_default();
    entry.snapshots.extend(recovered);
    entry.snapshots.sort_by_key(|s| s.timestamp);
}

pub fn run_state(args: StateArgs) -> Result<()> {
    match args.command {
        StateCommand::Rebuild(args) => run_rebuild(args),
    }
}

fn run_rebuild(args: StateRebuildArgs) -> Result<()> {
    let app = config::load(&args.config)?;
    let state_dir = state_dir()?;
    let lock = state_lock(&state_dir)?;
    crate::history::recorded(&lock, &state_dir, &app, "rebuild", None, |finish| {
        rebuild(&args, &app, &state_dir, finish)
    })
}

/// The rebuild proper, under the state lock.
fn rebuild(
    args: &StateRebuildArgs,
    app: &vaultline_core::model::Application,
    state_dir: &std::path::Path,
    finish: &mut vaultline_core::history::Finish,
) -> Result<()> {
    let restic = Restic::locate()?;
    let password = resolve_password(app)?;
    let repo = repo_url(app)?;
    let extra_envs = storage_envs(app)?;
    let opts = restic_storage_opts(app)?;
    let state_path = state_dir.join("state.json");
    let mut state = State::load(&state_path)?;

    let known_snapshots = state
        .applications
        .get(&app.name)
        .map(|a| a.snapshots.clone())
        .unwrap_or_default();
    let known: HashSet<String> = known_snapshots.iter().map(|s| s.id.clone()).collect();
    let found = discover(
        &restic,
        &app.name,
        &repo,
        &password,
        &extra_envs,
        &opts,
        &known,
        true,
    )?;
    // Recorded snapshots the repository no longer holds (gone), and 2.x
    // snapshots without tags (legacy): reported, never removed.
    let engine_ids: HashSet<String> = restic
        .list_snapshots_no_lock(&repo, &password, &extra_envs, &opts)?
        .iter()
        .filter_map(|s| s.get("id").and_then(Value::as_str).map(str::to_string))
        .collect();
    let mut gone = Vec::new();
    let mut legacy = Vec::new();
    for s in &known_snapshots {
        let engine = &s.engine_snapshot.snapshot_id;
        let held = engine_ids
            .iter()
            .any(|id| id == engine || id.starts_with(engine.as_str()));
        if !held {
            gone.push(s.id.clone());
        } else if !found
            .tagged_engine_ids
            .iter()
            .any(|id| id.starts_with(engine.as_str()))
        {
            legacy.push(s.id.clone());
        }
    }

    let restored: Vec<String> = found.recovered.iter().map(|s| s.id.clone()).collect();
    finish.snapshot_ids = restored.clone();
    if !found.recovered.is_empty() {
        adopt(&mut state, &app.name, found.recovered);
        state.save(&state_path)?;
    }
    info!(
        restored = restored.len(),
        already_known = found.already_known,
        problems = found.problems.len(),
        "state rebuild finished"
    );

    let problems: Vec<Value> = found
        .problems
        .iter()
        .map(|p| json!({"engine_snapshot": p.engine_id, "state": p.kind, "reason": p.reason}))
        .collect();
    if args.json {
        crate::output::json(json!({
            "application": app.name,
            "restored": restored,
            "already_known": found.already_known,
            "problems": problems,
            "gone": gone,
            "legacy": legacy,
        }));
    } else {
        println!(
            "state rebuild for {}: {} snapshot(s) restored, {} already known",
            app.name,
            restored.len(),
            found.already_known
        );
        for id in &restored {
            println!("RESTORED\t{id}");
        }
        for p in &found.problems {
            println!("{}\t{}\t{}", p.kind.to_uppercase(), p.engine_id, p.reason);
        }
        for id in &gone {
            println!("GONE\t{id}\tthe repository no longer holds this recorded snapshot");
        }
        for id in &legacy {
            println!("LEGACY\t{id}\ta 2.x snapshot, restorable through this state only");
        }
        if !restored.is_empty() {
            println!(
                "rebuilt snapshots start at verification L1 with completeness unknown: run `vaultline backup verify latest` to raise them"
            );
        }
    }
    if found.problems.is_empty() {
        Ok(())
    } else {
        Err(VaultlineError::categorized(
            ErrorKind::Operational,
            Category::Partial,
            format!(
                "{} tagged snapshot(s) could not be rebuilt (orphaned, corrupt or unsupported manifests); nothing was deleted",
                found.problems.len()
            ),
        ))
    }
}
