//! The repository-recoverable manifest (D-1, DECISIONS §2 and §12.3).
//!
//! Every 3.0 snapshot carries `.vaultline/manifest.json` inside itself and
//! the tags below, so a fresh host can rebuild its state from the
//! repository alone. The manifest holds only what is known before restic
//! runs and only redacted metadata: names, kinds, paths and ids — never a
//! secret value, never command output.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::model::{
    BackupSnapshot, ConfigMetadata, DatabaseSnapshotMeta, EngineSnapshotRef, IntegrityInfo,
    RestoreMetadata, SourceManifest, VerificationLevel,
};

/// The manifest schema this binary writes and reads.
pub const MANIFEST_SCHEMA: &str = "vaultline.manifest/1";
/// The manifest's path relative to its staging directory.
pub const MANIFEST_RELATIVE_PATH: &str = ".vaultline/manifest.json";
/// The marker tag on every Vaultline 3 snapshot.
pub const TAG_MARKER: &str = "vaultline";

/// The manifest staged into every snapshot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RepositoryManifest {
    pub schema: String,
    pub vaultline_version: String,
    /// Vaultline's snapshot id (also the `vl-id` tag).
    pub id: String,
    pub application: String,
    pub policy: String,
    /// When the backup run started (the snapshot's completion time comes
    /// from the engine listing).
    pub started_at: DateTime<Utc>,
    pub source_manifest: SourceManifest,
    pub database_metadata: Vec<DatabaseSnapshotMeta>,
    pub configuration_metadata: ConfigMetadata,
    pub restore_metadata: RestoreMetadata,
}

/// Why a snapshot's manifest could not be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManifestProblem {
    /// The bytes are not a valid manifest, or contradict the tags.
    Corrupt(String),
    /// Written by a newer schema this binary does not read.
    Unsupported(String),
}

impl std::fmt::Display for ManifestProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ManifestProblem::Corrupt(why) => write!(f, "corrupt: {why}"),
            ManifestProblem::Unsupported(schema) => {
                write!(
                    f,
                    "unsupported manifest schema {schema} (this binary reads {MANIFEST_SCHEMA})"
                )
            }
        }
    }
}

impl RepositoryManifest {
    /// The bytes written into the snapshot (compact JSON, trailing newline).
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut bytes = serde_json::to_vec(self).expect("manifest serializes");
        bytes.push(b'\n');
        bytes
    }

    /// Parse manifest bytes read back from a snapshot.
    pub fn parse(bytes: &[u8]) -> Result<Self, ManifestProblem> {
        let value: Value = serde_json::from_slice(bytes)
            .map_err(|e| ManifestProblem::Corrupt(format!("not JSON: {e}")))?;
        let schema = value
            .get("schema")
            .and_then(Value::as_str)
            .ok_or_else(|| ManifestProblem::Corrupt("no schema field".to_string()))?;
        if schema != MANIFEST_SCHEMA {
            return if schema.starts_with("vaultline.manifest/") {
                Err(ManifestProblem::Unsupported(schema.to_string()))
            } else {
                Err(ManifestProblem::Corrupt(format!("unknown schema {schema}")))
            };
        }
        serde_json::from_value(value).map_err(|e| ManifestProblem::Corrupt(e.to_string()))
    }

    /// The manifest must agree with the snapshot's `vl-app` and `vl-id`
    /// tags; a mismatch is treated as corruption, never trusted.
    pub fn check_tags(&self, tags: &[String]) -> Result<(), ManifestProblem> {
        let app = tag_value(tags, "vl-app");
        let id = tag_value(tags, "vl-id");
        if app != Some(self.application.as_str()) {
            return Err(ManifestProblem::Corrupt(format!(
                "manifest application {:?} does not match the vl-app tag {app:?}",
                self.application
            )));
        }
        if id != Some(self.id.as_str()) {
            return Err(ManifestProblem::Corrupt(format!(
                "manifest id {:?} does not match the vl-id tag {id:?}",
                self.id
            )));
        }
        Ok(())
    }

    /// The state record rebuilt from the repository. Verification starts
    /// at L1 (verification history is host-local), and completeness is
    /// unknown: whether restic could read every source item is not in the
    /// snapshot (DECISIONS §12.3).
    pub fn into_snapshot(self, engine_snapshot_id: String, time: DateTime<Utc>) -> BackupSnapshot {
        BackupSnapshot {
            id: self.id,
            application: self.application,
            timestamp: time,
            source_manifest: self.source_manifest,
            database_metadata: self.database_metadata,
            configuration_metadata: self.configuration_metadata,
            engine_snapshot: EngineSnapshotRef {
                engine: "restic".to_string(),
                snapshot_id: engine_snapshot_id,
            },
            integrity: IntegrityInfo {
                engine_verified: false,
                highest_verified_level: VerificationLevel::L1,
                verified_at: None,
            },
            restore_metadata: self.restore_metadata,
            incomplete: Vec::new(),
            completeness_unknown: true,
            policy: self.policy,
        }
    }
}

/// The value of a `key=value` tag.
pub fn tag_value<'a>(tags: &'a [String], key: &str) -> Option<&'a str> {
    tags.iter()
        .find_map(|t| t.strip_prefix(key).and_then(|rest| rest.strip_prefix('=')))
}

/// The tags of a 3.0 snapshot. restic splits a `--tag` value on commas
/// (probe §5), so a manifest path containing one is left out and found by
/// the listing fallback instead.
pub fn snapshot_tags(app: &str, id: &str, policy: &str, manifest_path: &str) -> Vec<String> {
    let mut tags = vec![
        TAG_MARKER.to_string(),
        "vl-format=1".to_string(),
        format!("vl-app={app}"),
        format!("vl-id={id}"),
        format!("vl-policy={policy}"),
    ];
    if !manifest_path.contains(',') {
        tags.push(format!("vl-manifest={manifest_path}"));
    }
    tags
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::SourceManifestEntry;

    fn manifest() -> RepositoryManifest {
        RepositoryManifest {
            schema: MANIFEST_SCHEMA.to_string(),
            vaultline_version: "3.0.0".to_string(),
            id: "thornwa-1-0000abcd".to_string(),
            application: "thornwa".to_string(),
            policy: "default".to_string(),
            started_at: "2026-12-24T10:00:00Z".parse().expect("time"),
            source_manifest: SourceManifest {
                entries: vec![SourceManifestEntry {
                    name: "uploads".to_string(),
                    kind: "files".to_string(),
                    path: None,
                }],
            },
            database_metadata: Vec::new(),
            configuration_metadata: ConfigMetadata {
                note: "n".to_string(),
            },
            restore_metadata: RestoreMetadata {
                reconstructs: vec!["uploads".to_string()],
            },
        }
    }

    #[test]
    fn manifest_round_trips() {
        let m = manifest();
        assert_eq!(RepositoryManifest::parse(&m.to_bytes()), Ok(m));
    }

    #[test]
    fn newer_schema_is_unsupported_and_garbage_is_corrupt() {
        let mut value = serde_json::to_value(manifest()).expect("value");
        value["schema"] = "vaultline.manifest/2".into();
        let bytes = serde_json::to_vec(&value).expect("bytes");
        assert!(matches!(
            RepositoryManifest::parse(&bytes),
            Err(ManifestProblem::Unsupported(s)) if s == "vaultline.manifest/2"
        ));
        assert!(matches!(
            RepositoryManifest::parse(b"{not json"),
            Err(ManifestProblem::Corrupt(_))
        ));
        assert!(matches!(
            RepositoryManifest::parse(b"{\"id\":\"x\"}"),
            Err(ManifestProblem::Corrupt(_))
        ));
        value["schema"] = MANIFEST_SCHEMA.into();
        value.as_object_mut().expect("object").remove("application");
        assert!(matches!(
            RepositoryManifest::parse(&serde_json::to_vec(&value).expect("bytes")),
            Err(ManifestProblem::Corrupt(_))
        ));
    }

    #[test]
    fn tags_must_match_the_manifest() {
        let m = manifest();
        let tags = snapshot_tags(
            "thornwa",
            &m.id,
            "default",
            "/tmp/x/.vaultline/manifest.json",
        );
        assert_eq!(m.check_tags(&tags), Ok(()));
        let wrong = snapshot_tags("other", &m.id, "default", "/p");
        assert!(matches!(
            m.check_tags(&wrong),
            Err(ManifestProblem::Corrupt(_))
        ));
        let wrong = snapshot_tags("thornwa", "thornwa-2-ffff0000", "default", "/p");
        assert!(matches!(
            m.check_tags(&wrong),
            Err(ManifestProblem::Corrupt(_))
        ));
    }

    #[test]
    fn a_comma_path_is_not_tagged() {
        let tags = snapshot_tags("a", "a-1-0", "default", "/tmp/a,b/.vaultline/manifest.json");
        assert!(tag_value(&tags, "vl-manifest").is_none());
        assert!(tags.iter().all(|t| !t.contains(',')));
        let tags = snapshot_tags("a", "a-1-0", "default", "/tmp/ab/.vaultline/manifest.json");
        assert_eq!(
            tag_value(&tags, "vl-manifest"),
            Some("/tmp/ab/.vaultline/manifest.json")
        );
    }

    #[test]
    fn a_rebuilt_snapshot_is_l1_with_unknown_completeness() {
        let s = manifest().into_snapshot(
            "abc".to_string(),
            "2026-12-24T10:05:00Z".parse().expect("t"),
        );
        assert_eq!(s.engine_snapshot.snapshot_id, "abc");
        assert_eq!(s.integrity.highest_verified_level, VerificationLevel::L1);
        assert!(s.completeness_unknown);
        assert!(s.incomplete.is_empty());
    }
}
