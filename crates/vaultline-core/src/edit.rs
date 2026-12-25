//! Which configuration edits the API may write (DECISIONS §12.1).
//!
//! A config file can hold commands (quiesce, app checks, hooks, credential
//! commands), so an unrestricted write would let a token holder run
//! anything. Through the API only these may change, at the application
//! level and in each policy: `schedule`, `retention`, `verification.level`
//! and `verification.schedule`. Everything else is edited on the host.

use serde_json::Value;

use crate::error::{ErrorKind, Result, VaultlineError};

enum Key {
    Name(&'static str),
    Index(usize),
}

/// The editable fields, as paths, for documents with `policies` entries.
fn editable(policies: usize) -> Vec<Vec<Key>> {
    use Key::{Index, Name};
    let mut paths = Vec::new();
    let fields = |prefix: &dyn Fn() -> Vec<Key>| {
        let mut out = Vec::new();
        for tail in [
            vec![Name("schedule")],
            vec![Name("retention")],
            vec![Name("verification"), Name("level")],
            vec![Name("verification"), Name("schedule")],
        ] {
            let mut path = prefix();
            path.extend(tail);
            out.push(path);
        }
        out
    };
    paths.extend(fields(&|| vec![Name("application")]));
    for i in 0..policies {
        paths.extend(fields(&|| {
            vec![Name("application"), Name("policies"), Index(i)]
        }));
    }
    paths
}

fn step<'a>(value: &'a Value, key: &Key) -> Option<&'a Value> {
    match key {
        Key::Name(name) => value.as_object()?.get(*name),
        Key::Index(i) => value.as_array()?.get(*i),
    }
}

fn get<'a>(value: &'a Value, path: &[Key]) -> Option<&'a Value> {
    path.iter().try_fold(value, |v, k| step(v, k))
}

fn get_mut<'a>(value: &'a mut Value, path: &[Key]) -> Option<&'a mut Value> {
    path.iter().try_fold(value, |v, k| match k {
        Key::Name(name) => v.as_object_mut()?.get_mut(*name),
        Key::Index(i) => v.as_array_mut()?.get_mut(*i),
    })
}

/// Make `candidate` hold the current value at `path` (or nothing when the
/// current file has none), so the field drops out of the comparison.
fn neutralize(candidate: &mut Value, current: &Value, path: &[Key]) {
    let (leaf, parent) = path.split_last().expect("paths are not empty");
    let Key::Name(leaf) = leaf else {
        unreachable!("editable fields are named")
    };
    match get(current, path) {
        Some(value) => {
            // Create missing named parents, as the current file has them.
            let mut node = &mut *candidate;
            for key in parent {
                node = match key {
                    Key::Name(name) => match node.as_object_mut() {
                        Some(map) => map
                            .entry(name.to_string())
                            .or_insert_with(|| Value::Object(Default::default())),
                        None => return,
                    },
                    Key::Index(i) => match node.as_array_mut().and_then(|a| a.get_mut(*i)) {
                        Some(next) => next,
                        None => return,
                    },
                };
            }
            if let Some(map) = node.as_object_mut() {
                map.insert(leaf.to_string(), value.clone());
            }
        }
        None => {
            if let Some(map) = get_mut(candidate, parent).and_then(Value::as_object_mut) {
                map.remove(*leaf);
            }
            // A parent left empty that the current file does not have
            // (`verification: {}` with only editable fields) drops out too.
            for depth in (1..=parent.len()).rev() {
                let ancestor = &parent[..depth];
                let empty = get(candidate, ancestor)
                    .and_then(Value::as_object)
                    .is_some_and(|m| m.is_empty());
                if !empty || get(current, ancestor).is_some() {
                    break;
                }
                let (last, above) = ancestor.split_last().expect("not empty");
                if let (Key::Name(name), Some(map)) = (
                    last,
                    get_mut(candidate, above).and_then(Value::as_object_mut),
                ) {
                    map.remove(*name);
                }
            }
        }
    }
}

/// The first path where `a` and `b` differ, as `application.storage.path`
/// or `application.policies[1].name`.
fn first_difference(a: &Value, b: &Value, at: &str) -> Option<String> {
    let join = |name: &str| {
        if at.is_empty() {
            name.to_string()
        } else {
            format!("{at}.{name}")
        }
    };
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => {
            for (name, value) in x {
                match y.get(name) {
                    Some(other) => {
                        if let Some(path) = first_difference(value, other, &join(name)) {
                            return Some(path);
                        }
                    }
                    None => return Some(join(name)),
                }
            }
            y.keys().find(|k| !x.contains_key(*k)).map(|k| join(k))
        }
        (Value::Array(x), Value::Array(y)) => {
            for (i, (p, q)) in x.iter().zip(y).enumerate() {
                if let Some(path) = first_difference(p, q, &format!("{at}[{i}]")) {
                    return Some(path);
                }
            }
            (x.len() != y.len()).then(|| format!("{at}[{}]", x.len().min(y.len())))
        }
        _ => (a != b).then(|| {
            if at.is_empty() {
                "(the whole document)".to_string()
            } else {
                at.to_string()
            }
        }),
    }
}

fn document(text: &str, which: &str) -> Result<Value> {
    let config =
        noyalib::ParserConfig::new().duplicate_key_policy(noyalib::DuplicateKeyPolicy::Error);
    noyalib::from_str_with_config(text, &config).map_err(|e| {
        VaultlineError::with_source(
            ErrorKind::Config,
            format!("the {which} configuration is not valid YAML"),
            e,
        )
    })
}

/// The first path the API may not change, or `None` when `candidate`
/// differs from `current` only in editable fields. Comments and layout are
/// not compared; values are.
pub fn first_disallowed_change(current: &str, candidate: &str) -> Result<Option<String>> {
    let current = document(current, "current")?;
    let mut candidate = document(candidate, "new")?;
    let count = |v: &Value| {
        v.pointer("/application/policies")
            .and_then(Value::as_array)
            .map_or(0, Vec::len)
    };
    let policies = count(&current).max(count(&candidate));
    for path in editable(policies) {
        neutralize(&mut candidate, &current, &path);
    }
    Ok(first_difference(&current, &candidate, ""))
}

#[cfg(test)]
mod tests {
    use super::*;

    const CURRENT: &str = r#"
version: 2
application:
  name: shop
  sources:
    files:
      - name: uploads
        paths: ["/srv/uploads"]
  storage:
    kind: local
    path: /var/backups/shop
    password_env: RESTIC_PASSWORD_SHOP
  policies:
    - name: nightly
      schedule: "30 2 * * *"
      retention: { keep_daily: 14 }
      verification: { level: 3, schedule: "0 4 * * 0" }
    - name: hourly
      retention: { keep_last: 48 }
  restore:
    steps:
      - restore_files: { source: uploads, target: /srv/uploads }
"#;

    fn check(candidate: &str) -> Option<String> {
        first_disallowed_change(CURRENT, candidate).expect("parses")
    }

    #[test]
    fn editable_fields_may_change_and_appear() {
        let edited = CURRENT
            .replace("keep_daily: 14", "keep_daily: 30, keep_weekly: 8")
            .replace("\"30 2 * * *\"", "\"0 1 * * *\"")
            .replace("level: 3, schedule: \"0 4 * * 0\"", "level: 4")
            .replace(
                "    - name: hourly\n",
                "    - name: hourly\n      schedule: \"0 * * * *\"\n      verification: { level: 2 }\n",
            );
        assert_eq!(check(&edited), None);
        assert_eq!(check(&format!("# a comment\n{CURRENT}")), None);
    }

    #[test]
    fn everything_else_is_refused_by_path() {
        for (from, to, path) in [
            (
                "path: /var/backups/shop",
                "path: /tmp/x",
                "application.storage.path",
            ),
            (
                "password_env: RESTIC_PASSWORD_SHOP",
                "password_command: [sh, -c, id]",
                "application.storage.password_env",
            ),
            (
                "name: hourly",
                "name: weekly",
                "application.policies[1].name",
            ),
            (
                "level: 3,",
                "level: 3, checks: [{ name: x, command: [id] }],",
                "application.policies[0].verification.checks",
            ),
            ("name: shop", "name: shop2", "application.name"),
        ] {
            let edited = CURRENT.replacen(from, to, 1);
            assert_ne!(edited, CURRENT, "{from}");
            assert_eq!(check(&edited).as_deref(), Some(path), "{from} → {to}");
        }
        let added = CURRENT.replace(
            "  restore:\n",
            "    - name: extra\n      retention: { keep_last: 1 }\n  restore:\n",
        );
        assert_eq!(check(&added).as_deref(), Some("application.policies[2]"));
    }

    #[test]
    fn invalid_yaml_is_an_error() {
        assert!(first_disallowed_change(CURRENT, "a: [").is_err());
    }
}
