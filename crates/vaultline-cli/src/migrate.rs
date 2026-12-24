//! `vaultline config migrate` and `vaultline config validate` (DECISIONS
//! §5). Migration previews by default and writes only with `--write`,
//! keeping the original as `<file>.v1.bak`.

use std::io::Write;
use std::path::{Path, PathBuf};

use vaultline_core::config::{self, Migration};
use vaultline_core::error::{ErrorKind, Result, VaultlineError};

#[derive(clap::Args)]
pub struct ConfigArgs {
    #[command(subcommand)]
    pub command: ConfigCommand,
}

#[derive(clap::Subcommand)]
pub enum ConfigCommand {
    /// Convert a version 1 (2.x) configuration to version 2. Previews by
    /// default; `--write` saves it and keeps `<file>.v1.bak`.
    Migrate(ConfigMigrateArgs),
    /// Validate a configuration (the same as `vaultline validate`).
    Validate(crate::cli::ValidateArgs),
}

#[derive(clap::Args)]
pub struct ConfigMigrateArgs {
    #[arg(long, default_value = "vaultline.yml")]
    pub config: PathBuf,

    /// Exit 0 when the migration is lossless (or not needed), 2 otherwise.
    /// Writes nothing.
    #[arg(long, conflicts_with = "write")]
    pub check: bool,

    /// Write the version 2 document over the file, after copying the
    /// original to `<file>.v1.bak`.
    #[arg(long)]
    pub write: bool,

    /// Machine-readable result on stdout.
    #[arg(long)]
    pub json: bool,
}

pub fn run_config(args: ConfigArgs) -> Result<()> {
    match args.command {
        ConfigCommand::Migrate(args) => run_migrate(args),
        ConfigCommand::Validate(args) => crate::cli::run_validate(args),
    }
}

fn run_migrate(args: ConfigMigrateArgs) -> Result<()> {
    let contents = config::read_config_file(&args.config)?;
    let migrated = match config::migrate(&contents)? {
        Migration::Current => {
            if args.json {
                crate::output::json(serde_json::json!({
                    "from_version": config::CONFIG_VERSION,
                    "to_version": config::CONFIG_VERSION,
                    "lossless": true,
                    "changed": false,
                    "written": false,
                }));
            } else {
                println!(
                    "{} is already version {}: nothing to migrate",
                    args.config.display(),
                    config::CONFIG_VERSION
                );
            }
            return Ok(());
        }
        Migration::Migrated(document) => document,
    };
    let diff = line_diff(&contents, &migrated);
    let backup = backup_path(&args.config);
    if args.write {
        write_migrated(&args.config, &backup, &migrated)?;
    }
    if args.json {
        crate::output::json(serde_json::json!({
            "from_version": 1,
            "to_version": config::CONFIG_VERSION,
            "lossless": true,
            "changed": true,
            "document": migrated,
            "diff": diff,
            "written": args.write,
            "backup": args.write.then(|| backup.display().to_string()),
        }));
        return Ok(());
    }
    if args.check {
        println!(
            "migration of {} is lossless ({} line(s) change). Run with --write to save it",
            args.config.display(),
            diff.len()
        );
        return Ok(());
    }
    if args.write {
        println!(
            "migrated {} to version {}; the original is {}",
            args.config.display(),
            config::CONFIG_VERSION,
            backup.display()
        );
        return Ok(());
    }
    println!("# changes ({} line(s)):", diff.len());
    for line in &diff {
        println!("# {line}");
    }
    println!("# the version {} document:", config::CONFIG_VERSION);
    print!("{migrated}");
    eprintln!(
        "nothing was written. The document is generated, so comments in {} are not carried over. `--write` saves it and keeps the original as {}",
        args.config.display(),
        backup.display()
    );
    Ok(())
}

fn backup_path(config: &Path) -> PathBuf {
    let mut name = config.as_os_str().to_owned();
    name.push(".v1.bak");
    PathBuf::from(name)
}

/// Copy the original aside, replace the file atomically (temp file in the
/// same directory, fsync, rename), then load the result. When it does not
/// load, the original is put back.
fn write_migrated(config_path: &Path, backup: &Path, document: &str) -> Result<()> {
    let io =
        |what: String| move |e: std::io::Error| VaultlineError::with_source(ErrorKind::Io, what, e);
    if backup.exists() {
        return Err(VaultlineError::new(
            ErrorKind::Config,
            format!(
                "{} already exists (kept by an earlier migration); move it aside to migrate again",
                backup.display()
            ),
        ));
    }
    std::fs::copy(config_path, backup).map_err(io(format!(
        "cannot copy the configuration to {}",
        backup.display()
    )))?;
    // Write access: Windows refuses to flush a read-only handle.
    std::fs::OpenOptions::new()
        .write(true)
        .open(backup)
        .and_then(|f| f.sync_all())
        .map_err(io(format!("cannot sync {}", backup.display())))?;

    let dir = match config_path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => PathBuf::from("."),
    };
    let mut temp = tempfile::NamedTempFile::new_in(&dir).map_err(io(format!(
        "cannot create a temporary file in {}",
        dir.display()
    )))?;
    temp.write_all(document.as_bytes())
        .and_then(|()| temp.as_file().sync_all())
        .map_err(io("cannot write the migrated configuration".to_string()))?;
    if let Ok(meta) = std::fs::metadata(config_path) {
        // Keep the original's permissions, not the temp file's.
        let _ = std::fs::set_permissions(temp.path(), meta.permissions());
    }
    temp.persist(config_path).map_err(|e| {
        VaultlineError::with_source(
            ErrorKind::Io,
            format!("cannot replace {}", config_path.display()),
            e.error,
        )
    })?;

    if let Err(e) = config::load(config_path) {
        let restored = std::fs::copy(backup, config_path).is_ok();
        return Err(VaultlineError::new(
            ErrorKind::Config,
            format!(
                "the written file does not load ({e}); {}",
                if restored {
                    format!("the original was restored from {}", backup.display())
                } else {
                    format!("restore it from {}", backup.display())
                }
            ),
        ));
    }
    Ok(())
}

/// The changed lines between two texts, `- ` removed and `+ ` added, in
/// order (a longest-common-subsequence diff).
pub fn line_diff(old: &str, new: &str) -> Vec<String> {
    let a: Vec<&str> = old.lines().collect();
    let b: Vec<&str> = new.lines().collect();
    // shortcut: quadratic table; a config is small (10 MiB cap), fall back to replace-all past 4M cells.
    if a.len().saturating_mul(b.len()) > 4_000_000 {
        return a
            .iter()
            .map(|l| format!("- {l}"))
            .chain(b.iter().map(|l| format!("+ {l}")))
            .collect();
    }
    let mut lcs = vec![vec![0u32; b.len() + 1]; a.len() + 1];
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() {
            lcs[i][j] = if a[i] == b[j] {
                lcs[i + 1][j + 1] + 1
            } else {
                lcs[i + 1][j].max(lcs[i][j + 1])
            };
        }
    }
    let (mut i, mut j, mut out) = (0, 0, Vec::new());
    while i < a.len() || j < b.len() {
        if i < a.len() && j < b.len() && a[i] == b[j] {
            i += 1;
            j += 1;
        } else if j < b.len() && (i == a.len() || lcs[i][j + 1] >= lcs[i + 1][j]) {
            out.push(format!("+ {}", b[j]));
            j += 1;
        } else {
            out.push(format!("- {}", a[i]));
            i += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_diff_reports_only_changes_in_order() {
        assert_eq!(line_diff("a\nb\nc\n", "a\nb\nc\n"), Vec::<String>::new());
        assert_eq!(
            line_diff("a\nb\nc\n", "x\na\nc\nd\n"),
            ["+ x", "- b", "+ d"]
        );
        assert_eq!(line_diff("", "a\n"), ["+ a"]);
        assert_eq!(line_diff("a\n", ""), ["- a"]);
    }

    #[test]
    fn the_backup_sits_next_to_the_file() {
        assert_eq!(
            backup_path(Path::new("dir/vaultline.yml")),
            PathBuf::from("dir/vaultline.yml.v1.bak")
        );
    }
}
