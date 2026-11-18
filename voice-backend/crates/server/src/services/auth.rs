//! Who is calling the API, and what they may do.
//!
//! Three kinds of credential reach `/v1`:
//!
//! - the root `API_KEY` from the environment: acts as the platform owner,
//!   inside the default organisation unless `X-Org-Id` says otherwise (the
//!   CRM dialer and the shell scripts use it);
//! - a sign-in token (`vs_…`) from `POST /v1/auth/login`;
//! - an organisation API key (`vk_…`) with scopes.
//!
//! Tokens and keys are 32 random bytes; only their SHA-256 is stored.
//! Resolved identities are cached for 30 s so authentication stays off the
//! database on busy paths; logout, revocation and password changes drop
//! the cached entries at once.

use std::{num::NonZeroU32, sync::Arc, time::Duration};

use axum::{
    extract::FromRequestParts,
    http::{request::Parts, Method},
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use chrono::{DateTime, Utc};
use common::{config::AdminConfig, ids::TenantId, AppError, ErrorCode};
use governor::{DefaultKeyedRateLimiter, Quota, RateLimiter};
use moka::sync::Cache;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::PgPool;
use subtle::ConstantTimeEq;
use uuid::Uuid;

use super::util::sha256_hex;
use crate::{error::ApiError, state::AppState};

/// Prefix of sign-in tokens.
pub const SESSION_PREFIX: &str = "vs_";
/// Prefix of organisation API keys.
pub const API_KEY_PREFIX: &str = "vk_";
/// Header a platform owner uses to act inside an organisation.
pub const ORG_HEADER: &str = "x-org-id";

/// How long a resolved credential is trusted without asking the database.
const CACHE_TTL: Duration = Duration::from_secs(30);
/// Dashboard sign-ins last a working day; the Android app stays signed in.
const WEB_SESSION: Duration = Duration::from_secs(12 * 3600);
const ANDROID_SESSION: Duration = Duration::from_secs(30 * 24 * 3600);

/// A role a person can have.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, sqlx::Type)]
#[serde(rename_all = "snake_case")]
#[sqlx(type_name = "text", rename_all = "snake_case")]
pub enum Role {
    /// The platform owner: every organisation, rates, numbers.
    SuperAdmin,
    /// Runs one organisation: agents, staff, IVR, keys.
    OrgAdmin,
    /// Takes and makes calls, reads the organisation's calls.
    Staff,
}

impl Role {
    /// Wire and database value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SuperAdmin => "super_admin",
            Self::OrgAdmin => "org_admin",
            Self::Staff => "staff",
        }
    }
}

/// What a request needs to be allowed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Perm {
    /// See the organisation's data.
    Read,
    /// Place, end and rate calls.
    Call,
    /// Change agents, knowledge, staff, IVR, keys.
    Manage,
    /// Platform owner only: organisations, rates, real costs.
    Platform,
}

/// API key scopes, in the only combinations offered.
pub const SCOPE_SETS: [&[&str]; 3] = [&["read"], &["read", "call"], &["read", "call", "manage"]];

/// Who sent the request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Actor {
    /// The environment's `API_KEY`.
    Root,
    /// A signed-in person.
    User {
        /// User ID.
        id: Uuid,
        /// Their role.
        role: Role,
        /// The sign-in session (for logout).
        session: Uuid,
    },
    /// An organisation API key.
    ApiKey {
        /// Key ID.
        id: Uuid,
        /// Granted scopes.
        scopes: Vec<String>,
    },
}

/// The authenticated caller and the organisation the request acts in.
#[derive(Debug, Clone)]
pub struct Principal {
    /// Organisation every query is scoped to.
    pub tenant: TenantId,
    /// Who it is.
    pub actor: Actor,
}

impl Principal {
    /// Whether this caller may do `perm`.
    pub fn can(&self, perm: Perm) -> bool {
        match &self.actor {
            Actor::Root => true,
            Actor::User { role, .. } => match role {
                Role::SuperAdmin => true,
                Role::OrgAdmin => perm <= Perm::Manage,
                Role::Staff => perm <= Perm::Call,
            },
            Actor::ApiKey { scopes, .. } => {
                let has = |s: &str| scopes.iter().any(|x| x == s);
                match perm {
                    Perm::Read => !scopes.is_empty(),
                    Perm::Call => has("call") || has("manage"),
                    Perm::Manage => has("manage"),
                    Perm::Platform => false,
                }
            }
        }
    }

    /// Fails with `forbidden` unless this caller may do `perm`.
    pub fn require(&self, perm: Perm) -> Result<(), AppError> {
        if self.can(perm) {
            return Ok(());
        }
        let what = match perm {
            Perm::Read => "read this organisation's data",
            Perm::Call => "place or change calls",
            Perm::Manage => "change this organisation's settings",
            Perm::Platform => "manage the platform",
        };
        Err(AppError::new(
            ErrorCode::Forbidden,
            format!("this sign-in or key may not {what}"),
        ))
    }

    /// Fails unless a person (or the root key) is calling: people and keys
    /// are managed by people, never by another key.
    pub fn require_person(&self) -> Result<(), AppError> {
        match self.actor {
            Actor::ApiKey { .. } => Err(AppError::new(
                ErrorCode::Forbidden,
                "sign in to manage people and API keys",
            )),
            _ => Ok(()),
        }
    }

    /// The platform owner (root key or super admin).
    pub fn is_platform(&self) -> bool {
        self.can(Perm::Platform)
    }

    /// The signed-in person, if any.
    pub fn user_id(&self) -> Option<Uuid> {
        match self.actor {
            Actor::User { id, .. } => Some(id),
            _ => None,
        }
    }

    /// Role shown to clients.
    pub fn role(&self) -> &'static str {
        match &self.actor {
            Actor::Root => "root",
            Actor::User { role, .. } => role.as_str(),
            Actor::ApiKey { .. } => "api_key",
        }
    }
}

impl<S: Send + Sync> FromRequestParts<S> for Principal {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        parts.extensions.get::<Self>().cloned().ok_or_else(|| {
            ApiError(AppError::new(
                ErrorCode::Unauthorized,
                "missing or invalid credentials",
            ))
        })
    }
}

/// Permission a `/v1` route needs, from its method and matched path.
/// One table here instead of a check in every handler.
pub fn required_perm(method: &Method, route: &str) -> Perm {
    if route.starts_with("/v1/admin/") || route == "/v1/costs" {
        return Perm::Platform;
    }
    // The wallet and statements are for the organisation's admins; so are
    // the people list (usernames, mobiles) and the API keys.
    if route.starts_with("/v1/billing")
        || route.starts_with("/v1/users")
        || route.starts_with("/v1/api-keys")
        || route == "/v1/metrics"
    {
        return Perm::Manage;
    }
    match route {
        "/v1/me" | "/v1/me/password" | "/v1/me/phone" | "/v1/auth/logout" | "/v1/ping" => {
            return Perm::Read
        }
        // Any staff member may open their desk screen.
        "/v1/desk/ticket" => return Perm::Read,
        // A search is a read, even though it is a POST.
        "/v1/knowledge-bases/{id}/search" => return Perm::Read,
        // Each MCP tool checks its own permission.
        "/mcp" => return Perm::Read,
        _ => {}
    }
    if *method == Method::GET || *method == Method::HEAD {
        return Perm::Read;
    }
    match route {
        "/v1/calls"
        | "/v1/calls/{id}/hangup"
        | "/v1/calls/{id}/feedback"
        | "/v1/calls/{id}/review"
        | "/v1/calls/{id}/recording-link"
        | "/v1/desk/calls"
        | "/v1/dev/sim-calls" => Perm::Call,
        _ => Perm::Manage,
    }
}

/// A credential after the database said who it belongs to (cached).
#[derive(Debug, Clone)]
enum Identity {
    User {
        id: Uuid,
        role: Role,
        home: Option<TenantId>,
        session: Uuid,
        expires_at: DateTime<Utc>,
    },
    ApiKey {
        id: Uuid,
        tenant: TenantId,
        scopes: Vec<String>,
    },
}

/// What authentication needs to know about an organisation (cached).
#[derive(Debug, Clone)]
pub struct OrgInfo {
    /// `active` or `suspended`.
    pub status: String,
    /// Products the organisation may use.
    pub features: Value,
    /// Concurrent-call cap (0 = none).
    pub max_concurrent_calls: i32,
}

impl OrgInfo {
    /// Whether a product is switched on for the organisation.
    pub fn has(&self, feature: &str) -> bool {
        self.features
            .get(feature)
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }
}

/// Caches and limits shared by every request.
pub struct AuthService {
    identities: Cache<String, Identity>,
    orgs: Cache<TenantId, OrgInfo>,
    logins: DefaultKeyedRateLimiter<String>,
    /// A real Argon2 hash, verified when the username does not exist so a
    /// wrong username takes as long as a wrong password.
    dummy_hash: String,
}

impl std::fmt::Debug for AuthService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuthService").finish_non_exhaustive()
    }
}

impl Default for AuthService {
    fn default() -> Self {
        Self::new()
    }
}

impl AuthService {
    /// Empty caches; five sign-in attempts per username, then one a minute.
    pub fn new() -> Self {
        let per_minute = NonZeroU32::new(1).unwrap_or(NonZeroU32::MIN);
        let burst = NonZeroU32::new(5).unwrap_or(NonZeroU32::MIN);
        Self {
            identities: Cache::builder()
                .time_to_live(CACHE_TTL)
                .max_capacity(100_000)
                .build(),
            orgs: Cache::builder()
                .time_to_live(CACHE_TTL)
                .max_capacity(10_000)
                .build(),
            logins: RateLimiter::keyed(Quota::per_minute(per_minute).allow_burst(burst)),
            dummy_hash: hash_password("not a real password, only for timing").unwrap_or_default(),
        }
    }

    /// Forgets a cached credential (logout, revoke, password change).
    pub fn forget(&self, token_hash: &str) {
        self.identities.invalidate(token_hash);
    }

    /// Drops sign-in limiter buckets that are full again.
    pub fn prune(&self) {
        self.logins.retain_recent();
        self.logins.shrink_to_fit();
    }

    /// Forgets an organisation's cached status and features.
    pub fn forget_org(&self, tenant: TenantId) {
        self.orgs.invalidate(&tenant);
    }
}

/// Random secret with a prefix, e.g. `vk_3J…` (43 characters after it).
pub fn new_secret(prefix: &str) -> String {
    let bytes: [u8; 32] = rand::random();
    format!("{prefix}{}", URL_SAFE_NO_PAD.encode(bytes))
}

/// Argon2id hash in PHC format. CPU-heavy (~50 ms): call from a blocking task.
pub fn hash_password(password: &str) -> Result<String, AppError> {
    use argon2::{password_hash::SaltString, Argon2, PasswordHasher};
    let salt_bytes: [u8; 16] = rand::random();
    let salt =
        SaltString::encode_b64(&salt_bytes).map_err(|e| AppError::Internal(e.to_string()))?;
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|e| AppError::Internal(e.to_string()))
}

/// Checks a password against a stored hash. CPU-heavy: blocking task.
pub fn verify_password(password: &str, hash: &str) -> bool {
    use argon2::{Argon2, PasswordHash, PasswordVerifier};
    PasswordHash::new(hash)
        .map(|parsed| {
            Argon2::default()
                .verify_password(password.as_bytes(), &parsed)
                .is_ok()
        })
        .unwrap_or(false)
}

/// Hashes on the blocking pool so the async workers keep serving calls.
pub async fn hash_password_async(password: String) -> Result<String, AppError> {
    tokio::task::spawn_blocking(move || hash_password(&password))
        .await
        .map_err(|e| AppError::Internal(e.to_string()))?
}

/// Password rules: 8-128 characters.
pub fn check_password(password: &str) -> Result<(), AppError> {
    let n = password.chars().count();
    if !(8..=128).contains(&n) {
        return Err(AppError::bad_request("password must be 8-128 characters"));
    }
    Ok(())
}

/// Turns the request's credential into a [`Principal`]. `ip` is where the
/// request came from: an address that keeps sending unknown keys is
/// refused for a while before the database is asked.
pub async fn resolve(
    state: &AppState,
    credential: &str,
    org_header: Option<&str>,
    ip: std::net::IpAddr,
) -> Result<Principal, AppError> {
    let unauthorized = || AppError::new(ErrorCode::Unauthorized, "missing or invalid credentials");
    if credential.is_empty() {
        return Err(unauthorized());
    }
    let requested_org = match org_header.map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => Some(TenantId(raw.parse().map_err(|_| {
            AppError::bad_request("X-Org-Id must be an organisation id")
        })?)),
        None => None,
    };

    let root = state.config.api_key.expose().as_bytes();
    if bool::from(credential.as_bytes().ct_eq(root)) {
        let tenant = requested_org.unwrap_or(common::ids::DEFAULT_TENANT);
        org_info(state, tenant).await?;
        return Ok(Principal {
            tenant,
            actor: Actor::Root,
        });
    }
    if !credential.starts_with(SESSION_PREFIX) && !credential.starts_with(API_KEY_PREFIX) {
        return Err(unauthorized());
    }

    let hash = sha256_hex(credential.as_bytes());
    let identity = match state.auth.identities.get(&hash) {
        Some(i) => i,
        None => {
            // People already signed in (cached above) are not held up by
            // someone else on their address sending wrong keys.
            state.limits.refused(ip)?;
            let Some(i) = load_identity(&state.db, credential, &hash).await? else {
                state.limits.wrong_key(ip);
                return Err(unauthorized());
            };
            state.auth.identities.insert(hash.clone(), i.clone());
            i
        }
    };

    match identity {
        Identity::User {
            id,
            role,
            home,
            session,
            expires_at,
        } => {
            if expires_at <= Utc::now() {
                state.auth.forget(&hash);
                return Err(AppError::new(
                    ErrorCode::Unauthorized,
                    "your sign-in has expired; sign in again",
                ));
            }
            let tenant = match (role, home) {
                (Role::SuperAdmin, _) => requested_org.unwrap_or(common::ids::DEFAULT_TENANT),
                (_, Some(home)) => home,
                (_, None) => return Err(unauthorized()),
            };
            org_info(state, tenant).await?;
            Ok(Principal {
                tenant,
                actor: Actor::User { id, role, session },
            })
        }
        Identity::ApiKey { id, tenant, scopes } => {
            let org = org_info(state, tenant).await?;
            if !org.has("api") {
                return Err(AppError::new(
                    ErrorCode::Forbidden,
                    "API access is not enabled for this organisation",
                ));
            }
            Ok(Principal {
                tenant,
                actor: Actor::ApiKey { id, scopes },
            })
        }
    }
}

/// Session id, user id, role, home organisation, expiry.
type SessionRow = (Uuid, Uuid, Role, Option<Uuid>, DateTime<Utc>);
/// User id, password hash, role, home organisation, display name, phone.
type LoginRow = (Uuid, String, Role, Option<Uuid>, String, Option<String>);

async fn load_identity(
    db: &PgPool,
    credential: &str,
    hash: &str,
) -> Result<Option<Identity>, AppError> {
    if credential.starts_with(SESSION_PREFIX) {
        let row: Option<SessionRow> = sqlx::query_as(
            "SELECT s.id, u.id, u.role, u.tenant_id, s.expires_at FROM auth_sessions s \
             JOIN users u ON u.id = s.user_id \
             WHERE s.token_hash = $1 AND u.active AND s.expires_at > now()",
        )
        .bind(hash)
        .fetch_optional(db)
        .await?;
        return Ok(
            row.map(|(session, id, role, home, expires_at)| Identity::User {
                id,
                role,
                home: home.map(TenantId),
                session,
                expires_at,
            }),
        );
    }
    let row: Option<(Uuid, Uuid, Vec<String>)> = sqlx::query_as(
        "UPDATE api_keys SET last_used_at = now() \
         WHERE key_hash = $1 AND revoked_at IS NULL \
         RETURNING id, tenant_id, scopes",
    )
    .bind(hash)
    .fetch_optional(db)
    .await?;
    Ok(row.map(|(id, tenant, scopes)| Identity::ApiKey {
        id,
        tenant: TenantId(tenant),
        scopes,
    }))
}

/// The organisation's status and features (cached). `not_found` if it
/// does not exist.
pub async fn org_info(state: &AppState, tenant: TenantId) -> Result<OrgInfo, AppError> {
    if let Some(info) = state.auth.orgs.get(&tenant) {
        return Ok(info);
    }
    let row: Option<(String, Value, i32)> =
        sqlx::query_as("SELECT status, features, max_concurrent_calls FROM tenants WHERE id = $1")
            .bind(tenant.0)
            .fetch_optional(&state.db)
            .await?;
    let (status, features, max_concurrent_calls) =
        row.ok_or_else(|| AppError::not_found("organisation not found"))?;
    let info = OrgInfo {
        status,
        features,
        max_concurrent_calls,
    };
    state.auth.orgs.insert(tenant, info.clone());
    Ok(info)
}

/// `POST /v1/auth/login` body.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LoginRequest {
    /// Username (case-insensitive).
    pub username: String,
    /// Password.
    pub password: String,
    /// `web` (12 h) or `android` (30 days).
    #[serde(default)]
    pub device: Option<String>,
}

/// Checks a username and password and opens a session. Attempts are
/// limited per address (`ip`) and per username.
pub async fn login(
    state: &AppState,
    req: LoginRequest,
    ip: std::net::IpAddr,
) -> Result<Value, AppError> {
    let username = req.username.trim().to_ascii_lowercase();
    let device = req.device.as_deref().unwrap_or("web");
    let ttl = match device {
        "web" => WEB_SESSION,
        "android" => ANDROID_SESSION,
        _ => return Err(AppError::bad_request("`device` must be web or android")),
    };
    if username.is_empty() || username.len() > 64 || req.password.len() > 256 {
        return Err(AppError::new(
            ErrorCode::Unauthorized,
            "wrong username or password",
        ));
    }
    state.limits.login(ip)?;
    if state.auth.logins.check_key(&username).is_err() {
        return Err(AppError::new(
            ErrorCode::RateLimited,
            "too many sign-in attempts; wait a minute",
        ));
    }

    let row: Option<LoginRow> = sqlx::query_as(
        "SELECT id, password_hash, role, tenant_id, display_name, phone FROM users \
         WHERE username = $1 AND active",
    )
    .bind(&username)
    .fetch_optional(&state.db)
    .await?;
    let stored = row
        .as_ref()
        .map_or_else(|| state.auth.dummy_hash.clone(), |r| r.1.clone());
    let password = req.password;
    let ok = tokio::task::spawn_blocking(move || verify_password(&password, &stored))
        .await
        .map_err(|e| AppError::Internal(e.to_string()))?;
    let Some((id, _, role, home, display_name, phone)) = row.filter(|_| ok) else {
        tracing::info!(%username, "failed sign-in");
        return Err(AppError::new(
            ErrorCode::Unauthorized,
            "wrong username or password",
        ));
    };

    let token = new_secret(SESSION_PREFIX);
    let expires_at = Utc::now() + chrono::Duration::from_std(ttl).unwrap_or_default();
    sqlx::query(
        "INSERT INTO auth_sessions (id, user_id, token_hash, device, expires_at) VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(Uuid::now_v7())
    .bind(id)
    .bind(sha256_hex(token.as_bytes()))
    .bind(device)
    .bind(expires_at)
    .execute(&state.db)
    .await?;
    sqlx::query("UPDATE users SET last_login_at = now() WHERE id = $1")
        .bind(id)
        .execute(&state.db)
        .await?;
    tracing::info!(user = %id, role = role.as_str(), device, "signed in");

    let org = match home {
        Some(t) => org_json(&state.db, TenantId(t)).await?,
        None => org_json(&state.db, common::ids::DEFAULT_TENANT).await?,
    };
    Ok(json!({
        "token": token,
        "expires_at": expires_at,
        "user": {
            "id": id,
            "username": username,
            "display_name": display_name,
            "role": role,
            "phone": phone,
        },
        "org": org,
    }))
}

/// Ends the caller's sign-in session.
pub async fn logout(state: &AppState, p: &Principal) -> Result<(), AppError> {
    if let Actor::User { session, .. } = p.actor {
        let hash: Option<(String,)> =
            sqlx::query_as("DELETE FROM auth_sessions WHERE id = $1 RETURNING token_hash")
                .bind(session)
                .fetch_optional(&state.db)
                .await?;
        if let Some((hash,)) = hash {
            state.auth.forget(&hash);
        }
    }
    Ok(())
}

/// Signs a person out everywhere (deactivated, deleted, new password).
/// `keep` is a session to leave open (the one changing its own password).
pub async fn end_sessions(
    state: &AppState,
    user: Uuid,
    keep: Option<Uuid>,
) -> Result<(), AppError> {
    let hashes: Vec<(String,)> = sqlx::query_as(
        "DELETE FROM auth_sessions WHERE user_id = $1 AND ($2::uuid IS NULL OR id <> $2) RETURNING token_hash",
    )
    .bind(user)
    .bind(keep)
    .fetch_all(&state.db)
    .await?;
    for (h,) in hashes {
        state.auth.forget(&h);
    }
    Ok(())
}

/// Public view of an organisation.
pub async fn org_json(db: &PgPool, tenant: TenantId) -> Result<Value, AppError> {
    let row: Option<(Uuid, String, String, String, Value, i32)> = sqlx::query_as(
        "SELECT id, name, slug, status, features, max_concurrent_calls FROM tenants WHERE id = $1",
    )
    .bind(tenant.0)
    .fetch_optional(db)
    .await?;
    let (id, name, slug, status, features, max_concurrent_calls) =
        row.ok_or_else(|| AppError::not_found("organisation not found"))?;
    Ok(json!({
        "id": id,
        "name": name,
        "slug": slug,
        "status": status,
        "features": features,
        "max_concurrent_calls": max_concurrent_calls,
    }))
}

/// Creates the first super admin from `ADMIN_USERNAME` / `ADMIN_PASSWORD`
/// when the platform has none.
pub async fn seed_super_admin(db: &PgPool, admin: &AdminConfig) -> Result<(), AppError> {
    let exists: Option<(Uuid,)> =
        sqlx::query_as("SELECT id FROM users WHERE role = 'super_admin' LIMIT 1")
            .fetch_optional(db)
            .await?;
    if exists.is_some() {
        return Ok(());
    }
    let Some(password) = &admin.password else {
        tracing::warn!(
            "no super admin yet and ADMIN_PASSWORD is not set: only the root API_KEY can manage the platform"
        );
        return Ok(());
    };
    if password.expose().chars().count() < 8 {
        tracing::warn!("ADMIN_PASSWORD is shorter than 8 characters; change it after signing in");
    }
    let hash = hash_password_async(password.expose().to_owned()).await?;
    sqlx::query(
        "INSERT INTO users (id, tenant_id, username, display_name, password_hash, role) \
         VALUES ($1, NULL, $2, 'Platform admin', $3, 'super_admin') ON CONFLICT (username) DO NOTHING",
    )
    .bind(Uuid::now_v7())
    .bind(&admin.username)
    .bind(hash)
    .execute(db)
    .await?;
    tracing::info!(username = %admin.username, "created the first super admin");
    Ok(())
}

/// Shared handle type kept in [`AppState`].
pub type SharedAuth = Arc<AuthService>;

#[cfg(test)]
mod tests {
    use super::*;

    fn key(scopes: &[&str]) -> Principal {
        Principal {
            tenant: TenantId::new(),
            actor: Actor::ApiKey {
                id: Uuid::nil(),
                scopes: scopes.iter().map(|s| (*s).to_owned()).collect(),
            },
        }
    }

    fn user(role: Role) -> Principal {
        Principal {
            tenant: TenantId::new(),
            actor: Actor::User {
                id: Uuid::nil(),
                role,
                session: Uuid::nil(),
            },
        }
    }

    #[test]
    fn roles_and_scopes() {
        assert!(user(Role::Staff).can(Perm::Call));
        assert!(!user(Role::Staff).can(Perm::Manage));
        assert!(user(Role::OrgAdmin).can(Perm::Manage));
        assert!(!user(Role::OrgAdmin).can(Perm::Platform));
        assert!(user(Role::SuperAdmin).can(Perm::Platform));
        assert!(key(&["read"]).can(Perm::Read));
        assert!(!key(&["read"]).can(Perm::Call));
        assert!(key(&["read", "call"]).can(Perm::Call));
        assert!(!key(&["read", "call", "manage"]).can(Perm::Platform));
        assert!(key(&["read", "call", "manage"]).require_person().is_err());
        assert!(user(Role::Staff).require_person().is_ok());
    }

    #[test]
    fn route_permissions() {
        let get = Method::GET;
        let post = Method::POST;
        assert_eq!(required_perm(&get, "/v1/calls"), Perm::Read);
        assert_eq!(required_perm(&post, "/v1/calls"), Perm::Call);
        assert_eq!(required_perm(&post, "/v1/calls/{id}/hangup"), Perm::Call);
        assert_eq!(required_perm(&post, "/v1/agents"), Perm::Manage);
        assert_eq!(
            required_perm(&Method::DELETE, "/v1/agents/{id}"),
            Perm::Manage
        );
        assert_eq!(
            required_perm(&post, "/v1/knowledge-bases/{id}/search"),
            Perm::Read
        );
        assert_eq!(required_perm(&get, "/v1/admin/orgs"), Perm::Platform);
        // Staff do not see the metrics page.
        assert_eq!(required_perm(&get, "/v1/metrics"), Perm::Manage);
        assert_eq!(required_perm(&get, "/v1/costs"), Perm::Platform);
        assert_eq!(required_perm(&get, "/v1/billing"), Perm::Manage);
        // Staff and read-only keys never see colleagues' mobiles or the keys.
        assert_eq!(required_perm(&get, "/v1/users"), Perm::Manage);
        assert_eq!(required_perm(&get, "/v1/api-keys"), Perm::Manage);
        assert_eq!(required_perm(&post, "/mcp"), Perm::Read);
        assert_eq!(
            required_perm(&get, "/v1/billing/statement.csv"),
            Perm::Manage
        );
        assert_eq!(required_perm(&post, "/v1/auth/logout"), Perm::Read);
        // Anyone may listen to the hold sound; only admins change it.
        assert_eq!(required_perm(&get, "/v1/hold-sound"), Perm::Read);
        assert_eq!(
            required_perm(&get, "/v1/hold-sound/preview/{sound}"),
            Perm::Read
        );
        assert_eq!(required_perm(&Method::PUT, "/v1/hold-sound"), Perm::Manage);
    }

    #[test]
    fn passwords_round_trip() {
        let h = hash_password("correct horse").unwrap();
        assert!(h.starts_with("$argon2id$"));
        assert!(verify_password("correct horse", &h));
        assert!(!verify_password("wrong", &h));
        assert!(!verify_password("x", "not a hash"));
    }

    #[test]
    fn secrets_are_prefixed_and_random() {
        let a = new_secret(API_KEY_PREFIX);
        let b = new_secret(API_KEY_PREFIX);
        assert!(a.starts_with("vk_"));
        assert_eq!(a.len(), 3 + 43);
        assert_ne!(a, b);
    }
}
