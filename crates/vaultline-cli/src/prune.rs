//! `vaultline backup prune` — retention enforcement with per-snapshot
//! explanations (the design philosophy: retention decisions state their
//! reason). Safe by default: without `--apply` nothing changes — the plan
//! prints, every decision with its reasons. With `--apply`, the snapshots
//! the plan forgets are forgotten from the engine, the forget is recorded
//! in the state file, and `restic prune` reclaims the space. `restic
//! prune` runs only when there is something to reclaim: snapshots
//! forgotten now, or an earlier reclamation that did not finish (recorded
//! as pending, ADR-012). It is a full repository scan under an exclusive
//! lock, so it is never run for nothing.
//!
//! Retention counts only the snapshots that still exist (audit H2): the
//! recorded snapshots no earlier prune forgot, cross-checked against the
//! engine's listing — in the dry run too, so both modes decide alike. A
//! recorded snapshot the engine no longer holds (a `restic forget` outside
//! Vaultline, a lost repository file) is reported as GONE and holds no
//! retention slot; `--apply` records it as forgotten. Engine snapshots
//! Vaultline never recorded are never forgotten and never counted.

use std::path::PathBuf;

use chrono::Utc;
use tracing::{info, warn};

use vaultline_core::config;
use vaultline_core::error::{ErrorKind, Result, VaultlineError};
use vaultline_core::model::BackupSnapshot;
use vaultline_core::retention::{RetentionAction, plan_by_policy};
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
    /// changes — the dry run reads the repository's snapshot list without
    /// locking it.
    #[arg(long)]
    pub apply: bool,

    /// Machine-readable result on stdout (exit code unchanged).
    #[arg(long)]
    pub json: bool,
}

pub fn run_prune(args: BackupPruneArgs) -> Result<()> {
    let app = config::load(&args.config)?;
    let state_dir = state_dir()?;
    let lock = state_lock(&state_dir)?;
    let kind = if args.apply { "prune" } else { "prune-preview" };
    crate::history::recorded(&lock, &state_dir, &app, kind, None, |finish| {
        prune(&args, &app, &state_dir, finish)
    })
}

/// The prune proper, under the state lock.
fn prune(
    args: &BackupPruneArgs,
    app: &vaultline_core::model::Application,
    state_dir: &std::path::Path,
    finish: &mut vaultline_core::history::Finish,
) -> Result<()> {
    let state_path = state_dir.join("state.json");
    let state = State::load(&state_path)?;
    let app_state = state
        .applications
        .get(&app.name)
        .cloned()
        .unwrap_or_default();
    let live = app_state.live_snapshots();
    let pending = app_state.operations.reclaim_pending();

    if live.is_empty() && !pending {
        let note = format!("no snapshots recorded for {} — nothing to prune", app.name);
        if args.json {
            // stdout stays one JSON document in --json mode (audit Low).
            eprintln!("{note}");
            crate::output::json(serde_json::json!({
                "plan": [], "kept": 0, "to_forget": 0, "missing": [], "applied": false,
            }));
        } else {
            println!("{note}");
        }
        return Ok(());
    }

    // Reconcile with the engine (read-only, no lock): a recorded snapshot
    // the engine no longer holds must not count toward the policy.
    let restic = Restic::locate()?;
    let password = resolve_password(app)?;
    let repo = repo_url(app)?;
    let extra_envs = storage_envs(app)?;
    let storage_opts = restic_storage_opts(app)?;
    let engine_snapshots =
        restic.list_snapshots_no_lock(&repo, &password, &extra_envs, &storage_opts)?;
    let engine_has = |full_id: &str| {
        engine_snapshots.iter().any(|line| {
            line.get("id")
                .and_then(|v| v.as_str())
                .is_some_and(|listed| listed == full_id || full_id.starts_with(listed))
        })
    };
    let (present, missing): (Vec<BackupSnapshot>, Vec<BackupSnapshot>) = live
        .into_iter()
        .partition(|s| engine_has(&s.engine_snapshot.snapshot_id));

    let decisions = plan_by_policy(&present, app);
    let forget_count = decisions
        .iter()
        .filter(|d| d.action == RetentionAction::Forget)
        .count();
    let kept_count = decisions.len() - forget_count;
    let missing_ids: Vec<&str> = missing.iter().map(|s| s.id.as_str()).collect();
    // The history holds what the preview would forget and what the apply
    // forgot, so the two can be compared (ADR-005).
    finish.snapshot_ids = decisions
        .iter()
        .filter(|d| d.action == RetentionAction::Forget)
        .map(|d| d.snapshot_id.clone())
        .chain(missing_ids.iter().map(|id| id.to_string()))
        .collect();
    finish.counts.insert("kept".into(), kept_count as u64);
    finish.counts.insert("forget".into(), forget_count as u64);
    finish.counts.insert("gone".into(), missing.len() as u64);
    let rules: Vec<serde_json::Value> = app
        .policy_names()
        .iter()
        .filter_map(|name| app.policy_view(name))
        .map(|view| serde_json::json!({"policy": view.policy, "rules": view.retention.describe()}))
        .collect();

    // Printed once the outcome is known: `"applied": true` used to appear
    // before anything was applied, even when the apply then failed.
    let mut json_doc = serde_json::json!({
        "plan": decisions,
        "kept": kept_count,
        "to_forget": forget_count,
        "missing": missing_ids,
        "policies": rules,
        "applied": false,
    });
    if !args.json {
        for rule in &rules {
            println!(
                "policy {}: {}",
                rule["policy"].as_str().unwrap_or_default(),
                rule["rules"].as_str().unwrap_or_default()
            );
        }
        for snapshot in &missing {
            println!(
                "GONE\t{}\t{}\tthe engine no longer holds this snapshot (forgotten outside Vaultline, or lost); it holds no retention slot",
                snapshot.id,
                snapshot.timestamp.to_rfc3339(),
            );
        }
        for decision in &decisions {
            let verb = if decision.is_kept() { "KEEP" } else { "FORGET" };
            println!(
                "{verb}\t{}\t{}\t{}\t{}",
                decision.snapshot_id,
                decision.timestamp.to_rfc3339(),
                decision.policy,
                decision.reasons.join("; "),
            );
        }
        println!(
            "policy keeps {kept_count} of {} snapshot(s) the repository holds",
            decisions.len()
        );
    }
    // stdout is the machine channel in --json mode — notes go to stderr.
    let say = |text: &str| {
        if args.json {
            eprintln!("{text}");
        } else {
            println!("{text}");
        }
    };

    let outcome = (|| -> Result<()> {
        metrics::emit_u64("prune_runs", 1);
        metrics::emit_u64("prune_snapshots_kept", kept_count as u64);
        metrics::emit_u64("prune_snapshots_forgotten", forget_count as u64);

        if !args.apply {
            let mut note = format!(
                "dry run — nothing changed. Re-run with --apply to forget {forget_count} snapshot(s) and reclaim repository space."
            );
            if !missing.is_empty() {
                note.push_str(&format!(
                " {} recorded snapshot(s) the engine no longer holds will be recorded as forgotten.",
                missing.len()
            ));
            }
            if pending {
                note.push_str(
                " An earlier applied prune did not finish reclaiming space; --apply retries it.",
            );
            }
            say(&note);
            return Ok(());
        }

        for snapshot in &missing {
            warn!(
                snapshot = snapshot.id,
                engine_id = snapshot.engine_snapshot.snapshot_id,
                "the engine no longer holds this snapshot; recording it as forgotten"
            );
        }
        let mut forgotten: Vec<String> = missing.iter().map(|s| s.id.clone()).collect();
        let mut engine_ids: Vec<String> = Vec::new();
        for decision in &decisions {
            if decision.action != RetentionAction::Forget {
                continue;
            }
            let snapshot = present
            .iter()
            .find(|s| s.id == decision.snapshot_id)
            .ok_or_else(|| {
                VaultlineError::new(
                    ErrorKind::Internal,
                    "a retention decision references a snapshot that is not recorded — this is a bug",
                )
            })?;
            engine_ids.push(snapshot.engine_snapshot.snapshot_id.clone());
            forgotten.push(decision.snapshot_id.clone());
        }

        // Space left behind by an earlier applied prune whose `restic prune`
        // did not complete (killed, network, lock): retried now, even when
        // nothing new is forgotten — otherwise it would never be reclaimed.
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
        // A run that forgot nothing adds no record (`last_prune_at` still
        // notes it): every no-op apply used to append one, so the state file
        // grew without bound (audit Low). A pending reclamation is already
        // held by its own record.
        if !forgotten.is_empty() {
            entry.operations.prunes.push(PruneRecord {
                at: now,
                forgotten,
                kept: kept_count,
                reclaimed: !reclaim,
            });
        }
        state.save(&state_path)?;

        if !reclaim {
            say(&format!(
                "prune applied: {summary}; nothing to reclaim (restic prune not run)"
            ));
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
        say(&format!(
            "prune applied: {summary}; repository space reclaimed{earlier}"
        ));
        Ok(())
    })();
    if args.json {
        json_doc["applied"] = (args.apply && outcome.is_ok()).into();
        crate::output::json(json_doc);
    }
    outcome
}
