//! The restore plan (DESIGN D-8): what a restore will create, overwrite,
//! skip or refuse at each destination, computed from the snapshot listing
//! (`restic ls --json`) before anything is written.
//!
//! The preview prints the plan; the restore computes the same plan, refuses
//! while it holds a conflict (or an unconfirmed overwrite), and then
//! promotes exactly its entries from the staging area. Each entry is
//! classified again just before it is written, and a destination that
//! changed since the plan stops the restore: it can never do more than the
//! preview showed.
//!
//! restic's own `restore --dry-run` cannot give this plan: restic restores
//! into an empty staging area, so its overwrite logic never sees the
//! destinations (the plan maps snapshot paths through the procedure's
//! targets and the path map).

use std::path::{Component, Path, PathBuf};

use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::Value;
use vaultline_core::error::{ErrorKind, Result, VaultlineError};

/// What happens to a destination file that already exists.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, clap::ValueEnum, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Overwrite {
    /// Refuse the restore (the default).
    #[default]
    Never,
    /// Replace it when the snapshot's copy is newer; otherwise keep it.
    IfNewer,
    /// Replace it.
    Always,
}

impl Overwrite {
    pub fn as_str(self) -> &'static str {
        match self {
            Overwrite::Never => "never",
            Overwrite::IfNewer => "if-newer",
            Overwrite::Always => "always",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    File,
    Dir,
    Symlink,
    /// Devices, FIFOs and sockets: never restored.
    Other,
}

/// One entry of the snapshot listing.
#[derive(Clone, Debug)]
pub struct Node {
    pub path: String,
    pub kind: Kind,
    pub size: u64,
    pub mtime: Option<DateTime<Utc>>,
}

/// The nodes of a `restic ls --json` listing (the snapshot line skipped).
pub fn nodes(listing: &[Value]) -> Vec<Node> {
    listing
        .iter()
        .filter(|line| line["struct_type"] == "node")
        .filter_map(|line| {
            Some(Node {
                path: line["path"].as_str()?.to_string(),
                kind: match line["type"].as_str()? {
                    "file" => Kind::File,
                    "dir" => Kind::Dir,
                    "symlink" => Kind::Symlink,
                    _ => Kind::Other,
                },
                size: line["size"].as_u64().unwrap_or(0),
                mtime: line["mtime"]
                    .as_str()
                    .and_then(|t| DateTime::parse_from_rfc3339(t).ok())
                    .map(|t| t.with_timezone(&Utc)),
            })
        })
        .collect()
}

/// One snapshot path promoted to one destination by one restore step.
#[derive(Clone, Debug)]
pub struct Unit {
    pub step: usize,
    /// The path inside the snapshot (`/srv/app`, `/C/Users/...`).
    pub root: String,
    /// The destination directory, or with `exact` the destination file.
    pub dest: PathBuf,
    /// A database file: `dest` is the file itself, it is never
    /// overwritten, and its step writes it (not the promotion).
    pub exact: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Action {
    Create,
    Overwrite,
    Skip,
    Conflict,
}

/// One planned change at a destination.
#[derive(Clone, Debug, Serialize)]
pub struct Change {
    pub action: Action,
    pub kind: Kind,
    pub path: String,
    pub size: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(skip)]
    pub step: usize,
    #[serde(skip)]
    pub snapshot_path: String,
    #[serde(skip)]
    pub dest: PathBuf,
    #[serde(skip)]
    unit_dest: PathBuf,
    #[serde(skip)]
    mtime: Option<DateTime<Utc>>,
    #[serde(skip)]
    exact: bool,
}

/// The counts of a plan, as the preview, the report and the history give
/// them. Directories to create are structure, not files: not counted.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Counts {
    pub create: u64,
    pub overwrite: u64,
    pub skip: u64,
    pub conflict: u64,
    /// Bytes the files to create or overwrite hold.
    pub bytes: u64,
}

pub fn counts(changes: &[Change]) -> Counts {
    let mut c = Counts::default();
    for change in changes
        .iter()
        .filter(|c| !(c.kind == Kind::Dir && c.action == Action::Create))
    {
        match change.action {
            Action::Create => c.create += 1,
            Action::Overwrite => c.overwrite += 1,
            Action::Skip => c.skip += 1,
            Action::Conflict => c.conflict += 1,
        }
        if matches!(change.action, Action::Create | Action::Overwrite) {
            c.bytes += change.size;
        }
    }
    c
}

fn usage(message: String) -> VaultlineError {
    VaultlineError::new(ErrorKind::Config, message)
}

/// Validate one `--include` path: relative to the source, inside it.
/// Returns it with `/` separators and without `.` components.
pub fn parse_include(s: &str) -> std::result::Result<String, String> {
    let slashed = s.replace('\\', "/");
    let drive = slashed.len() >= 2 && slashed.as_bytes()[1] == b':';
    if slashed.starts_with('/') || drive {
        return Err("must be relative to the source, not absolute".into());
    }
    let mut parts = Vec::new();
    for part in slashed.split('/') {
        match part {
            "" | "." => {}
            ".." => return Err("may not contain `..`".into()),
            part => parts.push(part),
        }
    }
    if parts.is_empty() {
        return Err("names no path inside the source".into());
    }
    Ok(parts.join("/"))
}

/// An absolute path with `.` and `..` resolved lexically (the destination
/// may not exist yet, so it is never canonicalized).
pub fn normalize(path: &Path) -> PathBuf {
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let mut out = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// `path` is `base` or below it (both normalized; case-insensitive on
/// Windows).
pub fn inside(path: &Path, base: &Path) -> bool {
    let (path, base) = (normalize(path), normalize(base));
    if cfg!(windows) {
        let lower = |p: &Path| p.display().to_string().to_lowercase();
        PathBuf::from(lower(&path)).starts_with(lower(&base))
    } else {
        path.starts_with(&base)
    }
}

/// Plan every unit. `includes` (validated) select paths inside each
/// directory unit; `forbidden` are places no change may land in (the
/// state directory, the repository), each with its name.
pub fn plan(
    nodes: &[Node],
    units: &[Unit],
    includes: &[String],
    policy: Overwrite,
    forbidden: &[(PathBuf, &str)],
) -> Result<Vec<Change>> {
    let mut changes = Vec::new();
    let mut matched = vec![false; includes.len()];
    for unit in units {
        let root = nodes.iter().find(|n| n.path == unit.root).ok_or_else(|| {
            VaultlineError::new(
                ErrorKind::Operational,
                format!(
                    "restored source path {} does not exist in the snapshot",
                    unit.root
                ),
            )
        })?;
        let mut add = |node: &Node, dest: PathBuf| {
            let mut change = Change {
                action: Action::Create,
                kind: node.kind,
                path: dest.display().to_string(),
                size: if node.kind == Kind::File {
                    node.size
                } else {
                    0
                },
                reason: None,
                step: unit.step,
                snapshot_path: node.path.clone(),
                dest,
                unit_dest: unit.dest.clone(),
                mtime: node.mtime,
                exact: unit.exact,
            };
            let policy = if unit.exact { Overwrite::Never } else { policy };
            if let Some((action, reason)) = classify(&change, policy, forbidden) {
                change.action = action;
                change.reason = reason;
                changes.push(change);
            }
        };
        match root.kind {
            Kind::Symlink => {
                // Following it would promote whatever the link points at
                // on THIS host — live files, not snapshot content.
                return Err(VaultlineError::new(
                    ErrorKind::Operational,
                    format!(
                        "the snapshot stores the source path {} as a symlink; refusing to follow it during promotion",
                        unit.root
                    ),
                ));
            }
            Kind::Dir if !unit.exact => {
                add(root, unit.dest.clone());
                let prefix = format!("{}/", unit.root.trim_end_matches('/'));
                for node in nodes.iter().filter(|n| n.path.starts_with(&prefix)) {
                    let rel = &node.path[prefix.len()..];
                    if !includes.is_empty() {
                        let hit = includes
                            .iter()
                            .position(|i| rel == i || rel.starts_with(&format!("{i}/")));
                        match hit {
                            Some(i) => matched[i] = true,
                            None => continue,
                        }
                    }
                    add(
                        node,
                        rel.split('/').fold(unit.dest.clone(), |d, p| d.join(p)),
                    );
                }
            }
            _ if !includes.is_empty() => {
                return Err(usage(format!(
                    "--include selects paths inside a directory, but {} is a file",
                    unit.root
                )));
            }
            _ => {
                let dest = if unit.exact {
                    unit.dest.clone()
                } else {
                    let name = unit.root.rsplit('/').next().unwrap_or_default();
                    unit.dest.join(name)
                };
                add(root, dest);
            }
        }
    }
    if let Some(i) = matched.iter().position(|m| !m) {
        return Err(usage(format!(
            "--include {} matches nothing in the source",
            includes[i]
        )));
    }
    Ok(changes)
}

/// What writing `change` would do now, or `None` for a directory that
/// already exists.
fn classify(
    change: &Change,
    policy: Overwrite,
    forbidden: &[(PathBuf, &str)],
) -> Option<(Action, Option<String>)> {
    let conflict = |reason: String| Some((Action::Conflict, Some(reason)));
    let dest = &change.dest;
    for (place, what) in forbidden {
        if inside(dest, place) {
            return conflict(format!("inside the {what} ({})", place.display()));
        }
    }
    if change.kind == Kind::Other {
        return Some((
            Action::Skip,
            Some("not a file, directory or symlink: never restored".into()),
        ));
    }
    // Never write through a link or into a non-directory that stands
    // where the destination tree needs a directory.
    for ancestor in dest.ancestors().skip(1) {
        if !ancestor.starts_with(&change.unit_dest) {
            break;
        }
        if let Ok(meta) = std::fs::symlink_metadata(ancestor) {
            if meta.file_type().is_symlink() {
                return conflict(format!("{} is a symlink", ancestor.display()));
            }
            if !meta.is_dir() {
                return conflict(format!("{} is not a directory", ancestor.display()));
            }
        }
    }
    let meta = match std::fs::symlink_metadata(dest) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Some((Action::Create, None)),
        Err(e) => return conflict(format!("cannot inspect it: {e}")),
        Ok(meta) => meta,
    };
    let is_dir = meta.is_dir() && !meta.file_type().is_symlink();
    match (change.kind, is_dir) {
        (Kind::Dir, true) => None,
        (Kind::Dir, false) => conflict("exists and is not a directory".into()),
        (_, true) => conflict("a directory is in the way".into()),
        _ if change.exact => conflict("exists (a database file is never overwritten)".into()),
        _ => match policy {
            Overwrite::Never => conflict("exists (see --overwrite)".into()),
            Overwrite::Always => Some((Action::Overwrite, None)),
            Overwrite::IfNewer => {
                let theirs = meta.modified().ok().map(DateTime::<Utc>::from);
                match (change.mtime, theirs) {
                    (Some(ours), Some(theirs)) if ours > theirs => Some((Action::Overwrite, None)),
                    _ => Some((
                        Action::Skip,
                        Some("the existing file is not older than the snapshot's".into()),
                    )),
                }
            }
        },
    }
}

/// Promote the changes of `step` from the staging area. Returns the files
/// and links written. Database entries are left to their step.
pub fn execute(
    changes: &[Change],
    step: usize,
    staged_root: &Path,
    policy: Overwrite,
    forbidden: &[(PathBuf, &str)],
) -> Result<u64> {
    let mut written = 0u64;
    // Directories this run creates get their recorded owner and mode last,
    // deepest first, so a read-only one still receives its entries.
    let mut created_dirs = Vec::new();
    for change in changes.iter().filter(|c| c.step == step && !c.exact) {
        if matches!(change.action, Action::Skip) {
            continue;
        }
        let now = classify(change, policy, forbidden).map(|(action, _)| action);
        let still = match (change.action, now) {
            // A directory someone created since the plan is fine.
            (Action::Create, None) if change.kind == Kind::Dir => continue,
            (planned, Some(now)) => planned == now,
            _ => false,
        };
        if !still {
            return Err(VaultlineError::new(
                ErrorKind::Operational,
                format!(
                    "refusing to overwrite existing file {} during promotion: the destination changed since the plan (remove it or choose another target)",
                    change.dest.display()
                ),
            ));
        }
        let staged = change
            .snapshot_path
            .trim_start_matches('/')
            .split('/')
            .fold(staged_root.to_path_buf(), |d, p| d.join(p));
        write_one(change, &staged)?;
        if change.kind == Kind::Dir {
            created_dirs.push((staged, &change.dest));
        } else {
            written += 1;
        }
    }
    for (staged, dest) in created_dirs.iter().rev() {
        let recorded = std::fs::symlink_metadata(staged).map_err(|e| {
            VaultlineError::with_source(
                ErrorKind::Io,
                format!("the staged copy {} is missing", staged.display()),
                e,
            )
        })?;
        crate::restore::restore_dir_metadata(&recorded, dest)?;
    }
    Ok(written)
}

fn write_one(change: &Change, staged: &Path) -> Result<()> {
    let io = |what: String, e: std::io::Error| VaultlineError::with_source(ErrorKind::Io, what, e);
    let dest = &change.dest;
    let meta = std::fs::symlink_metadata(staged).map_err(|e| {
        io(
            format!("the staged copy {} is missing", staged.display()),
            e,
        )
    })?;
    let staged_kind = if meta.file_type().is_symlink() {
        Kind::Symlink
    } else if meta.is_dir() {
        Kind::Dir
    } else {
        Kind::File
    };
    if staged_kind != change.kind {
        return Err(VaultlineError::new(
            ErrorKind::Operational,
            format!(
                "the staged copy of {} is not the {:?} the snapshot listing names",
                change.snapshot_path, change.kind
            ),
        ));
    }
    if change.kind == Kind::Dir {
        return std::fs::create_dir_all(dest)
            .map_err(|e| io(format!("cannot create {}", dest.display()), e));
    }
    let parent = dest.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(parent)
        .map_err(|e| io(format!("cannot create {}", parent.display()), e))?;
    let place = |at: &Path| -> Result<()> {
        if change.kind == Kind::Symlink {
            let target = std::fs::read_link(staged)
                .map_err(|e| io(format!("cannot read the symlink {}", staged.display()), e))?;
            crate::restore::create_symlink(&target, at, meta.file_type().is_dir()).map_err(|e| {
                io(
                    format!(
                        "cannot recreate the symlink {} → {}: the archive declares a link this host refuses to create",
                        at.display(),
                        target.display()
                    ),
                    e,
                )
            })
        } else {
            crate::restore::copy_file_new(staged, at)
        }
    };
    if change.action == Action::Create {
        return place(dest);
    }
    // Overwrite: write beside it, then rename over it — the old entry
    // (a link included) is replaced, never written through.
    let name = dest.file_name().unwrap_or_default().to_string_lossy();
    let temp = parent.join(format!(".{name}.vaultline-{}", std::process::id()));
    place(&temp)?;
    std::fs::rename(&temp, dest).map_err(|e| {
        let _ = std::fs::remove_file(&temp);
        io(format!("cannot replace {}", dest.display()), e)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(path: &str, kind: Kind, size: u64, mtime: &str) -> Node {
        Node {
            path: path.into(),
            kind,
            size,
            mtime: DateTime::parse_from_rfc3339(mtime)
                .ok()
                .map(|t| t.with_timezone(&Utc)),
        }
    }

    const OLD: &str = "2001-01-01T00:00:00Z";
    const FUTURE: &str = "2999-01-01T00:00:00Z";

    fn tree() -> Vec<Node> {
        vec![
            node("/srv", Kind::Dir, 0, OLD),
            node("/srv/app", Kind::Dir, 0, OLD),
            node("/srv/app/a.txt", Kind::File, 5, FUTURE),
            node("/srv/app/b.txt", Kind::File, 7, OLD),
            node("/srv/app/sub", Kind::Dir, 0, OLD),
            node("/srv/app/sub/c.txt", Kind::File, 3, OLD),
            node("/srv/app/fifo", Kind::Other, 0, OLD),
            node("/srv/application/x", Kind::File, 1, OLD),
        ]
    }

    fn unit(dest: &Path) -> Vec<Unit> {
        vec![Unit {
            step: 0,
            root: "/srv/app".into(),
            dest: dest.to_path_buf(),
            exact: false,
        }]
    }

    fn actions(changes: &[Change]) -> Vec<(String, Action)> {
        changes
            .iter()
            .map(|c| {
                let rel = c.dest.display().to_string();
                (
                    rel.rsplit(['/', '\\']).next().unwrap().to_string(),
                    c.action,
                )
            })
            .collect()
    }

    #[test]
    fn an_empty_destination_creates_everything_under_the_root_only() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("out");
        let changes = plan(&tree(), &unit(&dest), &[], Overwrite::Never, &[]).unwrap();
        let got = actions(&changes);
        assert_eq!(got.len(), 6, "{got:?}"); // root, a, b, sub, c, fifo
        assert!(
            got.iter().all(|(n, _)| n != "x"),
            "a sibling prefix is not inside"
        );
        assert!(got.contains(&("fifo".into(), Action::Skip)));
        let c = counts(&changes);
        assert_eq!((c.create, c.skip, c.conflict, c.bytes), (3, 1, 0, 15));
    }

    #[test]
    fn existing_files_follow_the_policy() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().to_path_buf();
        std::fs::write(dest.join("a.txt"), "x").unwrap(); // older than FUTURE
        std::fs::write(dest.join("b.txt"), "x").unwrap(); // newer than OLD
        let of = |policy| {
            let changes = plan(&tree(), &unit(&dest), &[], policy, &[]).unwrap();
            let a = actions(&changes);
            let get = |n: &str| a.iter().find(|(x, _)| x == n).unwrap().1;
            (get("a.txt"), get("b.txt"))
        };
        assert_eq!(of(Overwrite::Never), (Action::Conflict, Action::Conflict));
        assert_eq!(
            of(Overwrite::Always),
            (Action::Overwrite, Action::Overwrite)
        );
        assert_eq!(of(Overwrite::IfNewer), (Action::Overwrite, Action::Skip));
    }

    #[test]
    fn type_clashes_and_forbidden_places_always_conflict() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().to_path_buf();
        std::fs::create_dir(dest.join("a.txt")).unwrap(); // a dir where a file goes
        std::fs::write(dest.join("sub"), "x").unwrap(); // a file where a dir goes
        let changes = plan(
            &tree(),
            &unit(&dest),
            &[],
            Overwrite::Always,
            &[(dest.join("b.txt"), "state directory")],
        )
        .unwrap();
        let a = actions(&changes);
        for name in ["a.txt", "sub", "c.txt", "b.txt"] {
            assert!(
                a.contains(&(name.into(), Action::Conflict)),
                "{name}: {a:?}"
            );
        }
        let b = changes.iter().find(|c| c.path.ends_with("b.txt")).unwrap();
        assert!(b.reason.as_deref().unwrap().contains("state directory"));
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_in_the_destination_tree_is_never_written_through() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let dest = dir.path().to_path_buf();
        std::os::unix::fs::symlink(outside.path(), dest.join("sub")).unwrap();
        let changes = plan(
            &tree(),
            &unit(&dest),
            &["sub/c.txt".into()],
            Overwrite::Always,
            &[],
        )
        .unwrap();
        assert_eq!(actions(&changes), vec![("c.txt".into(), Action::Conflict)]);
        assert!(changes[0].reason.as_deref().unwrap().contains("symlink"));
    }

    #[test]
    fn includes_select_and_must_match() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("out");
        let changes = plan(
            &tree(),
            &unit(&dest),
            &["sub".into()],
            Overwrite::Never,
            &[],
        )
        .unwrap();
        let names: Vec<String> = actions(&changes).into_iter().map(|(n, _)| n).collect();
        assert_eq!(names, ["out", "sub", "c.txt"]);
        let err = plan(
            &tree(),
            &unit(&dest),
            &["nope".into()],
            Overwrite::Never,
            &[],
        )
        .unwrap_err();
        assert!(err.to_string().contains("matches nothing"), "{err}");
        // `su` is not a prefix match of `sub`.
        assert!(plan(&tree(), &unit(&dest), &["su".into()], Overwrite::Never, &[]).is_err());
    }

    #[test]
    fn a_symlinked_or_missing_root_is_refused() {
        let nodes = vec![node("/srv/app", Kind::Symlink, 0, OLD)];
        let dir = tempfile::tempdir().unwrap();
        let err = plan(&nodes, &unit(dir.path()), &[], Overwrite::Never, &[]).unwrap_err();
        assert!(err.to_string().contains("symlink"), "{err}");
        let err = plan(&[], &unit(dir.path()), &[], Overwrite::Never, &[]).unwrap_err();
        assert!(err.to_string().contains("does not exist"), "{err}");
    }

    #[test]
    fn include_paths_stay_inside_the_source() {
        assert_eq!(parse_include("a/./b//").unwrap(), "a/b");
        assert_eq!(parse_include("a\\b").unwrap(), "a/b");
        for bad in ["", ".", "/etc", "\\x", "C:\\x", "c:/x", "..", "a/../../b"] {
            assert!(parse_include(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn execution_writes_the_plan_and_stops_when_the_destination_changed() {
        let staging = tempfile::tempdir().unwrap();
        let root = staging.path().join("srv/app");
        std::fs::create_dir_all(root.join("sub")).unwrap();
        for (name, body) in [
            ("a.txt", "AAAAA"),
            ("b.txt", "BBBBBBB"),
            ("sub/c.txt", "CCC"),
        ] {
            std::fs::write(root.join(name), body).unwrap();
        }
        let nodes: Vec<Node> = tree()
            .into_iter()
            .filter(|n| n.kind != Kind::Other)
            .collect();
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().to_path_buf();
        std::fs::write(dest.join("a.txt"), "old").unwrap();

        let changes = plan(&nodes, &unit(&dest), &[], Overwrite::Always, &[]).unwrap();
        let written = execute(&changes, 0, staging.path(), Overwrite::Always, &[]).unwrap();
        assert_eq!(written, 3);
        assert_eq!(
            std::fs::read_to_string(dest.join("a.txt")).unwrap(),
            "AAAAA"
        );
        assert_eq!(
            std::fs::read_to_string(dest.join("sub/c.txt")).unwrap(),
            "CCC"
        );
        assert_eq!(
            std::fs::read_dir(&dest).unwrap().count(),
            3,
            "no temp file left"
        );

        // A file that appears after the plan is never overwritten.
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().to_path_buf();
        let changes = plan(&nodes, &unit(&dest), &[], Overwrite::Never, &[]).unwrap();
        std::fs::write(dest.join("b.txt"), "appeared").unwrap();
        let err = execute(&changes, 0, staging.path(), Overwrite::Never, &[]).unwrap_err();
        assert!(err.to_string().contains("changed since the plan"), "{err}");
        assert_eq!(
            std::fs::read_to_string(dest.join("b.txt")).unwrap(),
            "appeared"
        );
    }

    /// The recorded listings of the probe (0.17.1 Linux, 0.20.0 Windows)
    /// parse alike: the plan does not depend on the restic version.
    #[test]
    fn recorded_listings_parse_on_every_version() {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/3.0/probes/fixtures");
        for (version, prefix) in [("0.17.1", "/tmp"), ("0.20.0-windows", "/C")] {
            let text =
                std::fs::read_to_string(fixtures.join(version).join("manifest/ls-full.stdout"))
                    .unwrap();
            let lines: Vec<Value> = text
                .lines()
                .filter_map(|l| serde_json::from_str(l).ok())
                .collect();
            let nodes = nodes(&lines);
            assert_eq!(
                nodes.len(),
                lines.len() - 1,
                "{version}: all but the snapshot line"
            );
            assert!(
                nodes.iter().all(|n| n.path.starts_with(prefix)),
                "{version}"
            );
            assert!(
                nodes
                    .iter()
                    .any(|n| n.kind == Kind::File && n.size > 0 && n.mtime.is_some())
            );
            assert!(nodes.iter().any(|n| n.kind == Kind::Dir));
        }
    }
}
