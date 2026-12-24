//! The single error type crossing the CLI boundary, with the documented
//! 3.0 exit-code contract (docs/exit-codes.md, DECISIONS §4). Every error
//! carries a stable [`Category`]; the category decides the exit code.
//!
//! Diagnostics explain, they do not just fail (SOT Section 10.8): validation
//! failures are aggregated into [`ValidationError`] lists, never reported
//! first-error-only.

use std::fmt;

/// The failure family; determines the process exit code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    /// Configuration is missing, unparsable, or fails validation.
    Config,
    /// The command line was used incorrectly.
    Usage,
    /// A required resource (file, directory) could not be read or written.
    Io,
    /// An operation started but could not complete (engine, network).
    Operational,
    /// A feature that exists in the model but is not implemented yet.
    Unsupported,
    /// An invariant was violated — a bug, not an input problem.
    Internal,
}

/// The stable failure category of the automation contract. Names may be
/// added, never renamed; each maps to exactly one exit code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Category {
    Config,
    Usage,
    Io,
    Operational,
    StorageIo,
    Network,
    SourceUnreadable,
    DumpFailed,
    HookFailed,
    RestoreConflict,
    Internal,
    Partial,
    HistoryIo,
    ManifestUnverified,
    VerificationFailed,
    LockBusy,
    Credentials,
    RepositoryMissing,
    Dependency,
    Timeout,
    Interrupted,
}

impl Category {
    /// Every category, for the contract table test and the docs.
    pub const ALL: [Category; 21] = [
        Category::Config,
        Category::Usage,
        Category::Io,
        Category::Operational,
        Category::StorageIo,
        Category::Network,
        Category::SourceUnreadable,
        Category::DumpFailed,
        Category::HookFailed,
        Category::RestoreConflict,
        Category::Internal,
        Category::Partial,
        Category::HistoryIo,
        Category::ManifestUnverified,
        Category::VerificationFailed,
        Category::LockBusy,
        Category::Credentials,
        Category::RepositoryMissing,
        Category::Dependency,
        Category::Timeout,
        Category::Interrupted,
    ];

    /// The stable name, as printed in `--json` and history.
    pub fn as_str(self) -> &'static str {
        match self {
            Category::Config => "config",
            Category::Usage => "usage",
            Category::Io => "io",
            Category::Operational => "operational",
            Category::StorageIo => "storage-io",
            Category::Network => "network",
            Category::SourceUnreadable => "source-unreadable",
            Category::DumpFailed => "dump-failed",
            Category::HookFailed => "hook-failed",
            Category::RestoreConflict => "restore-conflict",
            Category::Internal => "internal",
            Category::Partial => "partial",
            Category::HistoryIo => "history-io",
            Category::ManifestUnverified => "manifest-unverified",
            Category::VerificationFailed => "verification-failed",
            Category::LockBusy => "lock-busy",
            Category::Credentials => "credentials",
            Category::RepositoryMissing => "repository-missing",
            Category::Dependency => "dependency",
            Category::Timeout => "timeout",
            Category::Interrupted => "interrupted",
        }
    }

    /// The documented exit code (DECISIONS §4).
    pub fn exit_code(self) -> i32 {
        match self {
            Category::Config | Category::Usage => 2,
            Category::Partial | Category::HistoryIo | Category::ManifestUnverified => 3,
            Category::VerificationFailed => 4,
            Category::LockBusy => 5,
            Category::Credentials => 6,
            Category::RepositoryMissing => 7,
            Category::Dependency => 8,
            Category::Timeout => 9,
            Category::Interrupted => 130,
            Category::Io
            | Category::Operational
            | Category::StorageIo
            | Category::Network
            | Category::SourceUnreadable
            | Category::DumpFailed
            | Category::HookFailed
            | Category::RestoreConflict
            | Category::Internal => 1,
        }
    }
}

impl fmt::Display for Category {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The error type crossing the CLI boundary. Carries the failure family, an
/// optional explicit category (else derived from the family), a human
/// message, and an optional underlying source error.
#[derive(Debug)]
pub struct VaultlineError {
    pub kind: ErrorKind,
    pub category: Option<Category>,
    pub message: String,
    pub source: Option<Box<dyn std::error::Error + Send + Sync>>,
}

impl VaultlineError {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            category: None,
            message: message.into(),
            source: None,
        }
    }

    /// A new error with an explicit contract category.
    pub fn categorized(kind: ErrorKind, category: Category, message: impl Into<String>) -> Self {
        Self::new(kind, message).with_category(category)
    }

    /// Set the contract category (builder style).
    pub fn with_category(mut self, category: Category) -> Self {
        self.category = Some(category);
        self
    }

    pub fn with_source(
        kind: ErrorKind,
        message: impl Into<String>,
        source: impl std::error::Error + Send + Sync + 'static,
    ) -> Self {
        Self {
            kind,
            category: None,
            message: message.into(),
            source: Some(Box::new(source)),
        }
    }

    /// The contract category: the explicit one, else the family's default.
    pub fn category(&self) -> Category {
        self.category.unwrap_or(match self.kind {
            ErrorKind::Config | ErrorKind::Unsupported => Category::Config,
            ErrorKind::Usage => Category::Usage,
            ErrorKind::Io => Category::Io,
            ErrorKind::Operational => Category::Operational,
            ErrorKind::Internal => Category::Internal,
        })
    }

    /// The documented exit-code contract (decided by the category).
    pub fn exit_code(&self) -> i32 {
        self.category().exit_code()
    }
}

impl fmt::Display for VaultlineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.message)?;
        if let Some(source) = &self.source {
            write!(f, ": {source}")?;
        }
        Ok(())
    }
}

impl std::error::Error for VaultlineError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.source
            .as_deref()
            .map(|s| s as &(dyn std::error::Error + 'static))
    }
}

/// One aggregated validation failure, carrying the configuration path that
/// caused it (e.g. `application.name`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidationError {
    pub path: String,
    pub message: String,
}

impl ValidationError {
    pub fn new(path: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            message: message.into(),
        }
    }
}

impl fmt::Display for ValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.path, self.message)
    }
}

/// A non-blocking diagnostic: the configuration is valid, but something is
/// worth the operator's attention.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Warning {
    pub message: String,
}

impl Warning {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for Warning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.message)
    }
}

pub type Result<T> = std::result::Result<T, VaultlineError>;

#[cfg(test)]
mod tests {
    use super::*;
    use std::error::Error as _;
    use std::io;

    #[test]
    fn exit_codes_follow_the_contract() {
        assert_eq!(VaultlineError::new(ErrorKind::Config, "bad").exit_code(), 2);
        assert_eq!(VaultlineError::new(ErrorKind::Usage, "bad").exit_code(), 2);
        assert_eq!(
            VaultlineError::new(ErrorKind::Unsupported, "bad").exit_code(),
            2
        );
        assert_eq!(VaultlineError::new(ErrorKind::Io, "bad").exit_code(), 1);
        assert_eq!(
            VaultlineError::new(ErrorKind::Operational, "bad").exit_code(),
            1
        );
        assert_eq!(
            VaultlineError::new(ErrorKind::Internal, "bad").exit_code(),
            1
        );
    }

    #[test]
    fn exit_code_table() {
        // DECISIONS §4: the full table, pinned. A change here is a contract
        // change and needs a schema/major decision, not a test edit.
        let expected: [(&str, i32); 21] = [
            ("config", 2),
            ("usage", 2),
            ("io", 1),
            ("operational", 1),
            ("storage-io", 1),
            ("network", 1),
            ("source-unreadable", 1),
            ("dump-failed", 1),
            ("hook-failed", 1),
            ("restore-conflict", 1),
            ("internal", 1),
            ("partial", 3),
            ("history-io", 3),
            ("manifest-unverified", 3),
            ("verification-failed", 4),
            ("lock-busy", 5),
            ("credentials", 6),
            ("repository-missing", 7),
            ("dependency", 8),
            ("timeout", 9),
            ("interrupted", 130),
        ];
        for (category, (name, code)) in Category::ALL.iter().zip(expected) {
            assert_eq!(category.as_str(), name);
            assert_eq!(category.exit_code(), code, "{name}");
        }
        let err = VaultlineError::categorized(ErrorKind::Operational, Category::LockBusy, "x");
        assert_eq!(err.exit_code(), 5);
        assert_eq!(err.category().as_str(), "lock-busy");
    }

    #[test]
    fn display_includes_source_chain() {
        let err = VaultlineError::with_source(
            ErrorKind::Io,
            "cannot read configuration",
            io::Error::new(io::ErrorKind::NotFound, "no such file"),
        );
        assert_eq!(err.to_string(), "cannot read configuration: no such file");
        assert!(err.source().is_some());
    }

    #[test]
    fn validation_errors_format_with_path() {
        let err = ValidationError::new("application.name", "must be lowercase");
        assert_eq!(err.to_string(), "application.name: must be lowercase");
    }
}
