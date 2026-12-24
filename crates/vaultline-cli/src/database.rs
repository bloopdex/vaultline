//! Per-engine database capture (ADR-V0-3): consistency through each
//! engine's own tooling — never by copying live database files.
//!
//! - PostgreSQL: `pg_dump --format=custom` (the MVP mechanism). The
//!   connection info travels **sanitized** (password stripped) as
//!   `--dbname`; authentication goes through a temporary PGPASSFILE
//!   (removed after the dump). Credentials never appear in argv.
//! - MySQL/MariaDB: `mysqldump --single-transaction --routines --triggers
//!   --events`; the password travels in the `MYSQL_PWD` environment
//!   variable, never argv.
//! - SQLite: the CLI's `.backup` meta-command (the Online Backup API) —
//!   safe under WAL mode, unlike `cp`.
//!
//! Tool location: `VAULTLINE_PGDUMP` / `VAULTLINE_MYSQLDUMP` /
//! `VAULTLINE_SQLITE3` overrides, else the tool on PATH.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

use tempfile::TempDir;
use tracing::info;

use vaultline_core::error::{ErrorKind, Result, VaultlineError};
use vaultline_core::model::{
    Database, DatabaseConnection, DatabaseSnapshotMeta, DatabaseType, DumpFormat,
};

/// A captured dump: the staging directory (kept alive until the backup
/// finishes) and the dump file inside it.
pub struct Capture {
    pub staging: TempDir,
    pub dump_path: PathBuf,
    pub meta: DatabaseSnapshotMeta,
}

/// Capture one database into a staging dump file. Returns the dump path
/// (which the caller adds to the restic backup) and the snapshot metadata
/// that records exactly how the dump was made.
pub fn capture_database(db: &Database) -> Result<Capture> {
    let timeout = db.timeout_secs.map(std::time::Duration::from_secs);
    let staging = tempfile::tempdir().map_err(|e| {
        VaultlineError::with_source(
            ErrorKind::Io,
            format!(
                "cannot create the staging directory for database \"{}\"",
                db.name
            ),
            e,
        )
    })?;

    let (dump_path, meta) = match db.kind {
        DatabaseType::PostgreSql => {
            let conninfo = resolve_connection_string(&db.connection)?;
            let parsed = parse_conninfo(&conninfo)?;
            let dump_path = staging.path().join(format!("{}.dump", db.name));
            capture_postgresql(&db.name, &parsed, &dump_path, timeout)?;
            (
                dump_path,
                DatabaseSnapshotMeta {
                    name: db.name.clone(),
                    engine: DatabaseType::PostgreSql,
                    mechanism: "pg_dump -Fc".to_string(),
                    dump_format: DumpFormat::Custom,
                    snapshot_path: None,
                },
            )
        }
        DatabaseType::MySql | DatabaseType::MariaDb => {
            let conninfo = resolve_connection_string(&db.connection)?;
            let parsed = parse_conninfo(&conninfo)?;
            let dump_path = staging.path().join(format!("{}.sql", db.name));
            capture_mysql(&db.name, &parsed, &dump_path, timeout)?;
            (
                dump_path,
                DatabaseSnapshotMeta {
                    name: db.name.clone(),
                    engine: db.kind,
                    mechanism: "mysqldump --single-transaction --routines --triggers --events"
                        .to_string(),
                    dump_format: DumpFormat::Sql,
                    snapshot_path: None,
                },
            )
        }
        DatabaseType::Sqlite => {
            let DatabaseConnection::SqlitePath(path) = &db.connection else {
                return Err(VaultlineError::new(
                    ErrorKind::Internal,
                    format!(
                        "database \"{}\" is sqlite but has no path — this is a bug",
                        db.name
                    ),
                ));
            };
            let dump_path = staging.path().join(format!("{}.db", db.name));
            capture_sqlite(&db.name, path, &dump_path, timeout)?;
            (
                dump_path,
                DatabaseSnapshotMeta {
                    name: db.name.clone(),
                    engine: DatabaseType::Sqlite,
                    mechanism: "sqlite3 .backup (Online Backup API)".to_string(),
                    dump_format: DumpFormat::Sql,
                    snapshot_path: None,
                },
            )
        }
    };
    let mut meta = meta;
    meta.snapshot_path = Some(crate::restore::snapshot_path_of(
        &dump_path.display().to_string(),
    ));

    Ok(Capture {
        staging,
        dump_path,
        meta,
    })
}

fn resolve_connection_string(
    connection: &vaultline_core::model::DatabaseConnection,
) -> Result<String> {
    let DatabaseConnection::UrlEnv(env_name) = connection else {
        return Err(VaultlineError::new(
            ErrorKind::Internal,
            "a server database without a connection environment variable — this is a bug"
                .to_string(),
        ));
    };
    std::env::var(env_name).map_err(|_| {
        VaultlineError::categorized(
            ErrorKind::Config,
            vaultline_core::error::Category::Credentials,
            format!("environment variable {env_name} (the database connection string) is not set"),
        )
    })
}

/// A parsed connection description: either a URI (`scheme://user:pass@
/// host:port/db`) or a libpq-style key=value string.
#[derive(Debug, Clone, PartialEq)]
pub struct ConnInfo {
    pub scheme: Option<String>,
    pub user: Option<String>,
    pub password: Option<String>,
    pub host: Option<String>,
    pub port: Option<u16>,
    pub dbname: Option<String>,
    /// Extra key=value pairs (kept verbatim, minus secrets).
    pub extras: BTreeMap<String, String>,
}

impl ConnInfo {
    /// The connection description with every secret removed — safe for
    /// argv.
    pub fn sanitized(&self) -> String {
        if let Some(scheme) = &self.scheme {
            let mut out = format!("{scheme}://");
            if let Some(user) = &self.user {
                // `user` is held decoded; the URI form is encoded again
                // so libpq decodes it to the same name the passfile holds.
                out.push_str(&percent_encode(user));
                out.push('@');
            }
            if let Some(host) = &self.host {
                out.push_str(host);
                if let Some(port) = self.port {
                    out.push_str(&format!(":{port}"));
                }
            }
            if let Some(db) = &self.dbname {
                out.push('/');
                out.push_str(db);
            }
            if !self.extras.is_empty() {
                let query: Vec<String> = self
                    .extras
                    .iter()
                    .map(|(k, v)| format!("{k}={v}"))
                    .collect();
                out.push('?');
                out.push_str(&query.join("&"));
            }
            out
        } else {
            let mut pairs: Vec<String> = Vec::new();
            if let Some(host) = &self.host {
                pairs.push(format!("host={}", quote_value(host)));
            }
            if let Some(port) = self.port {
                pairs.push(format!("port={port}"));
            }
            if let Some(user) = &self.user {
                pairs.push(format!("user={}", quote_value(user)));
            }
            if let Some(db) = &self.dbname {
                pairs.push(format!("dbname={}", quote_value(db)));
            }
            pairs.extend(
                self.extras
                    .iter()
                    .map(|(k, v)| format!("{k}={}", quote_value(v))),
            );
            pairs.join(" ")
        }
    }
}

/// libpq key=value quoting: a value that is empty or holds whitespace, a
/// quote or a backslash is single-quoted with `\'` / `\\` escapes.
fn quote_value(value: &str) -> String {
    if !value.is_empty()
        && !value
            .chars()
            .any(|c| c.is_whitespace() || c == '\'' || c == '\\')
    {
        return value.to_string();
    }
    format!("'{}'", value.replace('\\', "\\\\").replace('\'', "\\'"))
}

/// Parameters that are secrets but cannot be handed to the client tools
/// out of band (pg_dump has no passfile or environment slot for them), so
/// they would end up in argv. Refused rather than leaked (audit M6).
const UNPASSABLE_SECRETS: [&str; 1] = ["sslpassword"];

fn refuse_unpassable(key: &str) -> Result<()> {
    if UNPASSABLE_SECRETS.contains(&key) {
        return Err(VaultlineError::new(
            ErrorKind::Config,
            format!(
                "the database connection string sets {key}, which cannot be passed to the dump tools without putting it on their command line — remove it (protect the client key with file permissions instead)"
            ),
        ));
    }
    Ok(())
}

/// Parse a connection string: URI form or libpq key=value form. The
/// parser is deliberately minimal (the goal is secret separation, not a
/// full driver) — unrecognized pieces are kept as extras. No error message
/// quotes the input: it may contain the password.
pub fn parse_conninfo(value: &str) -> Result<ConnInfo> {
    if value.contains("://") {
        parse_uri(value)
    } else if value.contains('=') {
        parse_key_value(value)
    } else {
        Err(VaultlineError::new(
            ErrorKind::Config,
            "the database connection string is neither a URI (scheme://user:pass@host:port/db) nor a key=value string".to_string(),
        ))
    }
}

/// Decode `%XX` escapes (RFC 3986), as libpq does for URI components.
/// Lenient: a `%` not followed by two hex digits stays literal, so an
/// unencoded `100%` keeps working; a decoding that is not UTF-8 keeps the
/// original text.
fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: u8| (b as char).to_digit(16);
        if let (b'%', Some(hi), Some(lo)) = (
            bytes[i],
            bytes.get(i + 1).and_then(|&b| hex(b)),
            bytes.get(i + 2).and_then(|&b| hex(b)),
        ) {
            out.push((hi * 16 + lo) as u8);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| value.to_string())
}

/// Encode everything outside RFC 3986's unreserved set.
fn percent_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for b in value.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn parse_uri(value: &str) -> Result<ConnInfo> {
    let (scheme, rest) = value.split_once("://").expect("checked contains");
    // The userinfo ends at the LAST '@': passwords routinely contain
    // unencoded '/', '?', ':' or '@', and splitting the path first leaked
    // the tail of such a password into the dbname (and so into argv).
    let (userinfo, after) = match rest.rfind('@') {
        Some(at) => (Some(&rest[..at]), &rest[at + 1..]),
        None => (None, rest),
    };
    let (authority_path, query) = match after.split_once('?') {
        Some((left, query)) => (left, Some(query)),
        None => (after, None),
    };
    let (hostport, dbname) = match authority_path.split_once('/') {
        Some((left, db)) => (left, Some(db.to_string()).filter(|d| !d.is_empty())),
        None => (authority_path, None),
    };
    // Userinfo is percent-encoded in a URI (RFC 3986; libpq decodes it),
    // so an encoded password such as `p%40ss` means `p@ss`. Before 2.0.2
    // it reached the passfile / MYSQL_PWD still encoded and failed to
    // authenticate.
    let (user, mut password) = match userinfo.and_then(|u| u.split_once(':')) {
        Some((u, p)) => (Some(percent_decode(u)), Some(percent_decode(p))),
        None => (userinfo.map(percent_decode), None),
    };
    let (host, port) = match hostport.rsplit_once(':') {
        Some((h, p)) => (Some(h.to_string()), p.parse::<u16>().ok()),
        None => {
            if hostport.is_empty() {
                (None, None)
            } else {
                (Some(hostport.to_string()), None)
            }
        }
    };
    let mut extras = BTreeMap::new();
    for pair in query.unwrap_or("").split('&').filter(|p| !p.is_empty()) {
        let (key, val) = pair.split_once('=').unwrap_or((pair, ""));
        refuse_unpassable(key)?;
        if key == "password" {
            // A query-string password is a password like any other: it
            // goes to the passfile / MYSQL_PWD, never back into argv.
            password = Some(percent_decode(val));
        } else {
            extras.insert(key.to_string(), val.to_string());
        }
    }
    Ok(ConnInfo {
        scheme: Some(scheme.to_string()),
        user,
        password,
        host,
        port,
        dbname,
        extras,
    })
}

/// libpq key=value syntax: `key = value` pairs separated by whitespace;
/// a value may be single-quoted, and `\` escapes the next character.
fn parse_key_value(value: &str) -> Result<ConnInfo> {
    let mut info = ConnInfo {
        scheme: None,
        user: None,
        password: None,
        host: None,
        port: None,
        dbname: None,
        extras: BTreeMap::new(),
    };
    let invalid = |n: usize, what: &str| {
        VaultlineError::new(
            ErrorKind::Config,
            format!(
                "invalid database connection string: parameter {n} {what} (the text is not shown in case it holds the password)"
            ),
        )
    };
    let mut chars = value.chars().peekable();
    let mut n = 0;
    loop {
        while chars.next_if(|c| c.is_whitespace()).is_some() {}
        if chars.peek().is_none() {
            break;
        }
        n += 1;
        let mut key = String::new();
        while let Some(c) = chars.next_if(|c| *c != '=' && !c.is_whitespace()) {
            key.push(c);
        }
        while chars.next_if(|c| c.is_whitespace()).is_some() {}
        if key.is_empty() || chars.next() != Some('=') {
            return Err(invalid(n, "is not key=value"));
        }
        while chars.next_if(|c| c.is_whitespace()).is_some() {}
        let mut val = String::new();
        if chars.next_if_eq(&'\'').is_some() {
            loop {
                match chars.next() {
                    None => return Err(invalid(n, "has an unterminated quoted value")),
                    Some('\'') => break,
                    Some('\\') => match chars.next() {
                        Some(c) => val.push(c),
                        None => return Err(invalid(n, "has an unterminated quoted value")),
                    },
                    Some(c) => val.push(c),
                }
            }
        } else {
            while let Some(c) = chars.next_if(|c| !c.is_whitespace()) {
                if c == '\\' {
                    if let Some(escaped) = chars.next() {
                        val.push(escaped);
                    }
                } else {
                    val.push(c);
                }
            }
        }
        refuse_unpassable(&key)?;
        match key.as_str() {
            "host" => info.host = Some(val),
            "port" => {
                info.port = Some(
                    val.parse::<u16>()
                        .map_err(|_| invalid(n, "(port) is not a port number"))?,
                )
            }
            "user" => info.user = Some(val),
            "password" => info.password = Some(val),
            "dbname" => info.dbname = Some(val),
            _ => {
                info.extras.insert(key, val);
            }
        }
    }
    Ok(info)
}

pub(crate) fn locate_tool(env_name: &str, tool_name: &str) -> Result<PathBuf> {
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

fn stderr_tail(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    text.lines().rev().take(3).collect::<Vec<_>>().join(" | ")
}

/// A temporary PostgreSQL password file (the pgpass format:
/// host:port:dbname:user:password), created only when the connection has a
/// password. Removed when dropped.
pub struct PgPassfile {
    _file: tempfile::NamedTempFile,
    path: PathBuf,
}

impl PgPassfile {
    /// Create the passfile for a parsed connection, or `None` for
    /// passwordless (trust) connections. The entry's database field is
    /// the connection's own database (the strict match a dump uses).
    pub fn for_conninfo(conn: &ConnInfo) -> Result<Option<Self>> {
        Self::write(conn, None)
    }

    /// Create the passfile for a restore INTO a target database:
    /// `target_dbname` (the `pg_restore --dbname`) becomes the entry's
    /// database field — pgpass matches per database, and an entry with
    /// the source database would send no password for the target
    /// connection (found by the first hosted pg round trip, where the
    /// Windows shim's PGPASSWORD extraction had masked it).
    pub fn for_conninfo_targeting(
        conn: &ConnInfo,
        target_dbname: Option<&str>,
    ) -> Result<Option<Self>> {
        Self::write(conn, target_dbname)
    }

    fn write(conn: &ConnInfo, target_dbname: Option<&str>) -> Result<Option<Self>> {
        let Some(password) = &conn.password else {
            return Ok(None);
        };
        let mut file = tempfile::NamedTempFile::new().map_err(|e| {
            VaultlineError::with_source(ErrorKind::Io, "cannot create the PGPASSFILE", e)
        })?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(file.path(), std::fs::Permissions::from_mode(0o600)).map_err(
                |e| {
                    VaultlineError::with_source(
                        ErrorKind::Io,
                        "cannot restrict the PGPASSFILE permissions",
                        e,
                    )
                },
            )?;
        }
        // pgpass fields escape ':' and '\\' with a backslash; unescaped, a
        // password holding either never matched.
        let esc = |v: &str| v.replace('\\', "\\\\").replace(':', "\\:");
        let line = format!(
            "{}:{}:{}:{}:{}\n",
            esc(conn.host.as_deref().unwrap_or("localhost")),
            conn.port
                .map(|p| p.to_string())
                .unwrap_or_else(|| "*".to_string()),
            esc(target_dbname.or(conn.dbname.as_deref()).unwrap_or("*")),
            esc(conn.user.as_deref().unwrap_or("*")),
            esc(password),
        );
        file.write_all(line.as_bytes()).map_err(|e| {
            VaultlineError::with_source(ErrorKind::Io, "cannot write the PGPASSFILE", e)
        })?;
        file.flush().map_err(|e| {
            VaultlineError::with_source(ErrorKind::Io, "cannot write the PGPASSFILE", e)
        })?;
        let path = file.path().to_path_buf();
        Ok(Some(Self { _file: file, path }))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// PostgreSQL: dump to the staging file via stdout capture; authentication
/// through a temporary PGPASSFILE so the password never reaches argv.
fn capture_postgresql(
    name: &str,
    conn: &ConnInfo,
    dump_path: &Path,
    timeout: Option<std::time::Duration>,
) -> Result<()> {
    let pg_dump = locate_tool("VAULTLINE_PGDUMP", "pg_dump")?;
    let auth = PgPassfile::for_conninfo(conn)?;
    info!(database = name, tool = %pg_dump.display(), "running pg_dump");
    let mut command = crate::process::Cmd::new(&pg_dump);
    command
        .args(["--format=custom", "--dbname"])
        .arg(conn.sanitized());
    if let Some(passfile) = &auth {
        command.env("PGPASSFILE", passfile.path());
    }
    let output = command.timeout(timeout).output_or(|e| {
        VaultlineError::with_source(
            ErrorKind::Operational,
            format!(
                "cannot start pg_dump ({}): install it or set VAULTLINE_PGDUMP",
                pg_dump.display()
            ),
            e,
        )
    })?;
    if !output.status.success() {
        return Err(VaultlineError::new(
            ErrorKind::Operational,
            format!(
                "pg_dump failed for database \"{name}\": {}",
                stderr_tail(&output.stderr)
            ),
        ));
    }
    // A dump that exits 0 with garbage output is not a dump: the -Fc
    // custom format always begins with the PGDMP signature. Checking it
    // here turns a silently-useless snapshot into a named failure at
    // backup time (the 1.0-finalization finding — previously only the
    // test suite verified the magic, post-hoc).
    if !output.stdout.starts_with(b"PGDMP") {
        return Err(VaultlineError::new(
            ErrorKind::Operational,
            format!(
                "pg_dump for database \"{name}\" produced an invalid custom-format dump (missing the PGDMP signature; {} byte(s) captured) — the backup is aborted rather than recording a useless snapshot",
                output.stdout.len()
            ),
        ));
    }
    std::fs::write(dump_path, &output.stdout).map_err(|e| {
        VaultlineError::with_source(
            ErrorKind::Io,
            format!("cannot write the dump file {}", dump_path.display()),
            e,
        )
    })
}

/// MySQL/MariaDB: `mysqldump` with the transactional consistency flags;
/// the password travels in MYSQL_PWD, never argv.
fn capture_mysql(
    name: &str,
    conn: &ConnInfo,
    dump_path: &Path,
    timeout: Option<std::time::Duration>,
) -> Result<()> {
    let mysqldump = locate_tool("VAULTLINE_MYSQLDUMP", "mysqldump")?;
    let mut command = crate::process::Cmd::new(&mysqldump);
    command.args([
        "--single-transaction",
        "--routines",
        "--triggers",
        "--events",
    ]);
    if let Some(host) = &conn.host {
        command.arg("--host").arg(host);
    }
    if let Some(port) = conn.port {
        command.arg("--port").arg(port.to_string());
    }
    if let Some(user) = &conn.user {
        command.arg("--user").arg(user);
    }
    if let Some(password) = &conn.password {
        command.env("MYSQL_PWD", password);
    }
    if let Some(dbname) = &conn.dbname {
        // The dbname is positional, deliberately NOT `--databases`:
        // `--databases` embeds CREATE DATABASE / USE statements in the
        // dump, which would override the declared restore target (a dump
        // restored into a renamed database would recreate and load the
        // ORIGINAL name). Found by the MySQL restore round trip
        // (2026-09-07), before any user hit it.
        command.arg(dbname);
    }
    info!(database = name, tool = %mysqldump.display(), "running mysqldump");
    let output = command.timeout(timeout).output_or(|e| {
        VaultlineError::with_source(
            ErrorKind::Operational,
            format!(
                "cannot start mysqldump ({}): install it or set VAULTLINE_MYSQLDUMP",
                mysqldump.display()
            ),
            e,
        )
    })?;
    if !output.status.success() {
        return Err(VaultlineError::new(
            ErrorKind::Operational,
            format!(
                "mysqldump failed for database \"{name}\": {}",
                stderr_tail(&output.stderr)
            ),
        ));
    }
    std::fs::write(dump_path, &output.stdout).map_err(|e| {
        VaultlineError::with_source(
            ErrorKind::Io,
            format!("cannot write the dump file {}", dump_path.display()),
            e,
        )
    })
}

/// SQLite: the CLI's `.backup` meta-command — the Online Backup API,
/// consistent even under WAL mode (unlike `cp`).
fn capture_sqlite(
    name: &str,
    db_path: &str,
    dump_path: &Path,
    timeout: Option<std::time::Duration>,
) -> Result<()> {
    // sqlite3 CREATES a missing database on open: a typo'd or moved path
    // backed up an empty database and left an empty file at the live
    // path (audit H4). Only an existing regular file is captured.
    match std::fs::metadata(db_path) {
        Ok(meta) if meta.is_file() => {}
        Ok(_) => {
            return Err(VaultlineError::new(
                ErrorKind::Operational,
                format!(
                    "SQLite database \"{name}\": {db_path} is not a file — nothing was backed up"
                ),
            ));
        }
        Err(e) => {
            return Err(VaultlineError::with_source(
                ErrorKind::Operational,
                format!(
                    "SQLite database \"{name}\": cannot access {db_path} (it does not exist, or this user cannot read it) — nothing was backed up"
                ),
                e,
            ));
        }
    }
    let sqlite3 = locate_tool("VAULTLINE_SQLITE3", "sqlite3")?;
    info!(database = name, tool = %sqlite3.display(), "running sqlite3 .backup");
    let output = crate::process::Cmd::new(&sqlite3)
        .arg(db_path)
        .arg(format!(".backup '{}'", dump_path.display()))
        .timeout(timeout)
        .output_or(|e| {
            VaultlineError::with_source(
                ErrorKind::Operational,
                format!(
                    "cannot start sqlite3 ({}): install it or set VAULTLINE_SQLITE3",
                    sqlite3.display()
                ),
                e,
            )
        })?;
    if !output.status.success() {
        return Err(VaultlineError::new(
            ErrorKind::Operational,
            format!(
                "sqlite3 .backup failed for database \"{name}\": {}",
                stderr_tail(&output.stderr)
            ),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uri_parsing_extracts_every_component() {
        let info =
            parse_conninfo("postgresql://user:secret@db.example.com:5433/app").expect("parse");
        assert_eq!(info.scheme.as_deref(), Some("postgresql"));
        assert_eq!(info.user.as_deref(), Some("user"));
        assert_eq!(info.password.as_deref(), Some("secret"));
        assert_eq!(info.host.as_deref(), Some("db.example.com"));
        assert_eq!(info.port, Some(5433));
        assert_eq!(info.dbname.as_deref(), Some("app"));
    }

    #[test]
    fn percent_encoded_userinfo_is_decoded_and_never_leaks() {
        let info = parse_conninfo("postgresql://app%40corp:p%40ss%2Fw%3A1@db/app").expect("parse");
        assert_eq!(info.user.as_deref(), Some("app@corp"));
        assert_eq!(info.password.as_deref(), Some("p@ss/w:1"));
        assert_eq!(info.dbname.as_deref(), Some("app"));
        // The argv form re-encodes the user (libpq decodes it back to the
        // passfile's name) and never carries the password.
        let sanitized = info.sanitized();
        assert_eq!(sanitized, "postgresql://app%40corp@db/app");
        // The query-string password is a URI component too.
        let query = parse_conninfo("postgresql://u@db/app?password=a%26b").expect("parse");
        assert_eq!(query.password.as_deref(), Some("a&b"));
    }

    #[test]
    fn invalid_or_literal_percent_signs_are_kept() {
        assert_eq!(percent_decode("100%"), "100%");
        assert_eq!(percent_decode("%zz%4"), "%zz%4");
        assert_eq!(percent_decode("a%2"), "a%2");
        assert_eq!(percent_decode("%41%42"), "AB");
        // Not UTF-8 once decoded: the original text is kept.
        assert_eq!(percent_decode("%FF"), "%FF");
        assert_eq!(percent_decode("%C3%A9"), "é");
        assert_eq!(percent_encode("a b@c%"), "a%20b%40c%25");
    }

    #[test]
    fn uri_without_password_or_port_parses() {
        let info = parse_conninfo("mysql://root@localhost/app").expect("parse");
        assert_eq!(info.user.as_deref(), Some("root"));
        assert_eq!(info.password, None);
        assert_eq!(info.port, None);
    }

    #[test]
    fn key_value_parsing_extracts_and_preserves_extras() {
        let info = parse_conninfo(
            "host=localhost port=5432 user=app password=hunter2 dbname=app sslmode=require",
        )
        .expect("parse");
        assert_eq!(info.host.as_deref(), Some("localhost"));
        assert_eq!(info.port, Some(5432));
        assert_eq!(info.password.as_deref(), Some("hunter2"));
        assert_eq!(
            info.extras.get("sslmode").map(String::as_str),
            Some("require")
        );
    }

    #[test]
    fn sanitized_uri_never_contains_the_password() {
        let info =
            parse_conninfo("postgresql://user:secret@db.example.com:5433/app").expect("parse");
        let clean = info.sanitized();
        assert!(!clean.contains("secret"), "{clean}");
        assert!(clean.contains("user@db.example.com:5433/app"), "{clean}");
    }

    #[test]
    fn sanitized_key_value_never_contains_the_password() {
        let info = parse_conninfo("host=h port=1 user=u password=s3cret dbname=d").expect("parse");
        let clean = info.sanitized();
        assert!(!clean.contains("s3cret"), "{clean}");
        assert!(clean.contains("host=h"), "{clean}");
        assert!(clean.contains("dbname=d"), "{clean}");
    }

    #[test]
    fn unparsable_connection_strings_are_config_errors() {
        let err = parse_conninfo("just-a-dbname").expect_err("no scheme, no =");
        assert_eq!(err.kind, ErrorKind::Config);
        // The error locates the broken pair without quoting it: the text
        // may be (part of) the password.
        let err = parse_conninfo("host=localhost nonsense").expect_err("broken pair");
        assert!(err.to_string().contains("parameter 2"), "{err}");
        assert!(!err.to_string().contains("nonsense"), "{err}");
    }

    #[test]
    fn no_password_shape_reaches_argv_or_errors() {
        // Regression (audit M6). Every case: the secret parses into
        // `password` and appears nowhere in the sanitized (argv) form.
        let secret = "pa/ss?w@rd:UNIQUE-5521";
        for (conninfo, dbname) in [
            (format!("postgresql://app:{secret}@db:5432/prod"), "prod"),
            (
                format!(
                    "postgresql://app@db:5432/prod?password={}&sslmode=require",
                    "pw-UNIQUE-5521"
                ),
                "prod",
            ),
            (
                format!(
                    "host=db user=app password='{}' dbname=prod",
                    "two words UNIQUE-5521"
                ),
                "prod",
            ),
            (
                format!("host = db password = {} dbname=prod", "x\\ y-UNIQUE-5521"),
                "prod",
            ),
        ] {
            let info = parse_conninfo(&conninfo).unwrap_or_else(|e| panic!("{conninfo}: {e}"));
            let clean = info.sanitized();
            assert!(!clean.contains("UNIQUE-5521"), "{conninfo} -> {clean}");
            assert!(
                info.password
                    .as_deref()
                    .is_some_and(|p| p.contains("UNIQUE-5521")),
                "{conninfo}"
            );
            assert_eq!(info.dbname.as_deref(), Some(dbname), "{conninfo}");
            assert_eq!(info.host.as_deref(), Some("db"), "{conninfo}");
        }
        assert_eq!(
            parse_conninfo(&format!("postgresql://app:{secret}@db/prod"))
                .expect("parse")
                .password
                .as_deref(),
            Some(secret)
        );
        // Non-secret query parameters survive into argv.
        let info = parse_conninfo("postgresql://app:pw@db/prod?sslmode=require").expect("parse");
        assert_eq!(info.sanitized(), "postgresql://app@db/prod?sslmode=require");
        // Quoted values round-trip through the sanitized key=value form.
        let info = parse_conninfo("host=db application_name='nightly run'").expect("parse");
        assert_eq!(info.sanitized(), "host=db application_name='nightly run'");
        // sslpassword cannot be passed out of band: refused, not leaked.
        for conninfo in [
            "postgresql://app@db/prod?sslpassword=k-UNIQUE-5521",
            "host=db sslpassword=k-UNIQUE-5521",
        ] {
            let err = parse_conninfo(conninfo).expect_err("sslpassword");
            assert!(err.to_string().contains("sslpassword"), "{err}");
            assert!(!err.to_string().contains("UNIQUE-5521"), "{err}");
        }
        // Unterminated quotes are errors that do not quote the input.
        let err = parse_conninfo("host=db password='open-UNIQUE-5521").expect_err("open quote");
        assert!(!err.to_string().contains("UNIQUE-5521"), "{err}");
    }

    #[test]
    fn pgpass_fields_escape_colons_and_backslashes() {
        let info =
            parse_conninfo("host=db user=app password='a:b\\\\c' dbname=prod").expect("parse");
        let auth = PgPassfile::for_conninfo(&info)
            .expect("passfile")
            .expect("pw");
        let contents = std::fs::read_to_string(auth.path()).expect("read");
        assert_eq!(contents, "db:*:prod:app:a\\:b\\\\c\n");
    }

    #[test]
    fn pgpass_line_has_the_documented_shape() {
        let info =
            parse_conninfo("postgresql://user:secret@db.example.com:5433/app").expect("parse");
        let auth = PgPassfile::for_conninfo(&info)
            .expect("passfile")
            .expect("password present");
        let contents = std::fs::read_to_string(auth.path()).expect("read");
        assert_eq!(contents, "db.example.com:5433:app:user:secret\n");
    }

    #[test]
    fn passfile_targeting_writes_the_target_database_field() {
        // pgpass matches per database — an entry carrying the SOURCE
        // database sends no password when pg_restore connects to the
        // TARGET database (the first-hosted-run pg round trip found
        // exactly this, masked locally by the Windows shim's PGPASSWORD
        // extraction).
        let info =
            parse_conninfo("postgresql://user:secret@db.example.com:5433/app").expect("parse");
        let auth = PgPassfile::for_conninfo_targeting(&info, Some("app2"))
            .expect("passfile")
            .expect("password present");
        let contents = std::fs::read_to_string(auth.path()).expect("read");
        assert_eq!(contents, "db.example.com:5433:app2:user:secret\n");

        // Without a target the entry keeps the connection's own database.
        let auth = PgPassfile::for_conninfo_targeting(&info, None)
            .expect("passfile")
            .expect("password present");
        let contents = std::fs::read_to_string(auth.path()).expect("read");
        assert_eq!(contents, "db.example.com:5433:app:user:secret\n");
    }
}
