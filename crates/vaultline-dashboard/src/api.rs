//! The dashboard API (docs/dashboard-2/API.md): sessions, CSRF, roles,
//! audit, and an explicit allowlist of `vaultline serve` routes.

use crate::backend::{Backend, Reply};
use crate::crypto;
use crate::server::{Config, Handler, Request, Response};
use crate::store::{self, Role, Session, Settings, Store, User, now, parse_ts, ts};
use chrono::Duration;
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration as StdDuration, Instant};

pub const COOKIE: &str = "__Host-vaultline_session";
const GENERIC_LOGIN_FAILURE: &str = "Incorrect username or password.";
const REAUTH_MINUTES: i64 = 5;
const MFA_PENDING_MINUTES: i64 = 5;
/// Login, MFA and re-authentication attempts per client address.
const IP_ATTEMPTS: usize = 20;
const IP_WINDOW: StdDuration = StdDuration::from_secs(600);
const READ_TIMEOUT: StdDuration = StdDuration::from_secs(330);

pub struct App {
    pub store: Mutex<Store>,
    pub backend: Backend,
    pub config: Config,
    pub restore_staging: Option<PathBuf>,
    pub version: &'static str,
    attempts: Mutex<HashMap<IpAddr, VecDeque<Instant>>>,
    cache: Mutex<HashMap<String, (Instant, Value)>>,
}

/// The signed-in caller.
struct Ctx {
    session: Session,
    user: User,
    settings: Settings,
}

impl Ctx {
    fn who(&self) -> Option<(i64, &str)> {
        Some((self.user.id, self.user.username.as_str()))
    }
    fn can(&self, permission: &str) -> bool {
        permissions(self.user.role, &self.settings).contains(&permission)
    }
    fn is_admin(&self) -> bool {
        self.user.role == Role::Admin
    }
}

/// ADR-015 decision 6, enforced here and nowhere else.
pub fn permissions(role: Role, settings: &Settings) -> Vec<&'static str> {
    let mut p = vec!["view", "restore.preview"];
    match role {
        Role::Viewer => {}
        Role::Operator => {
            p.extend([
                "config.read",
                "backup.run",
                "verify.run",
                "operation.cancel",
            ]);
            if settings.operator_can_restore {
                p.push("restore.run");
            }
        }
        Role::Admin => {
            p.extend([
                "config.read",
                "backup.run",
                "verify.run",
                "operation.cancel",
                "restore.run",
                "users.manage",
                "settings.manage",
                "audit.read",
            ]);
            if settings.admin_can_overwrite {
                p.push("restore.overwrite");
            }
        }
    }
    p
}

fn forbidden() -> Response {
    Response::error(403, "forbidden", "Your role does not allow this.")
}

fn invalid(message: &str) -> Response {
    Response::error(400, "invalid", message)
}

fn internal(message: String) -> Response {
    tracing::error!(error = %message, "internal error");
    Response::error(
        500,
        "internal",
        "The dashboard hit an internal error; see its log.",
    )
}

/// A name `serve` accepts as an application, policy, source or kind.
fn plain_name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value.as_bytes()[0].is_ascii_alphanumeric()
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

fn str_field<'a>(body: &'a Value, key: &str) -> Option<&'a str> {
    body.get(key).and_then(Value::as_str)
}

impl Handler for App {
    fn config(&self) -> &Config {
        &self.config
    }

    fn api(&self, req: &Request) -> Response {
        let path = req.head.path.trim_start_matches("/api").trim_matches('/');
        let segments: Vec<&str> = if path.is_empty() {
            vec![]
        } else {
            path.split('/').collect()
        };
        let method = req.head.method.as_str();
        if !req.secure {
            return Response::error(
                403,
                "https-required",
                "The dashboard is only served over HTTPS.",
            );
        }
        if !matches!(method, "GET" | "HEAD") && !self.same_origin(req) {
            return Response::error(403, "csrf", "Cross-site requests are refused.");
        }
        match (method, segments.as_slice()) {
            ("GET", ["meta"]) => self.meta(),
            ("POST", ["auth", "login"]) => self.login(req),
            ("POST", ["auth", "mfa"]) => self.mfa_login(req),
            ("POST", ["auth", "logout"]) => self.logout(req),
            _ => match self.signed_in(req) {
                Err(r) => r,
                Ok(ctx) => {
                    if method != "GET" && !self.csrf_ok(req, &ctx) {
                        return Response::error(
                            403,
                            "csrf",
                            "The request lacks a valid CSRF token; reload the page.",
                        );
                    }
                    if let Some(refusal) = self.gate(&ctx, method, &segments) {
                        return refusal;
                    }
                    self.authed(req, &ctx, method, &segments)
                }
            },
        }
    }
}

impl App {
    pub fn new(
        store: Store,
        backend: Backend,
        config: Config,
        restore_staging: Option<PathBuf>,
    ) -> App {
        App {
            store: Mutex::new(store),
            backend,
            config,
            restore_staging,
            version: env!("CARGO_PKG_VERSION"),
            attempts: Mutex::new(HashMap::new()),
            cache: Mutex::new(HashMap::new()),
        }
    }

    fn db(&self) -> MutexGuard<'_, Store> {
        self.store.lock().expect("store lock")
    }

    fn same_origin(&self, req: &Request) -> bool {
        if let Some(site) = req.header("sec-fetch-site")
            && !matches!(site, "same-origin" | "none")
        {
            return false;
        }
        match req.header("origin") {
            None => true,
            Some(origin) => {
                let host = req.header("host").unwrap_or_default().to_ascii_lowercase();
                let origin = origin.to_ascii_lowercase();
                origin == format!("https://{host}")
                    || (req.client_ip.is_loopback() && origin == format!("http://{host}"))
            }
        }
    }

    fn csrf_ok(&self, req: &Request, ctx: &Ctx) -> bool {
        req.header("x-csrf-token")
            .is_some_and(|t| crypto::same(t.as_bytes(), ctx.session.csrf_token.as_bytes()))
    }

    /// The attempt budget of an address; false when it is spent.
    fn attempt(&self, ip: IpAddr) -> bool {
        let mut attempts = self.attempts.lock().expect("attempts");
        if attempts.len() > 10_000 {
            attempts.retain(|_, q| q.back().is_some_and(|t| t.elapsed() < IP_WINDOW));
        }
        let q = attempts.entry(ip).or_default();
        while q.front().is_some_and(|t| t.elapsed() >= IP_WINDOW) {
            q.pop_front();
        }
        if q.len() >= IP_ATTEMPTS {
            return false;
        }
        q.push_back(Instant::now());
        true
    }

    fn rate_limited() -> Response {
        Response::error(
            429,
            "rate-limited",
            "Too many attempts from this address. Try again in a few minutes.",
        )
    }

    fn cookie(token: &str, max_age: i64) -> String {
        format!("{COOKIE}={token}; Path=/; Secure; HttpOnly; SameSite=Strict; Max-Age={max_age}")
    }

    fn clear_cookie() -> String {
        Self::cookie("", 0)
    }

    fn session_json(&self, session: &Session, user: &User, settings: &Settings) -> Value {
        let reauth = session
            .reauth_until
            .as_deref()
            .and_then(parse_ts)
            .filter(|t| *t > now())
            .map(ts);
        json!({
            "user": {
                "id": user.id, "username": user.username, "display_name": user.display_name,
                "role": user.role.as_str(), "mfa_enabled": user.mfa_enabled(),
                "must_change_password": user.must_change_password, "last_login_at": user.last_login_at,
            },
            "csrf_token": session.csrf_token,
            "expires_at": session.expires_at,
            "idle_timeout_seconds": settings.session_idle_minutes * 60,
            "permissions": permissions(user.role, settings),
            "reauth_until": reauth,
            "mfa_enrollment_required": settings.require_mfa_for_admins && user.role == Role::Admin && !user.mfa_enabled(),
        })
    }

    fn meta(&self) -> Response {
        match self.db().active_admins() {
            Ok(n) => Response::ok(
                json!({"product": "Vaultline Dashboard", "version": self.version, "setup_required": n == 0}),
            ),
            Err(e) => internal(e),
        }
    }

    // ---- login, MFA, logout --------------------------------------------

    fn new_session(
        &self,
        db: &Store,
        user: &User,
        state: &str,
        lifetime: Duration,
        req: &Request,
    ) -> Result<(Session, String), Response> {
        let token = crypto::token();
        let session = db
            .create_session(
                &crypto::sha256_hex(token.as_bytes()),
                user.id,
                state,
                lifetime,
                &req.client_ip.to_string(),
                req.header("user-agent").unwrap_or(""),
            )
            .map_err(internal)?;
        Ok((session, token))
    }

    /// Ends whatever session the request carries: a login never reuses one.
    fn drop_presented_session(&self, db: &Store, req: &Request) {
        if let Some(token) = req.cookie(COOKIE)
            && let Ok(Some(s)) = db.session_by_token(&crypto::sha256_hex(token.as_bytes()))
        {
            let _ = db.delete_session(&s.id);
        }
    }

    fn login(&self, req: &Request) -> Response {
        if !self.attempt(req.client_ip) {
            self.db().audit(
                "login.rate-limited",
                "refused",
                None,
                Some(&req.client_ip.to_string()),
                None,
                json!({}),
            );
            return Self::rate_limited();
        }
        let body = match req.json() {
            Ok(b) => b,
            Err(r) => return r,
        };
        let username = str_field(&body, "username")
            .unwrap_or("")
            .trim()
            .to_lowercase();
        let password = str_field(&body, "password").unwrap_or("");
        let ip = req.client_ip.to_string();
        let user = match self.db().user_by_name(&username) {
            Ok(u) => u,
            Err(e) => return internal(e),
        };
        let attempted: String = username.chars().take(64).collect();
        let fail = |event: &str, user: Option<&User>| {
            let db = self.db();
            if let Some(u) = user {
                let _ = db.record_login_failure(u.id);
            }
            db.audit(
                event,
                "failure",
                user.map(|u| (u.id, u.username.as_str())),
                Some(&ip),
                None,
                json!({"username": attempted}),
            );
            Response::error(401, "unauthenticated", GENERIC_LOGIN_FAILURE)
        };
        let Some(user) = user.filter(|u| u.active) else {
            crypto::dummy_verify(password);
            return fail("login.failure", None);
        };
        if user
            .locked_until
            .as_deref()
            .and_then(parse_ts)
            .is_some_and(|t| t > now())
        {
            crypto::dummy_verify(password);
            self.db().audit(
                "login.locked",
                "refused",
                Some((user.id, &user.username)),
                Some(&ip),
                None,
                json!({}),
            );
            return Response::error(401, "unauthenticated", GENERIC_LOGIN_FAILURE);
        }
        if password.len() > 1024 || !crypto::verify_password(password, &user.password_hash) {
            return fail("login.failure", Some(&user));
        }
        let db = self.db();
        let _ = db.purge_expired_sessions();
        self.drop_presented_session(&db, req);
        let settings = match db.settings() {
            Ok(s) => s,
            Err(e) => return internal(e),
        };
        if user.mfa_enabled() {
            let (_, token) = match self.new_session(
                &db,
                &user,
                "mfa-pending",
                Duration::minutes(MFA_PENDING_MINUTES),
                req,
            ) {
                Ok(s) => s,
                Err(r) => return r,
            };
            db.audit(
                "login.password-ok",
                "pending-mfa",
                Some((user.id, &user.username)),
                Some(&ip),
                None,
                json!({}),
            );
            return Response::ok(json!({"mfa_required": true}))
                .with_header("Set-Cookie", Self::cookie(&token, MFA_PENDING_MINUTES * 60));
        }
        self.finish_login(&db, &user, &settings, req, json!({"mfa": false}))
    }

    fn finish_login(
        &self,
        db: &Store,
        user: &User,
        settings: &Settings,
        req: &Request,
        detail: Value,
    ) -> Response {
        let lifetime = Duration::hours(settings.session_max_hours);
        let (session, token) = match self.new_session(db, user, "active", lifetime, req) {
            Ok(s) => s,
            Err(r) => return r,
        };
        let _ = db.record_login_success(user.id);
        db.audit(
            "login.success",
            "success",
            Some((user.id, &user.username)),
            Some(&req.client_ip.to_string()),
            None,
            detail,
        );
        let user = db
            .user(user.id)
            .ok()
            .flatten()
            .unwrap_or_else(|| user.clone());
        Response::ok(json!({"session": self.session_json(&session, &user, settings)}))
            .with_header("Set-Cookie", Self::cookie(&token, lifetime.num_seconds()))
    }

    fn mfa_login(&self, req: &Request) -> Response {
        if !self.attempt(req.client_ip) {
            return Self::rate_limited();
        }
        let body = match req.json() {
            Ok(b) => b,
            Err(r) => return r,
        };
        let code = str_field(&body, "code").unwrap_or("");
        let ip = req.client_ip.to_string();
        let db = self.db();
        let pending = req
            .cookie(COOKIE)
            .and_then(|t| {
                db.session_by_token(&crypto::sha256_hex(t.as_bytes()))
                    .ok()
                    .flatten()
            })
            .filter(|s| {
                s.state == "mfa-pending" && parse_ts(&s.expires_at).is_some_and(|t| t > now())
            });
        let Some(pending) = pending else {
            return Response::error(
                401,
                "unauthenticated",
                "The sign-in expired. Enter your password again.",
            );
        };
        let Some(user) = db.user(pending.user_id).ok().flatten().filter(|u| u.active) else {
            let _ = db.delete_session(&pending.id);
            return Response::error(
                401,
                "unauthenticated",
                "The sign-in expired. Enter your password again.",
            );
        };
        if user
            .locked_until
            .as_deref()
            .and_then(parse_ts)
            .is_some_and(|t| t > now())
        {
            return Response::error(401, "unauthenticated", "Incorrect code.");
        }
        let method = match self.check_second_factor(&db, &user, code) {
            Some(m) => m,
            None => {
                let _ = db.record_login_failure(user.id);
                db.audit(
                    "mfa.failure",
                    "failure",
                    Some((user.id, &user.username)),
                    Some(&ip),
                    None,
                    json!({}),
                );
                return Response::error(401, "unauthenticated", "Incorrect code.");
            }
        };
        let _ = db.delete_session(&pending.id);
        let settings = match db.settings() {
            Ok(s) => s,
            Err(e) => return internal(e),
        };
        self.finish_login(&db, &user, &settings, req, json!({"mfa": method}))
    }

    /// A TOTP code (not used before) or an unused recovery code, which is
    /// then consumed. Returns how the user proved it.
    fn check_second_factor(&self, db: &Store, user: &User, code: &str) -> Option<&'static str> {
        let secret = user.totp_secret.as_deref()?;
        if let Some(step) = crypto::totp_match(secret, code, now().timestamp(), user.totp_last_step)
        {
            let _ = db.set_totp_last_step(user.id, step);
            return Some("totp");
        }
        let hash = crypto::recovery_hash(code);
        if code.trim().len() >= 10 && user.recovery_codes.contains(&hash) {
            let rest: Vec<String> = user
                .recovery_codes
                .iter()
                .filter(|c| **c != hash)
                .cloned()
                .collect();
            let _ = db.set_recovery_codes(user.id, &rest);
            db.audit(
                "mfa.recovery-code-used",
                "success",
                Some((user.id, &user.username)),
                None,
                None,
                json!({"remaining": rest.len()}),
            );
            return Some("recovery-code");
        }
        None
    }

    fn logout(&self, req: &Request) -> Response {
        let db = self.db();
        if let Some(token) = req.cookie(COOKIE)
            && let Ok(Some(s)) = db.session_by_token(&crypto::sha256_hex(token.as_bytes()))
        {
            // A logout must come from the page itself.
            if !req
                .header("x-csrf-token")
                .is_some_and(|t| crypto::same(t.as_bytes(), s.csrf_token.as_bytes()))
            {
                return Response::error(
                    403,
                    "csrf",
                    "The request lacks a valid CSRF token; reload the page.",
                );
            }
            let _ = db.delete_session(&s.id);
            let name = db.user(s.user_id).ok().flatten().map(|u| u.username);
            db.audit(
                "logout",
                "success",
                name.as_deref().map(|n| (s.user_id, n)),
                Some(&req.client_ip.to_string()),
                None,
                json!({}),
            );
        }
        Response::no_content().with_header("Set-Cookie", Self::clear_cookie())
    }

    // ---- the session of a request ---------------------------------------

    fn signed_in(&self, req: &Request) -> Result<Ctx, Response> {
        let unauthenticated = || {
            Response::error(401, "unauthenticated", "Sign in to continue.")
                .with_header("Set-Cookie", Self::clear_cookie())
        };
        let token = req
            .cookie(COOKIE)
            .filter(|t| !t.is_empty())
            .ok_or_else(unauthenticated)?;
        let db = self.db();
        let session = db
            .session_by_token(&crypto::sha256_hex(token.as_bytes()))
            .map_err(internal)?
            .filter(|s| s.state == "active")
            .ok_or_else(unauthenticated)?;
        let settings = db.settings().map_err(internal)?;
        let t = now();
        let expired = parse_ts(&session.expires_at).is_none_or(|e| e <= t);
        let idle = parse_ts(&session.last_seen_at)
            .is_none_or(|seen| seen + Duration::minutes(settings.session_idle_minutes) <= t);
        if expired || idle {
            let _ = db.delete_session(&session.id);
            return Err(Response::error(
                401,
                "unauthenticated",
                "Your session expired. Sign in again.",
            )
            .with_header("Set-Cookie", Self::clear_cookie()));
        }
        let user = db
            .user(session.user_id)
            .map_err(internal)?
            .filter(|u| u.active)
            .ok_or_else(|| {
                let _ = db.delete_session(&session.id);
                unauthenticated()
            })?;
        // The idle timer moves at most every 15 seconds.
        if parse_ts(&session.last_seen_at).is_some_and(|seen| t - seen > Duration::seconds(15)) {
            let _ = db.touch_session(&session.id);
        }
        Ok(Ctx {
            session,
            user,
            settings,
        })
    }

    /// Routes left open to a user who must first change the password or
    /// enroll MFA.
    fn gate(&self, ctx: &Ctx, method: &str, segments: &[&str]) -> Option<Response> {
        let always = matches!(
            (method, segments),
            ("GET", ["session"]) | ("POST", ["account", "password"])
        );
        if ctx.user.must_change_password && !always {
            return Some(Response::error(
                403,
                "password-change-required",
                "Change your temporary password first.",
            ));
        }
        let enrolling = matches!(segments, ["account", "mfa", ..]);
        if ctx.settings.require_mfa_for_admins
            && ctx.user.role == Role::Admin
            && !ctx.user.mfa_enabled()
            && !always
            && !enrolling
        {
            return Some(Response::error(
                403,
                "mfa-enrollment-required",
                "Administrators must set up two-factor authentication first.",
            ));
        }
        None
    }

    fn authed(&self, req: &Request, ctx: &Ctx, method: &str, segments: &[&str]) -> Response {
        match (method, segments) {
            ("GET", ["session"]) => {
                Response::ok(self.session_json(&ctx.session, &ctx.user, &ctx.settings))
            }
            ("POST", ["auth", "reauth"]) => self.reauth(req, ctx),
            ("POST", ["account", "password"]) => self.change_password(req, ctx),
            ("GET", ["account", "sessions"]) => self.list_sessions(ctx, Some(ctx.user.id)),
            ("DELETE", ["account", "sessions", id]) => self.revoke_session(req, ctx, id, true),
            ("POST", ["account", "mfa", "setup"]) => self.mfa_setup(req, ctx),
            ("POST", ["account", "mfa", "enable"]) => self.mfa_enable(req, ctx),
            ("POST", ["account", "mfa", "disable"]) => self.mfa_disable(req, ctx),
            ("GET", ["account", "preferences"]) => match self.db().preferences(ctx.user.id) {
                Ok(p) => Response::ok(p),
                Err(e) => internal(e),
            },
            ("PUT", ["account", "preferences"]) => self.set_preferences(req, ctx),

            ("GET", ["users"]) if ctx.can("users.manage") => match self.db().users() {
                Ok(users) => Response::ok(
                    json!({"users": users.iter().map(User::admin_json).collect::<Vec<_>>()}),
                ),
                Err(e) => internal(e),
            },
            ("POST", ["users"]) if ctx.can("users.manage") => self.create_user(req, ctx),
            ("PATCH", ["users", id]) if ctx.can("users.manage") => self.update_user(req, ctx, id),
            ("POST", ["users", id, "password"]) if ctx.can("users.manage") => {
                self.reset_password(req, ctx, id)
            }
            ("POST", ["users", id, "mfa", "reset"]) if ctx.can("users.manage") => {
                self.reset_mfa(req, ctx, id)
            }
            ("GET", ["sessions"]) if ctx.can("users.manage") => self.list_sessions(ctx, None),
            ("DELETE", ["sessions", id]) if ctx.can("users.manage") => {
                self.revoke_session(req, ctx, id, false)
            }
            ("GET", ["audit"]) if ctx.can("audit.read") => self.audit_log(req),
            ("GET", ["settings"]) if ctx.can("settings.manage") => {
                Response::ok(json!(ctx.settings))
            }
            ("PUT", ["settings"]) if ctx.can("settings.manage") => self.put_settings(req, ctx),
            (_, ["users", ..] | ["sessions", ..] | ["audit"] | ["settings"]) => forbidden(),

            ("GET", ["system"]) => self.system(),
            ("GET", ["apps"]) => self.apps(),
            ("GET", ["apps", app, rest @ ..]) if plain_name(app) => {
                self.app_read(req, ctx, app, rest)
            }
            ("POST", ["apps", app, "operations"]) if plain_name(app) => {
                self.start_operation(req, ctx, app)
            }
            ("GET", ["operations"]) => self.operations(ctx, None),
            ("GET", ["operations", id]) if plain_name(id) => self.operations(ctx, Some(id)),
            ("POST", ["operations", id, "cancel"]) if plain_name(id) => self.cancel(req, ctx, id),
            ("GET", ["notifications"]) => self.notifications(ctx),
            ("POST", ["notifications", "read"]) => self.mark_read(req, ctx),
            _ => Response::error(404, "not-found", "No such endpoint."),
        }
    }

    // ---- account --------------------------------------------------------

    fn second_proof(&self, db: &Store, ctx: &Ctx, body: &Value) -> bool {
        if let Some(password) = str_field(body, "password") {
            return password.len() <= 1024
                && crypto::verify_password(password, &ctx.user.password_hash);
        }
        if let Some(code) = str_field(body, "code") {
            return self.check_second_factor(db, &ctx.user, code).is_some();
        }
        false
    }

    fn reauth(&self, req: &Request, ctx: &Ctx) -> Response {
        if !self.attempt(req.client_ip) {
            return Self::rate_limited();
        }
        let body = match req.json() {
            Ok(b) => b,
            Err(r) => return r,
        };
        let db = self.db();
        let ip = req.client_ip.to_string();
        if !self.second_proof(&db, ctx, &body) {
            let _ = db.record_login_failure(ctx.user.id);
            db.audit(
                "reauth.failure",
                "failure",
                ctx.who(),
                Some(&ip),
                None,
                json!({}),
            );
            return Response::error(401, "reauth-failed", "That did not match. Try again.");
        }
        let until = now() + Duration::minutes(REAUTH_MINUTES);
        if let Err(e) = db.set_reauth(&ctx.session.id, until) {
            return internal(e);
        }
        db.audit(
            "reauth.success",
            "success",
            ctx.who(),
            Some(&ip),
            None,
            json!({}),
        );
        Response::ok(json!({"reauth_until": ts(until)}))
    }

    fn change_password(&self, req: &Request, ctx: &Ctx) -> Response {
        let body = match req.json() {
            Ok(b) => b,
            Err(r) => return r,
        };
        let current = str_field(&body, "current_password").unwrap_or("");
        let new = str_field(&body, "new_password").unwrap_or("");
        let ip = req.client_ip.to_string();
        if !self.attempt(req.client_ip) {
            return Self::rate_limited();
        }
        if current.len() > 1024 || !crypto::verify_password(current, &ctx.user.password_hash) {
            let db = self.db();
            let _ = db.record_login_failure(ctx.user.id);
            db.audit(
                "password.change",
                "failure",
                ctx.who(),
                Some(&ip),
                None,
                json!({"reason": "current password wrong"}),
            );
            return Response::error(401, "reauth-failed", "The current password is not correct.");
        }
        if let Some(problem) = crypto::password_problem(&ctx.user.username, new) {
            return invalid(problem);
        }
        if new == current {
            return invalid("The new password must differ from the current one.");
        }
        let hash = crypto::hash_password(new);
        let db = self.db();
        if let Err(e) = db.set_password(ctx.user.id, &hash, false) {
            return internal(e);
        }
        let revoked = db
            .delete_user_sessions(ctx.user.id, Some(&ctx.session.id))
            .unwrap_or(0);
        db.audit(
            "password.change",
            "success",
            ctx.who(),
            Some(&ip),
            None,
            json!({"other_sessions_revoked": revoked}),
        );
        Response::no_content()
    }

    fn list_sessions(&self, ctx: &Ctx, user: Option<i64>) -> Response {
        match self.db().sessions(user) {
            Err(e) => internal(e),
            Ok(list) => Response::ok(json!({"sessions": list.iter().map(|(s, name)| json!({
                "id": s.id, "username": name, "created_at": s.created_at, "last_seen_at": s.last_seen_at,
                "expires_at": s.expires_at, "ip": s.ip, "user_agent": s.user_agent, "current": s.id == ctx.session.id,
            })).collect::<Vec<_>>()})),
        }
    }

    fn revoke_session(&self, req: &Request, ctx: &Ctx, id: &str, own: bool) -> Response {
        let db = self.db();
        let Some(target) = db.session(id).ok().flatten() else {
            return Response::error(404, "not-found", "No such session.");
        };
        if own && target.user_id != ctx.user.id {
            return Response::error(404, "not-found", "No such session.");
        }
        let _ = db.delete_session(id);
        db.audit(
            "session.revoke",
            "success",
            ctx.who(),
            Some(&req.client_ip.to_string()),
            Some(&format!("user:{}", target.user_id)),
            json!({"session": id}),
        );
        Response::no_content()
    }

    fn mfa_setup(&self, req: &Request, ctx: &Ctx) -> Response {
        if ctx.user.mfa_enabled() {
            return Response::error(
                409,
                "conflict",
                "Two-factor authentication is already on. Turn it off first to replace it.",
            );
        }
        let secret = crypto::new_totp_secret();
        if let Err(e) = self.db().set_totp_pending(ctx.user.id, &secret) {
            return internal(e);
        }
        let host = req.header("host").unwrap_or("vaultline");
        let uri = crypto::otpauth_uri(
            "Vaultline",
            &format!("{}@{host}", ctx.user.username),
            &secret,
        );
        Response::ok(json!({"secret": secret, "otpauth_uri": uri}))
    }

    fn mfa_enable(&self, req: &Request, ctx: &Ctx) -> Response {
        let body = match req.json() {
            Ok(b) => b,
            Err(r) => return r,
        };
        let Some(pending) = ctx.user.totp_pending_secret.as_deref() else {
            return Response::error(409, "conflict", "Start the setup first.");
        };
        let code = str_field(&body, "code").unwrap_or("");
        let db = self.db();
        let Some(step) = crypto::totp_match(pending, code, now().timestamp(), None) else {
            db.audit(
                "mfa.enable",
                "failure",
                ctx.who(),
                Some(&req.client_ip.to_string()),
                None,
                json!({}),
            );
            return invalid(
                "That code does not match. Check the time on your device and try again.",
            );
        };
        let (codes, hashes) = crypto::recovery_codes();
        if let Err(e) = db.set_totp(ctx.user.id, Some(pending), None, &hashes) {
            return internal(e);
        }
        let _ = db.set_totp_last_step(ctx.user.id, step);
        db.audit(
            "mfa.enable",
            "success",
            ctx.who(),
            Some(&req.client_ip.to_string()),
            None,
            json!({}),
        );
        Response::ok(json!({"recovery_codes": codes}))
    }

    fn mfa_disable(&self, req: &Request, ctx: &Ctx) -> Response {
        let body = match req.json() {
            Ok(b) => b,
            Err(r) => return r,
        };
        if ctx.settings.require_mfa_for_admins && ctx.is_admin() {
            return Response::error(
                403,
                "forbidden",
                "Two-factor authentication is required for administrators.",
            );
        }
        let password = str_field(&body, "password").unwrap_or("");
        if password.len() > 1024 || !crypto::verify_password(password, &ctx.user.password_hash) {
            return Response::error(401, "reauth-failed", "The password is not correct.");
        }
        let db = self.db();
        if let Err(e) = db.set_totp(ctx.user.id, None, None, &[]) {
            return internal(e);
        }
        db.audit(
            "mfa.disable",
            "success",
            ctx.who(),
            Some(&req.client_ip.to_string()),
            None,
            json!({}),
        );
        Response::no_content()
    }

    fn set_preferences(&self, req: &Request, ctx: &Ctx) -> Response {
        let body = match req.json() {
            Ok(b) => b,
            Err(r) => return r,
        };
        let theme = str_field(&body, "theme").unwrap_or("system");
        let density = str_field(&body, "density").unwrap_or("comfortable");
        let default_app = body.get("default_app").and_then(Value::as_str);
        if !["system", "light", "dark"].contains(&theme)
            || !["comfortable", "compact"].contains(&density)
            || default_app.is_some_and(|a| !plain_name(a))
        {
            return invalid(
                "theme is system, light or dark; density is comfortable or compact; default_app is an application name.",
            );
        }
        let value = json!({"theme": theme, "density": density, "default_app": default_app});
        match self.db().set_preferences(ctx.user.id, &value) {
            Ok(()) => Response::ok(value),
            Err(e) => internal(e),
        }
    }

    // ---- administration -------------------------------------------------

    fn target_user(&self, id: &str) -> Result<User, Response> {
        let id: i64 = id
            .parse()
            .map_err(|_| Response::error(404, "not-found", "No such user."))?;
        self.db()
            .user(id)
            .map_err(internal)?
            .ok_or_else(|| Response::error(404, "not-found", "No such user."))
    }

    fn create_user(&self, req: &Request, ctx: &Ctx) -> Response {
        let body = match req.json() {
            Ok(b) => b,
            Err(r) => return r,
        };
        let username = str_field(&body, "username")
            .unwrap_or("")
            .trim()
            .to_lowercase();
        let display = str_field(&body, "display_name")
            .unwrap_or("")
            .trim()
            .to_string();
        let role = str_field(&body, "role").and_then(Role::parse);
        let password = str_field(&body, "temporary_password").unwrap_or("");
        if !store::valid_username(&username) {
            return invalid(
                "A username has 1 to 64 lowercase letters, digits, dots, dashes or underscores.",
            );
        }
        if display.chars().count() > 100 {
            return invalid("The display name has at most 100 characters.");
        }
        let Some(role) = role else {
            return invalid("The role is admin, operator or viewer.");
        };
        if let Some(problem) = crypto::password_problem(&username, password) {
            return invalid(problem);
        }
        let hash = crypto::hash_password(password);
        let db = self.db();
        let name = if display.is_empty() {
            username.clone()
        } else {
            display
        };
        match db.create_user(&username, &name, role, &hash, true) {
            Err(e) if e.contains("taken") => {
                Response::error(409, "conflict", "That username is taken.")
            }
            Err(e) => internal(e),
            Ok(user) => {
                db.audit(
                    "user.create",
                    "success",
                    ctx.who(),
                    Some(&req.client_ip.to_string()),
                    Some(&username),
                    json!({"role": role.as_str()}),
                );
                Response::json(201, &user.admin_json())
            }
        }
    }

    fn update_user(&self, req: &Request, ctx: &Ctx, id: &str) -> Response {
        let target = match self.target_user(id) {
            Ok(u) => u,
            Err(r) => return r,
        };
        let body = match req.json() {
            Ok(b) => b,
            Err(r) => return r,
        };
        let display = body.get("display_name").map(|v| v.as_str().map(str::trim));
        let role = body.get("role").map(|v| v.as_str().and_then(Role::parse));
        let active = body.get("active").map(Value::as_bool);
        if matches!(display, Some(None))
            || matches!(role, Some(None))
            || matches!(active, Some(None))
        {
            return invalid(
                "display_name is text, role is admin, operator or viewer, active is true or false.",
            );
        }
        let (display, role, active) = (display.flatten(), role.flatten(), active.flatten());
        if display.is_some_and(|d| d.chars().count() > 100) {
            return invalid("The display name has at most 100 characters.");
        }
        let demoting = target.role == Role::Admin && role.is_some_and(|r| r != Role::Admin);
        let disabling = target.active && active == Some(false);
        if target.id == ctx.user.id && (demoting || disabling) {
            return Response::error(
                409,
                "conflict",
                "You cannot remove your own administrator role or disable yourself.",
            );
        }
        let db = self.db();
        if target.role == Role::Admin
            && target.active
            && (demoting || disabling)
            && db.active_admins().unwrap_or(0) <= 1
        {
            return Response::error(409, "conflict", "This is the last active administrator.");
        }
        if let Err(e) = db.update_user(target.id, display, role, active) {
            return internal(e);
        }
        db.audit(
            "user.update",
            "success",
            ctx.who(),
            Some(&req.client_ip.to_string()),
            Some(&target.username),
            json!({"role": role.map(Role::as_str), "active": active, "display_name_changed": display.is_some(),
                   "previous_role": target.role.as_str(), "previously_active": target.active}),
        );
        match db.user(target.id) {
            Ok(Some(u)) => Response::ok(u.admin_json()),
            Ok(None) => Response::error(404, "not-found", "No such user."),
            Err(e) => internal(e),
        }
    }

    fn reset_password(&self, req: &Request, ctx: &Ctx, id: &str) -> Response {
        let target = match self.target_user(id) {
            Ok(u) => u,
            Err(r) => return r,
        };
        let body = match req.json() {
            Ok(b) => b,
            Err(r) => return r,
        };
        let password = str_field(&body, "temporary_password").unwrap_or("");
        if let Some(problem) = crypto::password_problem(&target.username, password) {
            return invalid(problem);
        }
        let hash = crypto::hash_password(password);
        let db = self.db();
        if let Err(e) = db.set_password(target.id, &hash, true) {
            return internal(e);
        }
        let revoked = db.delete_user_sessions(target.id, None).unwrap_or(0);
        db.audit(
            "password.reset",
            "success",
            ctx.who(),
            Some(&req.client_ip.to_string()),
            Some(&target.username),
            json!({"sessions_revoked": revoked}),
        );
        Response::no_content()
    }

    fn reset_mfa(&self, req: &Request, ctx: &Ctx, id: &str) -> Response {
        let target = match self.target_user(id) {
            Ok(u) => u,
            Err(r) => return r,
        };
        let db = self.db();
        if let Err(e) = db.set_totp(target.id, None, None, &[]) {
            return internal(e);
        }
        db.audit(
            "mfa.reset",
            "success",
            ctx.who(),
            Some(&req.client_ip.to_string()),
            Some(&target.username),
            json!({}),
        );
        Response::no_content()
    }

    fn audit_log(&self, req: &Request) -> Response {
        let limit = req
            .head
            .query("limit")
            .and_then(|l| l.parse::<i64>().ok())
            .unwrap_or(100)
            .clamp(1, 500);
        let before = req.head.query("before").and_then(|b| b.parse::<i64>().ok());
        let event = req
            .head
            .query("event")
            .filter(|e| !e.is_empty() && e.len() <= 64);
        let username = req
            .head
            .query("username")
            .filter(|u| !u.is_empty() && u.len() <= 64);
        match self.db().audit_events(limit, before, event, username) {
            Err(e) => internal(e),
            Ok(events) => {
                let next = (events.len() as i64 == limit)
                    .then(|| events.last().and_then(|e| e["id"].as_i64()))
                    .flatten();
                Response::ok(json!({"events": events, "next_before": next}))
            }
        }
    }

    fn put_settings(&self, req: &Request, ctx: &Ctx) -> Response {
        let body = match req.json() {
            Ok(b) => b,
            Err(r) => return r,
        };
        let Ok(settings) = serde_json::from_value::<Settings>(body) else {
            return invalid("The settings document has unknown or missing fields.");
        };
        if let Some(problem) = settings.problem() {
            return invalid(problem);
        }
        let db = self.db();
        if let Err(e) = db.set_settings(&settings) {
            return internal(e);
        }
        db.audit(
            "settings.update",
            "success",
            ctx.who(),
            Some(&req.client_ip.to_string()),
            None,
            json!({"before": ctx.settings, "after": settings}),
        );
        Response::ok(json!(settings))
    }

    // ---- Vaultline through serve ---------------------------------------

    fn backend_call(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Reply, Response> {
        let version = self
            .backend
            .version()
            .map_err(|e| Response::error(502, "backend-unavailable", &e))?;
        if !version.compatible() {
            return Err(Response::error(
                502,
                "backend-incompatible",
                &format!(
                    "vaultline serve speaks API v{}; this dashboard needs v{}.",
                    version.api,
                    crate::backend::API_MAJOR
                ),
            ));
        }
        let reply = self
            .backend
            .call(method, path, body, READ_TIMEOUT)
            .map_err(|e| Response::error(502, "backend-unavailable", &e))?;
        Ok(reply)
    }

    /// `serve`'s answer, with its errors in the dashboard's shape.
    fn relay(reply: Reply) -> Response {
        if reply.status < 400 {
            return Response::json(reply.status, &reply.body);
        }
        let message = reply.body["error"]["message"]
            .as_str()
            .unwrap_or("vaultline serve refused the request")
            .to_string();
        match reply.status {
            401 => Response::error(
                502,
                "backend-auth",
                "vaultline serve refused the dashboard's API token; check --api-token-file.",
            ),
            400 => Response::error(400, "invalid", &message),
            404 => Response::error(404, "not-found", &message),
            409 => Response::error(409, "conflict", &message),
            _ => Response::error(502, "backend-error", &message),
        }
    }

    fn system(&self) -> Response {
        let backend = match self.backend.version() {
            Ok(v) => {
                json!({"reachable": true, "api": v.api, "vaultline": v.vaultline, "compatible": v.compatible(),
                            "features": {"doctor": v.has_doctor()}, "error": null})
            }
            Err(e) => {
                json!({"reachable": false, "api": null, "vaultline": null, "compatible": false,
                             "features": {"doctor": false}, "error": e})
            }
        };
        Response::ok(
            json!({"dashboard": {"version": self.version}, "backend": backend, "restore_staging": self.restore_staging.is_some()}),
        )
    }

    fn apps(&self) -> Response {
        match self.backend_call("GET", "apps", None) {
            Err(r) => r,
            Ok(reply) if reply.status >= 400 => Self::relay(reply),
            Ok(reply) => {
                let apps: Vec<Value> = reply.body["apps"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(|x| x["name"].as_str())
                            .map(|n| json!({"name": n}))
                            .collect()
                    })
                    .unwrap_or_default();
                Response::ok(json!({"apps": apps}))
            }
        }
    }

    fn app_read(&self, req: &Request, ctx: &Ctx, app: &str, rest: &[&str]) -> Response {
        let path = match rest {
            ["status"] => {
                if matches!(req.head.query("offline"), Some("1" | "true")) {
                    format!("apps/{app}/status?offline=1")
                } else {
                    format!("apps/{app}/status")
                }
            }
            ["history"] => {
                let mut q = vec![];
                if let Some(limit) = req.head.query("limit") {
                    match limit.parse::<u32>() {
                        Ok(n) if (1..=1000).contains(&n) => q.push(format!("limit={n}")),
                        _ => return invalid("`limit` is a number from 1 to 1000."),
                    }
                }
                if let Some(kind) = req.head.query("kind") {
                    if !plain_name(kind) {
                        return invalid("`kind` is not an operation kind.");
                    }
                    q.push(format!("kind={kind}"));
                }
                if q.is_empty() {
                    format!("apps/{app}/history")
                } else {
                    format!("apps/{app}/history?{}", q.join("&"))
                }
            }
            ["snapshots"] => format!("apps/{app}/snapshots"),
            ["retention"] => format!("apps/{app}/retention"),
            ["config"] if ctx.can("config.read") => format!("apps/{app}/config"),
            ["config"] => return forbidden(),
            ["doctor"] => format!("apps/{app}/doctor"),
            _ => return Response::error(404, "not-found", "No such endpoint."),
        };
        match self.backend_call("GET", &path, None) {
            Err(r) => r,
            // A 3.0 serve has no doctor endpoint.
            Ok(reply)
                if rest == ["doctor"]
                    && reply.status == 404
                    && reply.body["error"]["message"]
                        .as_str()
                        .is_some_and(|m| m.starts_with("no endpoint")) =>
            {
                Response::error(
                    501,
                    "unsupported",
                    "Diagnostics need vaultline serve 3.1 or newer.",
                )
            }
            Ok(mut reply) => {
                if rest == ["config"]
                    && !ctx.is_admin()
                    && let Some(o) = reply.body.as_object_mut()
                {
                    o.remove("path");
                }
                Self::relay(reply)
            }
        }
    }

    fn present_op(&self, ctx: &Ctx, mut op: Value) -> Value {
        let id = op["id"].as_str().unwrap_or("").to_string();
        let started = op["started_at"].as_str().unwrap_or("").to_string();
        if let Some(o) = op.as_object_mut() {
            if !ctx.is_admin() {
                o.remove("args");
            }
            let by = self.db().started_by(&id, &started).ok().flatten();
            o.insert("started_by".into(), json!(by));
        }
        op
    }

    fn start_operation(&self, req: &Request, ctx: &Ctx, app: &str) -> Response {
        let body = match req.json() {
            Ok(b) => b,
            Err(r) => return r,
        };
        let Some(fields) = body.as_object() else {
            return invalid("The body is an operation request object.");
        };
        const KNOWN: &[&str] = &[
            "kind",
            "snapshot",
            "policy",
            "source",
            "include",
            "overwrite",
            "verify",
            "confirm",
        ];
        if let Some(unknown) = fields.keys().find(|k| !KNOWN.contains(&k.as_str())) {
            return invalid(&format!("Unknown field `{unknown}`."));
        }
        let kind = str_field(&body, "kind").unwrap_or("");
        let needed = match kind {
            "backup" => "backup.run",
            "verify" => "verify.run",
            "restore-preview" => "restore.preview",
            "restore" => "restore.run",
            _ => return invalid("`kind` is backup, verify, restore-preview or restore."),
        };
        if !ctx.can(needed) {
            return forbidden();
        }
        let mut request = serde_json::Map::new();
        request.insert("kind".into(), json!(kind));
        for key in ["snapshot", "policy", "source"] {
            if let Some(v) = body.get(key) {
                // A snapshot id is up to 128 characters; other names up to 64.
                let ok = |s: &&str| {
                    plain_name(s)
                        || (key == "snapshot"
                            && s.len() <= 128
                            && plain_name(&s[..64.min(s.len())])
                            && s.bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)))
                };
                let Some(text) = v.as_str().filter(ok) else {
                    return invalid(&format!("`{key}` is not a valid name."));
                };
                request.insert(key.into(), json!(text));
            }
        }
        let overwrite = str_field(&body, "overwrite").unwrap_or("never");
        let restoring = kind.starts_with("restore");
        if restoring {
            if !["never", "if-newer", "always"].contains(&overwrite) {
                return invalid("`overwrite` is never, if-newer or always.");
            }
            let Some(staging) = &self.restore_staging else {
                return Response::error(
                    409,
                    "restore-disabled",
                    "Restores are not enabled on this dashboard (no --restore-staging).",
                );
            };
            request.insert(
                "target".into(),
                json!(staging.join(app).to_string_lossy().replace('\\', "/")),
            );
            if let Some(include) = body.get("include") {
                let Some(list) = include.as_array().filter(|l| l.len() <= 100) else {
                    return invalid("`include` is a list of at most 100 paths.");
                };
                if list.iter().any(|p| {
                    p.as_str()
                        .is_none_or(|s| s.is_empty() || s.len() > 4096 || s.contains('\0'))
                }) {
                    return invalid("Each `include` entry is a relative path.");
                }
                request.insert("include".into(), include.clone());
            }
            if overwrite != "never" {
                request.insert("overwrite".into(), json!(overwrite));
            }
            if let Some(v) = body.get("verify").and_then(Value::as_bool) {
                request.insert("verify".into(), json!(v));
            }
        } else if body.get("include").is_some()
            || body.get("overwrite").is_some()
            || body.get("source").is_some()
        {
            return invalid("Only a restore takes `source`, `include` and `overwrite`.");
        }
        if kind == "restore" {
            if overwrite != "never" && !ctx.can("restore.overwrite") {
                return Response::error(
                    403,
                    "forbidden",
                    "Overwriting existing files needs an administrator, and the setting that allows it.",
                );
            }
            if str_field(&body, "confirm") != Some(app) {
                return invalid("Type the application's name to confirm the restore.");
            }
            let fresh = ctx
                .session
                .reauth_until
                .as_deref()
                .and_then(parse_ts)
                .is_some_and(|t| t > now());
            if !fresh {
                return Response::error(
                    403,
                    "reauth-required",
                    "Confirm your password to restore.",
                );
            }
            if overwrite != "never" {
                request.insert("yes".into(), json!(true));
            }
            if !request.contains_key("snapshot") {
                return invalid("A restore needs `snapshot`.");
            }
        }
        if kind == "restore-preview" && !request.contains_key("snapshot") {
            return invalid("A preview needs `snapshot`.");
        }
        let request = Value::Object(request);
        let reply =
            match self.backend_call("POST", &format!("apps/{app}/operations"), Some(&request)) {
                Ok(r) => r,
                Err(r) => return r,
            };
        let db_ip = req.client_ip.to_string();
        let detail = json!({"kind": kind, "snapshot": request.get("snapshot"), "source": request.get("source"),
                            "overwrite": overwrite, "status": reply.status});
        if reply.status >= 400 {
            self.db().audit(
                "operation.start",
                "refused",
                ctx.who(),
                Some(&db_ip),
                Some(app),
                detail,
            );
            return Self::relay(reply);
        }
        {
            let db = self.db();
            let _ = db.record_started(
                reply.body["id"].as_str().unwrap_or(""),
                reply.body["started_at"].as_str().unwrap_or(""),
                &ctx.user.username,
                app,
                kind,
            );
            db.audit(
                "operation.start",
                "success",
                ctx.who(),
                Some(&db_ip),
                Some(app),
                detail,
            );
        }
        Response::json(reply.status, &self.present_op(ctx, reply.body))
    }

    fn operations(&self, ctx: &Ctx, id: Option<&str>) -> Response {
        let path = id
            .map(|i| format!("operations/{i}"))
            .unwrap_or_else(|| "operations".into());
        match self.backend_call("GET", &path, None) {
            Err(r) => r,
            Ok(reply) if reply.status >= 400 => Self::relay(reply),
            Ok(reply) => {
                if id.is_some() {
                    return Response::ok(self.present_op(ctx, reply.body));
                }
                let ops: Vec<Value> = reply.body["operations"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default()
                    .into_iter()
                    .map(|o| self.present_op(ctx, o))
                    .collect();
                Response::ok(json!({"operations": ops}))
            }
        }
    }

    fn cancel(&self, req: &Request, ctx: &Ctx, id: &str) -> Response {
        if !ctx.can("operation.cancel") {
            return forbidden();
        }
        match self.backend_call("POST", &format!("operations/{id}/cancel"), Some(&json!({}))) {
            Err(r) => r,
            Ok(reply) => {
                let outcome = if reply.status < 400 {
                    "success"
                } else {
                    "refused"
                };
                self.db().audit(
                    "operation.cancel",
                    outcome,
                    ctx.who(),
                    Some(&req.client_ip.to_string()),
                    Some(id),
                    json!({}),
                );
                if reply.status >= 400 {
                    return Self::relay(reply);
                }
                Response::ok(self.present_op(ctx, reply.body))
            }
        }
    }

    // ---- notifications ---------------------------------------------------

    fn cached(
        &self,
        key: &str,
        fetch: impl FnOnce() -> Result<Value, String>,
    ) -> Result<Value, String> {
        if let Some((at, v)) = self.cache.lock().expect("cache").get(key)
            && at.elapsed() < StdDuration::from_secs(60)
        {
            return Ok(v.clone());
        }
        let v = fetch()?;
        self.cache
            .lock()
            .expect("cache")
            .insert(key.to_string(), (Instant::now(), v.clone()));
        Ok(v)
    }

    fn fetch(&self, path: &str) -> Result<Value, String> {
        match self.backend_call("GET", path, None) {
            Ok(r) if r.status < 400 => Ok(r.body),
            Ok(r) => Err(format!("vaultline serve answered {}", r.status)),
            Err(_) => Err("vaultline serve is unreachable".into()),
        }
    }

    fn notifications(&self, ctx: &Ctx) -> Response {
        let apps = match self.cached("apps", || self.fetch("apps")) {
            Ok(a) => a,
            Err(e) => return Response::error(502, "backend-unavailable", &e),
        };
        let names: Vec<String> = apps["apps"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|x| x["name"].as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default();
        let mut list = Vec::new();
        let horizon = now() - Duration::days(30);
        for app in names.iter().filter(|a| plain_name(a)) {
            if let Ok(status) = self.cached(&format!("status:{app}"), || {
                self.fetch(&format!("apps/{app}/status"))
            }) {
                list.extend(health_notifications(app, &status));
            }
            if let Ok(history) = self.cached(&format!("history:{app}"), || {
                self.fetch(&format!("apps/{app}/history?limit=200"))
            }) {
                list.extend(history_notifications(app, &history, horizon));
            }
        }
        let read = self.db().read_keys(ctx.user.id).unwrap_or_default();
        for n in &mut list {
            let key = n["key"].as_str().unwrap_or("").to_string();
            n["read"] = json!(read.contains(&key));
        }
        list.sort_by(|a, b| {
            b["at"]
                .as_str()
                .unwrap_or("")
                .cmp(a["at"].as_str().unwrap_or(""))
        });
        let unread = list.iter().filter(|n| n["read"] == false).count();
        Response::ok(json!({"notifications": list, "unread": unread}))
    }

    fn mark_read(&self, req: &Request, ctx: &Ctx) -> Response {
        let body = match req.json() {
            Ok(b) => b,
            Err(r) => return r,
        };
        let keys: Vec<String> = if body["all"] == true {
            match self.notifications(ctx) {
                r if r.status == 200 => serde_json::from_slice::<Value>(&r.body)
                    .ok()
                    .and_then(|v| {
                        v["notifications"].as_array().map(|a| {
                            a.iter()
                                .filter_map(|n| n["key"].as_str().map(String::from))
                                .collect()
                        })
                    })
                    .unwrap_or_default(),
                other => return other,
            }
        } else {
            match body["keys"].as_array() {
                Some(a) if a.len() <= 1000 => a
                    .iter()
                    .filter_map(|k| k.as_str().filter(|s| s.len() <= 200).map(String::from))
                    .collect(),
                _ => return invalid("Send {\"keys\": [...]} or {\"all\": true}."),
            }
        };
        match self.db().mark_read(ctx.user.id, &keys) {
            Ok(()) => Response::no_content(),
            Err(e) => internal(e),
        }
    }
}

pub fn health_notifications(app: &str, status: &Value) -> Vec<Value> {
    let mut out = Vec::new();
    let mut push = |policy: &str, reason: &Value| {
        let state = reason["state"].as_str().unwrap_or("");
        let severity = match state {
            "fail" => "critical",
            "warn" => "warning",
            _ => return,
        };
        let code = reason["code"].as_str().unwrap_or("health");
        out.push(json!({
            "key": format!("health:{app}:{policy}:{code}"),
            "severity": severity,
            "title": format!("{app}: {}", code.replace('-', " ")),
            "detail": reason["message"].as_str().unwrap_or(""),
            "app": app, "op": null,
            "at": status["health"]["policies"].as_array()
                .and_then(|p| p.iter().find(|x| x["policy"] == policy))
                .and_then(|p| p["last_backup"]["at"].as_str())
                .unwrap_or(""),
        }));
    };
    for reason in status["health"]["reasons"].as_array().into_iter().flatten() {
        push("all", reason);
    }
    for policy in status["health"]["policies"]
        .as_array()
        .into_iter()
        .flatten()
    {
        let name = policy["policy"].as_str().unwrap_or("default");
        for reason in policy["reasons"].as_array().into_iter().flatten() {
            push(name, reason);
        }
    }
    out
}

pub fn history_notifications(
    app: &str,
    history: &Value,
    horizon: chrono::DateTime<chrono::Utc>,
) -> Vec<Value> {
    history["operations"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|op| {
            matches!(
                op["status"].as_str(),
                Some("failed" | "partial" | "interrupted")
            )
        })
        .filter(|op| {
            op["ended_at"]
                .as_str()
                .or(op["started_at"].as_str())
                .and_then(parse_ts)
                .is_some_and(|t| t >= horizon)
        })
        .map(|op| {
            let kind = op["kind"].as_str().unwrap_or("operation");
            let status = op["status"].as_str().unwrap_or("failed");
            json!({
                "key": format!("op:{app}:{}", op["op"].as_str().unwrap_or("")),
                "severity": if status == "partial" { "warning" } else { "critical" },
                "title": format!("{app}: {kind} {status}"),
                "detail": op["message"].as_str().or(op["category"].as_str()).unwrap_or(""),
                "app": app, "op": op["op"],
                "at": op["ended_at"].as_str().or(op["started_at"].as_str()).unwrap_or(""),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roles_follow_the_table() {
        let mut s = Settings::default();
        let viewer = permissions(Role::Viewer, &s);
        assert!(
            viewer.contains(&"restore.preview")
                && !viewer.contains(&"backup.run")
                && !viewer.contains(&"config.read")
        );
        let op = permissions(Role::Operator, &s);
        assert!(
            op.contains(&"restore.run")
                && !op.contains(&"users.manage")
                && !op.contains(&"restore.overwrite")
        );
        let admin = permissions(Role::Admin, &s);
        assert!(admin.contains(&"users.manage") && !admin.contains(&"restore.overwrite"));
        s.operator_can_restore = false;
        s.admin_can_overwrite = true;
        assert!(!permissions(Role::Operator, &s).contains(&"restore.run"));
        assert!(permissions(Role::Admin, &s).contains(&"restore.overwrite"));
    }

    #[test]
    fn notifications_come_from_health_and_failed_runs() {
        let status = json!({"health": {"reasons": [], "policies": [{"policy": "default", "last_backup": {"at": "2026-12-25T15:00:31Z"},
            "reasons": [{"code": "backup-failed", "message": "the latest backup failed", "state": "fail"},
                        {"code": "fine", "message": "", "state": "ok"}]}]}});
        let n = health_notifications("shop", &status);
        assert_eq!(n.len(), 1);
        assert_eq!(n[0]["key"], "health:shop:default:backup-failed");
        assert_eq!(n[0]["severity"], "critical");
        let history = json!({"operations": [
            {"op": "a", "kind": "backup", "status": "failed", "ended_at": "2026-12-25T15:00:31Z", "message": "boom"},
            {"op": "b", "kind": "backup", "status": "success", "ended_at": "2026-12-25T15:00:31Z"},
            {"op": "c", "kind": "verify", "status": "interrupted", "ended_at": "2020-01-01T00:00:00Z"},
            {"op": "d", "kind": "backup", "status": "partial", "started_at": "2026-12-25T15:00:31Z", "ended_at": null}]});
        let horizon = parse_ts("2026-12-01T00:00:00Z").expect("ts");
        let n = history_notifications("shop", &history, horizon);
        assert_eq!(n.len(), 2, "{n:?}");
        assert_eq!(n[0]["key"], "op:shop:a");
        assert_eq!(n[1]["severity"], "warning");
    }

    #[test]
    fn names() {
        assert!(plain_name("shop-1"));
        assert!(!plain_name("../etc"));
        assert!(!plain_name("a/b"));
        assert!(!plain_name(""));
    }
}
