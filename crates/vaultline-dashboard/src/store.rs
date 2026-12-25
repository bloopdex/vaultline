//! The dashboard's own data: one SQLite file (ADR-015 decision 8).
//! Never Vaultline's state directory, never a repository.

use chrono::{DateTime, Duration, Utc};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::Path;

/// Each entry moves the schema from version `index` to `index + 1`.
const MIGRATIONS: &[&str] = &[
    // 1: accounts, sessions, audit, settings, preferences, notification reads,
    //    operations the dashboard started.
    "CREATE TABLE users (
        id INTEGER PRIMARY KEY,
        username TEXT NOT NULL UNIQUE,
        display_name TEXT NOT NULL,
        role TEXT NOT NULL CHECK (role IN ('admin','operator','viewer')),
        password_hash TEXT NOT NULL,
        active INTEGER NOT NULL DEFAULT 1,
        must_change_password INTEGER NOT NULL DEFAULT 0,
        created_at TEXT NOT NULL,
        updated_at TEXT NOT NULL,
        last_login_at TEXT,
        password_changed_at TEXT NOT NULL,
        failed_logins INTEGER NOT NULL DEFAULT 0,
        locked_until TEXT,
        totp_secret TEXT,
        totp_pending_secret TEXT,
        totp_last_step INTEGER,
        recovery_codes TEXT NOT NULL DEFAULT '[]'
     );
     CREATE TABLE sessions (
        id TEXT PRIMARY KEY,
        token_hash TEXT NOT NULL UNIQUE,
        user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        state TEXT NOT NULL CHECK (state IN ('active','mfa-pending')),
        csrf_token TEXT NOT NULL,
        created_at TEXT NOT NULL,
        last_seen_at TEXT NOT NULL,
        expires_at TEXT NOT NULL,
        reauth_until TEXT,
        ip TEXT NOT NULL,
        user_agent TEXT NOT NULL
     );
     CREATE INDEX sessions_user ON sessions(user_id);
     CREATE TABLE audit (
        id INTEGER PRIMARY KEY,
        at TEXT NOT NULL,
        event TEXT NOT NULL,
        outcome TEXT NOT NULL,
        user_id INTEGER,
        username TEXT,
        ip TEXT,
        target TEXT,
        detail TEXT NOT NULL DEFAULT '{}'
     );
     CREATE INDEX audit_at ON audit(at);
     CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
     CREATE TABLE preferences (
        user_id INTEGER PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
        value TEXT NOT NULL
     );
     CREATE TABLE notification_reads (
        user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        key TEXT NOT NULL,
        read_at TEXT NOT NULL,
        PRIMARY KEY (user_id, key)
     );
     CREATE TABLE started_operations (
        op_id TEXT NOT NULL,
        op_started_at TEXT NOT NULL,
        username TEXT NOT NULL,
        app TEXT NOT NULL,
        kind TEXT NOT NULL,
        at TEXT NOT NULL,
        PRIMARY KEY (op_id, op_started_at)
     );",
];

pub const SCHEMA_VERSION: i64 = MIGRATIONS.len() as i64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Admin,
    Operator,
    Viewer,
}

impl Role {
    pub fn parse(s: &str) -> Option<Role> {
        match s {
            "admin" => Some(Role::Admin),
            "operator" => Some(Role::Operator),
            "viewer" => Some(Role::Viewer),
            _ => None,
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Admin => "admin",
            Role::Operator => "operator",
            Role::Viewer => "viewer",
        }
    }
}

#[derive(Debug, Clone)]
pub struct User {
    pub id: i64,
    pub username: String,
    pub display_name: String,
    pub role: Role,
    pub password_hash: String,
    pub active: bool,
    pub must_change_password: bool,
    pub created_at: String,
    pub last_login_at: Option<String>,
    pub failed_logins: i64,
    pub locked_until: Option<String>,
    pub totp_secret: Option<String>,
    pub totp_pending_secret: Option<String>,
    pub totp_last_step: Option<i64>,
    pub recovery_codes: Vec<String>,
}

impl User {
    pub fn mfa_enabled(&self) -> bool {
        self.totp_secret.is_some()
    }
    /// What an administrator sees.
    pub fn admin_json(&self) -> Value {
        json!({
            "id": self.id, "username": self.username, "display_name": self.display_name,
            "role": self.role.as_str(), "active": self.active,
            "must_change_password": self.must_change_password, "mfa_enabled": self.mfa_enabled(),
            "created_at": self.created_at, "last_login_at": self.last_login_at,
            "failed_logins": self.failed_logins, "locked_until": self.locked_until,
        })
    }
}

#[derive(Debug, Clone)]
pub struct Session {
    pub id: String,
    pub user_id: i64,
    pub state: String,
    pub csrf_token: String,
    pub created_at: String,
    pub last_seen_at: String,
    pub expires_at: String,
    pub reauth_until: Option<String>,
    pub ip: String,
    pub user_agent: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub session_idle_minutes: i64,
    pub session_max_hours: i64,
    pub operator_can_restore: bool,
    pub admin_can_overwrite: bool,
    pub require_mfa_for_admins: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            session_idle_minutes: 30,
            session_max_hours: 12,
            operator_can_restore: true,
            admin_can_overwrite: false,
            require_mfa_for_admins: false,
        }
    }
}

impl Settings {
    pub fn problem(&self) -> Option<&'static str> {
        if !(5..=240).contains(&self.session_idle_minutes) {
            return Some("session_idle_minutes is 5 to 240");
        }
        if !(1..=72).contains(&self.session_max_hours) {
            return Some("session_max_hours is 1 to 72");
        }
        None
    }
}

pub fn now() -> DateTime<Utc> {
    Utc::now()
}

pub fn ts(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

pub fn parse_ts(s: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(s)
        .ok()
        .map(|t| t.with_timezone(&Utc))
}

pub struct Store {
    pub conn: Connection,
}

pub type Result<T> = std::result::Result<T, String>;

fn e(err: rusqlite::Error) -> String {
    format!("dashboard database: {err}")
}

const USER_COLUMNS: &str =
    "id, username, display_name, role, password_hash, active, must_change_password,
    created_at, last_login_at, failed_logins, locked_until, totp_secret, totp_pending_secret,
    totp_last_step, recovery_codes";

fn user_row(r: &rusqlite::Row) -> rusqlite::Result<User> {
    let codes: String = r.get(14)?;
    Ok(User {
        id: r.get(0)?,
        username: r.get(1)?,
        display_name: r.get(2)?,
        role: Role::parse(&r.get::<_, String>(3)?).unwrap_or(Role::Viewer),
        password_hash: r.get(4)?,
        active: r.get(5)?,
        must_change_password: r.get(6)?,
        created_at: r.get(7)?,
        last_login_at: r.get(8)?,
        failed_logins: r.get(9)?,
        locked_until: r.get(10)?,
        totp_secret: r.get(11)?,
        totp_pending_secret: r.get(12)?,
        totp_last_step: r.get(13)?,
        recovery_codes: serde_json::from_str(&codes).unwrap_or_default(),
    })
}

const SESSION_COLUMNS: &str = "id, user_id, state, csrf_token, created_at, last_seen_at, expires_at, reauth_until, ip, user_agent";

fn session_row(r: &rusqlite::Row) -> rusqlite::Result<Session> {
    Ok(Session {
        id: r.get(0)?,
        user_id: r.get(1)?,
        state: r.get(2)?,
        csrf_token: r.get(3)?,
        created_at: r.get(4)?,
        last_seen_at: r.get(5)?,
        expires_at: r.get(6)?,
        reauth_until: r.get(7)?,
        ip: r.get(8)?,
        user_agent: r.get(9)?,
    })
}

/// A username: 1–64 characters, lowercase letters, digits, `.`, `_`, `-`.
pub fn valid_username(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b))
}

impl Store {
    /// Opens (creating if needed) `<dir>/dashboard.db`, checks its integrity
    /// and runs pending migrations, each after a copy of the file.
    pub fn open(dir: &Path) -> Result<Store> {
        std::fs::create_dir_all(dir)
            .map_err(|err| format!("cannot create {}: {err}", dir.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
        }
        let path = dir.join("dashboard.db");
        let existed = path.exists();
        let conn = Connection::open(&path).map_err(e)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
        }
        conn.busy_timeout(std::time::Duration::from_secs(5))
            .map_err(e)?;
        conn.execute_batch(
            "PRAGMA foreign_keys = ON; PRAGMA journal_mode = WAL; PRAGMA synchronous = FULL;",
        )
        .map_err(e)?;
        let store = Store { conn };
        store.check()?;
        let version: i64 = store
            .conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .map_err(e)?;
        if version > SCHEMA_VERSION {
            return Err(format!(
                "dashboard.db has schema {version}, newer than this dashboard ({SCHEMA_VERSION}): use a newer vaultline-dashboard or restore a backup"
            ));
        }
        for (index, sql) in MIGRATIONS.iter().enumerate().skip(version as usize) {
            let target = index as i64 + 1;
            if existed && version > 0 {
                let copy = dir.join(format!("dashboard.db.pre-{target}"));
                let _ = std::fs::remove_file(&copy);
                store
                    .conn
                    .execute("VACUUM INTO ?1", params![copy.to_string_lossy()])
                    .map_err(e)?;
            }
            let tx = store.conn.unchecked_transaction().map_err(e)?;
            tx.execute_batch(sql).map_err(e)?;
            tx.execute_batch(&format!("PRAGMA user_version = {target}"))
                .map_err(e)?;
            tx.commit().map_err(e)?;
        }
        Ok(store)
    }

    pub fn check(&self) -> Result<()> {
        let result: String = self
            .conn
            .query_row("PRAGMA integrity_check", [], |r| r.get(0))
            .map_err(e)?;
        if result == "ok" {
            Ok(())
        } else {
            Err(format!("dashboard.db failed its integrity check: {result}"))
        }
    }

    /// An online, consistent copy.
    pub fn backup(&self, to: &Path) -> Result<()> {
        if to.exists() {
            return Err(format!("{} exists: choose a new file", to.display()));
        }
        self.conn
            .execute("VACUUM INTO ?1", params![to.to_string_lossy()])
            .map_err(e)?;
        Ok(())
    }

    // ---- users ----------------------------------------------------------

    pub fn users(&self) -> Result<Vec<User>> {
        let mut stmt = self
            .conn
            .prepare(&format!(
                "SELECT {USER_COLUMNS} FROM users ORDER BY username"
            ))
            .map_err(e)?;
        let rows = stmt.query_map([], user_row).map_err(e)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(e)
    }

    pub fn user(&self, id: i64) -> Result<Option<User>> {
        self.conn
            .query_row(
                &format!("SELECT {USER_COLUMNS} FROM users WHERE id = ?1"),
                [id],
                user_row,
            )
            .optional()
            .map_err(e)
    }

    pub fn user_by_name(&self, username: &str) -> Result<Option<User>> {
        self.conn
            .query_row(
                &format!("SELECT {USER_COLUMNS} FROM users WHERE username = ?1"),
                [username],
                user_row,
            )
            .optional()
            .map_err(e)
    }

    pub fn active_admins(&self) -> Result<i64> {
        self.conn
            .query_row(
                "SELECT COUNT(*) FROM users WHERE role = 'admin' AND active = 1",
                [],
                |r| r.get(0),
            )
            .map_err(e)
    }

    pub fn create_user(
        &self,
        username: &str,
        display_name: &str,
        role: Role,
        password_hash: &str,
        must_change: bool,
    ) -> Result<User> {
        let t = ts(now());
        self.conn
            .execute(
                "INSERT INTO users (username, display_name, role, password_hash, must_change_password,
                   created_at, updated_at, password_changed_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6, ?6)",
                params![username, display_name, role.as_str(), password_hash, must_change, t],
            )
            .map_err(|err| match err {
                rusqlite::Error::SqliteFailure(f, _) if f.code == rusqlite::ErrorCode::ConstraintViolation => {
                    "that username is taken".to_string()
                }
                other => e(other),
            })?;
        let id = self.conn.last_insert_rowid();
        Ok(self.user(id)?.expect("just inserted"))
    }

    pub fn update_user(
        &self,
        id: i64,
        display_name: Option<&str>,
        role: Option<Role>,
        active: Option<bool>,
    ) -> Result<()> {
        let t = ts(now());
        if let Some(name) = display_name {
            self.conn
                .execute(
                    "UPDATE users SET display_name = ?2, updated_at = ?3 WHERE id = ?1",
                    params![id, name, t],
                )
                .map_err(e)?;
        }
        if let Some(role) = role {
            self.conn
                .execute(
                    "UPDATE users SET role = ?2, updated_at = ?3 WHERE id = ?1",
                    params![id, role.as_str(), t],
                )
                .map_err(e)?;
        }
        if let Some(active) = active {
            self.conn
                .execute(
                    "UPDATE users SET active = ?2, updated_at = ?3 WHERE id = ?1",
                    params![id, active, t],
                )
                .map_err(e)?;
            if !active {
                self.delete_user_sessions(id, None)?;
            }
        }
        Ok(())
    }

    pub fn set_password(&self, id: i64, hash: &str, must_change: bool) -> Result<()> {
        let t = ts(now());
        self.conn
            .execute(
                "UPDATE users SET password_hash = ?2, must_change_password = ?3, password_changed_at = ?4,
                   updated_at = ?4, failed_logins = 0, locked_until = NULL WHERE id = ?1",
                params![id, hash, must_change, t],
            )
            .map_err(e)?;
        Ok(())
    }

    pub fn record_login_failure(&self, id: i64) -> Result<()> {
        let user = self.user(id)?.ok_or("no such user")?;
        let failures = user.failed_logins + 1;
        // After 5 failures each attempt waits 2^(n-4) seconds, at most 15 minutes.
        let locked = (failures >= 5).then(|| {
            let wait = 2i64.saturating_pow((failures - 4).min(20) as u32).min(900);
            ts(now() + Duration::seconds(wait))
        });
        self.conn
            .execute(
                "UPDATE users SET failed_logins = ?2, locked_until = ?3 WHERE id = ?1",
                params![id, failures, locked],
            )
            .map_err(e)?;
        Ok(())
    }

    pub fn record_login_success(&self, id: i64) -> Result<()> {
        self.conn
            .execute(
                "UPDATE users SET failed_logins = 0, locked_until = NULL, last_login_at = ?2 WHERE id = ?1",
                params![id, ts(now())],
            )
            .map_err(e)?;
        Ok(())
    }

    pub fn set_totp(
        &self,
        id: i64,
        secret: Option<&str>,
        pending: Option<&str>,
        codes: &[String],
    ) -> Result<()> {
        self.conn
            .execute(
                "UPDATE users SET totp_secret = ?2, totp_pending_secret = ?3, recovery_codes = ?4,
                   totp_last_step = NULL, updated_at = ?5 WHERE id = ?1",
                params![
                    id,
                    secret,
                    pending,
                    serde_json::to_string(codes).expect("json"),
                    ts(now())
                ],
            )
            .map_err(e)?;
        Ok(())
    }

    pub fn set_totp_pending(&self, id: i64, pending: &str) -> Result<()> {
        self.conn
            .execute(
                "UPDATE users SET totp_pending_secret = ?2 WHERE id = ?1",
                params![id, pending],
            )
            .map_err(e)?;
        Ok(())
    }

    pub fn set_totp_last_step(&self, id: i64, step: i64) -> Result<()> {
        self.conn
            .execute(
                "UPDATE users SET totp_last_step = ?2 WHERE id = ?1",
                params![id, step],
            )
            .map_err(e)?;
        Ok(())
    }

    pub fn set_recovery_codes(&self, id: i64, codes: &[String]) -> Result<()> {
        self.conn
            .execute(
                "UPDATE users SET recovery_codes = ?2 WHERE id = ?1",
                params![id, serde_json::to_string(codes).expect("json")],
            )
            .map_err(e)?;
        Ok(())
    }

    // ---- sessions -------------------------------------------------------

    #[allow(clippy::too_many_arguments)]
    pub fn create_session(
        &self,
        token_hash: &str,
        user_id: i64,
        state: &str,
        lifetime: Duration,
        ip: &str,
        user_agent: &str,
    ) -> Result<Session> {
        let id = crate::crypto::hex(&crate::crypto::random_bytes::<12>());
        let t = now();
        let csrf = crate::crypto::token();
        let agent: String = user_agent.chars().take(200).collect();
        self.conn
            .execute(
                "INSERT INTO sessions (id, token_hash, user_id, state, csrf_token, created_at, last_seen_at,
                   expires_at, ip, user_agent) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6, ?7, ?8, ?9)",
                params![id, token_hash, user_id, state, csrf, ts(t), ts(t + lifetime), ip, agent],
            )
            .map_err(e)?;
        self.session(&id)?.ok_or_else(|| "session vanished".into())
    }

    pub fn session(&self, id: &str) -> Result<Option<Session>> {
        self.conn
            .query_row(
                &format!("SELECT {SESSION_COLUMNS} FROM sessions WHERE id = ?1"),
                [id],
                session_row,
            )
            .optional()
            .map_err(e)
    }

    pub fn session_by_token(&self, token_hash: &str) -> Result<Option<Session>> {
        self.conn
            .query_row(
                &format!("SELECT {SESSION_COLUMNS} FROM sessions WHERE token_hash = ?1"),
                [token_hash],
                session_row,
            )
            .optional()
            .map_err(e)
    }

    pub fn sessions(&self, user_id: Option<i64>) -> Result<Vec<(Session, String)>> {
        let mut stmt = self
            .conn
            .prepare(&format!(
                "SELECT {}, u.username FROM sessions s JOIN users u ON u.id = s.user_id
                 WHERE s.state = 'active' AND (?1 IS NULL OR s.user_id = ?1) ORDER BY s.last_seen_at DESC",
                SESSION_COLUMNS.split(", ").map(|c| format!("s.{c}")).collect::<Vec<_>>().join(", ")
            ))
            .map_err(e)?;
        let rows = stmt
            .query_map([user_id], |r| {
                Ok((session_row(r)?, r.get::<_, String>(10)?))
            })
            .map_err(e)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(e)
    }

    pub fn touch_session(&self, id: &str) -> Result<()> {
        self.conn
            .execute(
                "UPDATE sessions SET last_seen_at = ?2 WHERE id = ?1",
                params![id, ts(now())],
            )
            .map_err(e)?;
        Ok(())
    }

    pub fn set_reauth(&self, id: &str, until: DateTime<Utc>) -> Result<()> {
        self.conn
            .execute(
                "UPDATE sessions SET reauth_until = ?2 WHERE id = ?1",
                params![id, ts(until)],
            )
            .map_err(e)?;
        Ok(())
    }

    pub fn delete_session(&self, id: &str) -> Result<bool> {
        Ok(self
            .conn
            .execute("DELETE FROM sessions WHERE id = ?1", [id])
            .map_err(e)?
            > 0)
    }

    /// Deletes a user's sessions, except `keep`. Returns how many.
    pub fn delete_user_sessions(&self, user_id: i64, keep: Option<&str>) -> Result<usize> {
        self.conn
            .execute(
                "DELETE FROM sessions WHERE user_id = ?1 AND (?2 IS NULL OR id != ?2)",
                params![user_id, keep],
            )
            .map_err(e)
    }

    pub fn purge_expired_sessions(&self) -> Result<usize> {
        self.conn
            .execute("DELETE FROM sessions WHERE expires_at < ?1", [ts(now())])
            .map_err(e)
    }

    // ---- audit ----------------------------------------------------------

    #[allow(clippy::too_many_arguments)]
    pub fn audit(
        &self,
        event: &str,
        outcome: &str,
        user: Option<(i64, &str)>,
        ip: Option<&str>,
        target: Option<&str>,
        detail: Value,
    ) {
        let result = self.conn.execute(
            "INSERT INTO audit (at, event, outcome, user_id, username, ip, target, detail)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                ts(now()),
                event,
                outcome,
                user.map(|u| u.0),
                user.map(|u| u.1.to_string()),
                ip,
                target,
                detail.to_string()
            ],
        );
        if let Err(err) = result {
            tracing::error!(error = %err, event, "cannot write an audit event");
        }
        // The same event, without its detail, in the service log.
        tracing::info!(
            audit = event,
            outcome,
            user = user.map(|u| u.1),
            ip,
            target,
            "audit"
        );
    }

    pub fn audit_events(
        &self,
        limit: i64,
        before: Option<i64>,
        event: Option<&str>,
        username: Option<&str>,
    ) -> Result<Vec<Value>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, at, event, outcome, username, ip, target, detail FROM audit
                 WHERE (?1 IS NULL OR id < ?1) AND (?2 IS NULL OR event = ?2 OR event LIKE ?2 || '.%')
                   AND (?3 IS NULL OR username = ?3)
                 ORDER BY id DESC LIMIT ?4",
            )
            .map_err(e)?;
        let rows = stmt
            .query_map(params![before, event, username, limit], |r| {
                let detail: String = r.get(7)?;
                Ok(json!({
                    "id": r.get::<_, i64>(0)?, "at": r.get::<_, String>(1)?, "event": r.get::<_, String>(2)?,
                    "outcome": r.get::<_, String>(3)?, "username": r.get::<_, Option<String>>(4)?,
                    "ip": r.get::<_, Option<String>>(5)?, "target": r.get::<_, Option<String>>(6)?,
                    "detail": serde_json::from_str::<Value>(&detail).unwrap_or(Value::Null),
                }))
            })
            .map_err(e)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(e)
    }

    // ---- settings, preferences, notifications, started operations -------

    pub fn settings(&self) -> Result<Settings> {
        let text: Option<String> = self
            .conn
            .query_row("SELECT value FROM settings WHERE key = 'main'", [], |r| {
                r.get(0)
            })
            .optional()
            .map_err(e)?;
        Ok(text
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default())
    }

    pub fn set_settings(&self, settings: &Settings) -> Result<()> {
        self.conn
            .execute(
                "INSERT INTO settings (key, value) VALUES ('main', ?1)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                [serde_json::to_string(settings).expect("json")],
            )
            .map_err(e)?;
        Ok(())
    }

    pub fn preferences(&self, user_id: i64) -> Result<Value> {
        let text: Option<String> = self
            .conn
            .query_row(
                "SELECT value FROM preferences WHERE user_id = ?1",
                [user_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(e)?;
        Ok(text
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_else(
                || json!({"theme": "system", "density": "comfortable", "default_app": null}),
            ))
    }

    pub fn set_preferences(&self, user_id: i64, value: &Value) -> Result<()> {
        self.conn
            .execute(
                "INSERT INTO preferences (user_id, value) VALUES (?1, ?2)
                 ON CONFLICT(user_id) DO UPDATE SET value = excluded.value",
                params![user_id, value.to_string()],
            )
            .map_err(e)?;
        Ok(())
    }

    pub fn read_keys(&self, user_id: i64) -> Result<std::collections::HashSet<String>> {
        let mut stmt = self
            .conn
            .prepare("SELECT key FROM notification_reads WHERE user_id = ?1")
            .map_err(e)?;
        let rows = stmt
            .query_map([user_id], |r| r.get::<_, String>(0))
            .map_err(e)?;
        rows.collect::<rusqlite::Result<_>>().map_err(e)
    }

    pub fn mark_read(&self, user_id: i64, keys: &[String]) -> Result<()> {
        let t = ts(now());
        for key in keys.iter().take(1000) {
            self.conn
                .execute(
                    "INSERT OR IGNORE INTO notification_reads (user_id, key, read_at) VALUES (?1, ?2, ?3)",
                    params![user_id, key, t],
                )
                .map_err(e)?;
        }
        Ok(())
    }

    pub fn record_started(
        &self,
        op_id: &str,
        op_started_at: &str,
        username: &str,
        app: &str,
        kind: &str,
    ) -> Result<()> {
        self.conn
            .execute(
                "INSERT OR REPLACE INTO started_operations (op_id, op_started_at, username, app, kind, at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![op_id, op_started_at, username, app, kind, ts(now())],
            )
            .map_err(e)?;
        Ok(())
    }

    pub fn started_by(&self, op_id: &str, op_started_at: &str) -> Result<Option<String>> {
        self.conn
            .query_row(
                "SELECT username FROM started_operations WHERE op_id = ?1 AND op_started_at = ?2",
                [op_id, op_started_at],
                |r| r.get(0),
            )
            .optional()
            .map_err(e)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opens_migrates_and_reopens() {
        let dir = tempfile::tempdir().expect("tempdir");
        {
            let s = Store::open(dir.path()).expect("open");
            let v: i64 = s
                .conn
                .query_row("PRAGMA user_version", [], |r| r.get(0))
                .expect("version");
            assert_eq!(v, SCHEMA_VERSION);
            s.create_user("amina", "Amina", Role::Admin, "hash", false)
                .expect("create");
        }
        let s = Store::open(dir.path()).expect("reopen");
        assert_eq!(s.users().expect("users").len(), 1, "data persists");
        s.check().expect("integrity");
    }

    #[test]
    fn a_newer_schema_is_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        drop(Store::open(dir.path()).expect("open"));
        let c = Connection::open(dir.path().join("dashboard.db")).expect("raw");
        c.execute_batch(&format!("PRAGMA user_version = {}", SCHEMA_VERSION + 1))
            .expect("bump");
        drop(c);
        let err = Store::open(dir.path()).err().expect("refused");
        assert!(err.contains("newer than this dashboard"), "{err}");
    }

    #[test]
    fn a_corrupt_file_is_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("dashboard.db"),
            b"this is not a database at all, not even close".repeat(100),
        )
        .expect("write");
        assert!(Store::open(dir.path()).is_err());
    }

    #[test]
    fn backups_are_complete_copies() {
        let dir = tempfile::tempdir().expect("tempdir");
        let s = Store::open(dir.path()).expect("open");
        s.create_user("amina", "Amina", Role::Admin, "hash", false)
            .expect("create");
        let copy = dir.path().join("copy").join("dashboard.db");
        std::fs::create_dir_all(copy.parent().expect("parent")).expect("mkdir");
        s.backup(&copy).expect("backup");
        assert!(s.backup(&copy).is_err(), "never overwrites");
        let restored = Store::open(copy.parent().expect("parent")).expect("open copy");
        assert_eq!(restored.users().expect("users")[0].username, "amina");
    }

    #[test]
    fn lockout_grows_and_resets() {
        let dir = tempfile::tempdir().expect("tempdir");
        let s = Store::open(dir.path()).expect("open");
        let u = s
            .create_user("amina", "Amina", Role::Admin, "hash", false)
            .expect("create");
        for _ in 0..4 {
            s.record_login_failure(u.id).expect("fail");
        }
        assert!(
            s.user(u.id)
                .expect("user")
                .expect("exists")
                .locked_until
                .is_none()
        );
        s.record_login_failure(u.id).expect("fail");
        let locked = s
            .user(u.id)
            .expect("user")
            .expect("exists")
            .locked_until
            .expect("locked");
        assert!(parse_ts(&locked).expect("ts") > now());
        s.record_login_success(u.id).expect("ok");
        let u = s.user(u.id).expect("user").expect("exists");
        assert_eq!((u.failed_logins, u.locked_until), (0, None));
    }

    #[test]
    fn disabling_a_user_deletes_their_sessions() {
        let dir = tempfile::tempdir().expect("tempdir");
        let s = Store::open(dir.path()).expect("open");
        let u = s
            .create_user("amina", "Amina", Role::Operator, "hash", false)
            .expect("create");
        s.create_session(
            "h1",
            u.id,
            "active",
            Duration::hours(1),
            "127.0.0.1",
            "test",
        )
        .expect("session");
        s.update_user(u.id, None, None, Some(false))
            .expect("disable");
        assert!(s.session_by_token("h1").expect("query").is_none());
    }

    #[test]
    fn usernames() {
        assert!(valid_username("amina.b-2_x"));
        assert!(!valid_username("Amina"));
        assert!(!valid_username(""));
        assert!(!valid_username("a b"));
        assert!(!valid_username(&"a".repeat(65)));
    }
}
