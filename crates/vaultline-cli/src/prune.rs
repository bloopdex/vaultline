//! `vaultline backup prune` — retention enforcement with per-snapshot
//! explanations (the design philosophy: retention decisions state their
//! reason). Safe by default: without `--apply` nothing changes — the plan
//! prints, every decision with its reasons. With `--apply`, the recorded
//! snapshots the plan forgets are forgotten from the engine
//! (cross-checked against the engine's listing first — never blind),
//! the forget is recorded in the state file, and `restic prune` reclaims
//! the space. `restic prune` runs only when there is something to reclaim:
//! snapshots forgotten now, or an earlier reclamation that did not finish
//! (recorded as pending, ADR-012). It is a full repository scan under an
//! exclusive lock, so it is never run for nothing.

use std::path::PathBuf;

use chrono::Utc;
use tracing::{info, warn};

use vaultline_core::config;
use vaultline_core::error::{ErrorKind, Result, VaultlineError};
use vaultline_core::retention::{RetentionAction, plan};
use vaultline_core::state::{PruneRecord, State};

use crate::backup::{
    repo_url, resolve_password, restic_storage_opts, state_dir, state_lock, storage_envs,
};
use crate::engine::Restic;
use crate::metrics;

#[derive(clap::Args)]
pub struct BackupPruneArgs {
    #[arg(long, default_value = "vaultline.yml")]
    pub config: PathBuf,

    /// Apply the plan: forget the snapshots the policy does not keep and
    /// reclaim their space with `restic prune` (also retried when an
    /// earlier reclamation did not finish). Without this flag nothing
    /// changes.
    #[arg(long)]
    pub apply: bool,

    /// Machine-readable result on stdout (exit code unchanged).
    #[arg(long)]
    pub json: bool,
}

pub fn run_prune(args: BackupPruneArgs) -> Result<()> {
    let app = config::load(&args.config)?;
    let state_dir = state_dir()?;
    let _lock = state_lock(&state_dir)?;
    let state_path = state_dir.join("state.json");
    let state = State::load(&state_path)?;
    let snapshots = state
        .applications
        .get(&app.name)
        .map(|s| s.snapshots.as_slice())
        .unwrap_or(&[]);
    let operations = state.applications.get(&app.name).map(|s| &s.operations);

    if snapshots.is_empty() {
        println!("no snapshots recorded for {} — nothing to prune", app.name);
        return Ok(());
    }

    let decisions = plan(snapshots, &app.retention);
    let forget_count = decisions
        .iter()
        .filter(|d| d.action == RetentionAction::Forget)
        .count();
    let kept_count = decisions.len() - forget_count;

    if args.json {
        println!(
            "{}",
            serde_json::to_string(&serde_json::json!({
                "plan": decisions,
                "kept": kept_count,
                "to_forget": forget_count,
                "applied": args.apply,
            }))
            .expect("decisions serialize")
        );
    } else {
        for decision in &decisions {
            let verb = if decision.is_kept() { "KEEP" } else { "FORGET" };
            println!(
                "{verb}\t{}\t{}\t{}",
                decision.snapshot_id,
                decision.timestamp.to_rfc3339(),
                decision.reasons.join("; "),
            );
        }
        println!(
            "policy keeps {kept_count} of {} recorded snapshot(s)",
            decisions.len()
        );
    }

    metrics::emit_u64("prune_runs", 1);
    metrics::emit_u64("prune_snapshots_kept", kept_count as u64);
    metrics::emit_u64("prune_snapshots_forgotten", forget_count as u64);

    if !args.apply {
        // stdout is the machine channel in --json mode — the dry-run note
        // goes to stderr there, never into the payload.
        let mut note = format!(
            "dry run — nothing changed. Re-run with --apply to forget {forget_count} snapshot(s) and reclaim repository space."
        );
        if operations.is_some_and(|o| o.reclaim_pending()) {
            note.push_str(
                " An earlier applied prune did not finish reclaiming space; --apply retries it.",
            );
        }
        if args.json {
            eprintln!("{note}");
        } else {
            println!("{note}");
        }
        return Ok(());
    }

    // Apply: cross-check the engine first — forget only ids the engine
    // still holds (an id already gone is noted, not sent to `forget`).
    let restic = Restic::locate()?;
    let password = resolve_password(&app)?;
    let repo = repo_url(&app)?;
    let extra_envs = storage_envs(&app)?;
    let storage_opts = restic_storage_opts(&app)?;
    let engine_snapshots = restic.list_snapshots(&repo, &password, &extra_envs, &storage_opts)?;
    let engine_has = |full_id: &str| {
        engine_snapshots.iter().any(|line| {
            line.get("id")
                .and_then(|v| v.as_str())
                .is_some_and(|listed| listed == full_id || full_id.starts_with(listed))
        })
    };

    let mut forgotten: Vec<String> = Vec::new();
    let mut engine_ids: Vec<String> = Vec::new();
    for decision in &decisions {
        if decision.action != RetentionAction::Forget {
            continue;
        }
        let snapshot = snapshots
            .iter()
            .find(|s| s.id == decision.snapshot_id)
            .ok_or_else(|| {
                VaultlineError::new(
                    ErrorKind::Internal,
                    "a retention decision references a snapshot that is not recorded — this is a bug",
                )
            })?;
        let engine_id = &snapshot.engine_snapshot.snapshot_id;
        if engine_has(engine_id) {
            engine_ids.push(engine_id.clone());
            forgotten.push(decision.snapshot_id.clone());
        } else if !operations.is_some_and(|o| o.is_pruned(&snapshot.id)) {
            // Gone from the engine but never recorded as forgotten: a run
            // killed between `restic forget` and its record, or a manual
            // forget. Record it now; its space may still need reclaiming.
            warn!(
                snapshot = snapshot.id,
                engine_id, "the engine no longer holds this snapshot; recording it as forgotten"
            );
            forgotten.push(decision.snapshot_id.clone());
        }
    }

    // Space left behind by an earlier applied prune whose `restic prune`
    // did not complete (killed, network, lock): retried now, even when
    // nothing new is forgotten — otherwise it would never be reclaimed.
    let pending = operations.is_some_and(|o| o.reclaim_pending());
    let reclaim = !forgotten.is_empty() || pending;

    if !engine_ids.is_empty() {
        restic.forget(&engine_ids, &repo, &password, &extra_envs, &storage_opts)?;
    }

    // Hygiene (ADR-007, the Phase 7 candidate): a forgotten snapshot's
    // rehearsal directory holds only vaultline's own rehearsal artifacts
    // for that snapshot — remove it with its snapshot.
    let mut rehearsals_removed = 0usize;
    if let Some(rehearsal) = &app.rehearsal {
        for snapshot_id in &forgotten {
            let dir = std::path::Path::new(&rehearsal.target)
                .join(".vaultline-rehearsal")
                .join(snapshot_id);
            if dir.exists() {
                match crate::restore::remove_tree_robust(&dir) {
                    Ok(()) => {
                        info!(dir = %dir.display(), "removed the forgotten snapshot's rehearsal directory");
                        rehearsals_removed += 1;
                    }
                    Err(e) => warn!(
                        dir = %dir.display(),
                        error = %e,
                        "cannot remove the forgotten snapshot's rehearsal directory; leaving it"
                    ),
                }
            }
        }
    }

    // Record the forget before reclaiming: snapshots stay immutable; the
    // operations record notes what was forgotten and when, and whether the
    // space is still to be reclaimed (ADR-012).
    let summary = format!(
        "{} snapshot(s) forgotten, {} kept; {} rehearsal director(y/ies) removed",
        forgotten.len(),
        kept_count,
        rehearsals_removed
    );
    let now = Utc::now();
    let mut state = State::load(&state_path)?;
    let entry = state.applications.entry(app.name.clone()).or_default();
    entry.operations.last_prune_at = Some(now);
    entry.operations.prunes.push(PruneRecord {
        at: now,
        forgotten,
        kept: kept_count,
        reclaimed: !reclaim,
    });
    state.save(&state_path)?;

    if !reclaim {
        println!("prune applied: {summary}; nothing to reclaim (restic prune not run)");
        return Ok(());
    }
    if let Err(e) = restic.prune(&repo, &password, &extra_envs, &storage_opts) {
        return Err(VaultlineError::new(
            e.kind,
            format!(
                "{summary} and recorded, but reclaiming repository space failed: {}. \
                 Kept snapshots are untouched; the next `vaultline backup prune --apply` retries the reclamation",
                e.message
            ),
        ));
    }
    let mut state = State::load(&state_path)?;
    let entry = state.applications.entry(app.name.clone()).or_default();
    for record in &mut entry.operations.prunes {
        record.reclaimed = true;
    }
    state.save(&state_path)?;
    let earlier = if pending {
        " (including space an earlier interrupted prune left behind)"
    } else {
        ""
    };
    println!("prune applied: {summary}; repository space reclaimed{earlier}");
    Ok(())
}
