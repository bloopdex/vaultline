//! The one stdout JSON document of a `--json` command (DECISIONS §4).
//!
//! Commands never print JSON themselves: they hand their data to [`json`],
//! and [`crate::run`] prints exactly one document once the result is known,
//! adding the contract fields (`schema`, `outcome`, `exit_code`, and
//! `category`/`message` on failure). A failure before any data exists still
//! prints the document, without data fields.

use std::sync::Mutex;

use serde_json::{Map, Value};
use vaultline_core::error::VaultlineError;

static DOC: Mutex<Option<Value>> = Mutex::new(None);

/// Record the command's JSON data (an object). A later call replaces it.
pub fn json(value: Value) {
    *DOC.lock().unwrap_or_else(|p| p.into_inner()) = Some(value);
}

/// Take the recorded data (used by commands that nest others, and by `run`).
pub fn take() -> Option<Value> {
    DOC.lock().unwrap_or_else(|p| p.into_inner()).take()
}

/// The outcome name for an exit code.
pub fn outcome_for(exit_code: i32) -> &'static str {
    match exit_code {
        0 => "success",
        3 => "partial",
        130 => "interrupted",
        _ => "failed",
    }
}

/// Build the final document for `command` from the data and the result.
pub fn document(command: &str, data: Option<Value>, error: Option<&VaultlineError>) -> Value {
    let mut doc = match data {
        Some(Value::Object(map)) => map,
        // Every command records an object; anything else is kept, not lost.
        Some(other) => Map::from_iter([("data".to_string(), other)]),
        None => Map::new(),
    };
    let exit_code = error.map_or(0, VaultlineError::exit_code);
    doc.insert(
        "schema".into(),
        Value::String(format!("vaultline.{command}/1")),
    );
    doc.insert(
        "outcome".into(),
        Value::String(outcome_for(exit_code).into()),
    );
    doc.insert("exit_code".into(), Value::from(exit_code));
    if let Some(err) = error {
        doc.insert(
            "category".into(),
            Value::String(err.category().as_str().into()),
        );
        doc.insert("message".into(), Value::String(err.to_string()));
    }
    Value::Object(doc)
}

#[cfg(test)]
mod tests {
    use super::*;
    use vaultline_core::error::{Category, ErrorKind};

    #[test]
    fn success_document_carries_the_contract_fields() {
        let doc = document(
            "status",
            Some(serde_json::json!({"application": "a"})),
            None,
        );
        assert_eq!(doc["schema"], "vaultline.status/1");
        assert_eq!(doc["outcome"], "success");
        assert_eq!(doc["exit_code"], 0);
        assert_eq!(doc["application"], "a");
        assert!(doc.get("category").is_none());
    }

    #[test]
    fn failure_document_names_category_and_code() {
        let err =
            VaultlineError::categorized(ErrorKind::Operational, Category::Partial, "incomplete");
        let doc = document(
            "backup-run",
            Some(serde_json::json!({"id": "x"})),
            Some(&err),
        );
        assert_eq!(doc["outcome"], "partial");
        assert_eq!(doc["exit_code"], 3);
        assert_eq!(doc["category"], "partial");
        assert_eq!(doc["id"], "x");
        let err = VaultlineError::new(ErrorKind::Config, "bad");
        let doc = document("validate", None, Some(&err));
        assert_eq!(doc["outcome"], "failed");
        assert_eq!(doc["exit_code"], 2);
        assert_eq!(doc["message"], "bad");
    }
}
