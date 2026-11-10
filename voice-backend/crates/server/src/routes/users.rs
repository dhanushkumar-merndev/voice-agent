//! The organisation's people: admins and staff.

use axum::{
    body::Bytes,
    extract::{Path, State},
    http::StatusCode,
    Json,
};
use chrono::{DateTime, Utc};
use common::{AppError, ErrorCode};
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::{
    error::ApiResult,
    services::{
        auth::{self, Principal, Role},
        util::{check_destination, is_e164},
    },
    state::AppState,
};

fn parse<T: serde::de::DeserializeOwned>(body: &[u8]) -> Result<T, AppError> {
    serde_json::from_slice(body)
        .map_err(|e| AppError::bad_request(format!("invalid JSON body: {e}")))
}

type UserRow = (
    Uuid,
    String,
    String,
    String,
    Option<String>,
    bool,
    Option<DateTime<Utc>>,
    DateTime<Utc>,
);

const USER_COLUMNS: &str =
    "id, username, display_name, role, phone, active, last_login_at, created_at";

fn user_json(r: UserRow) -> Value {
    json!({
        "id": r.0,
        "username": r.1,
        "display_name": r.2,
        "role": r.3,
        "phone": r.4,
        "active": r.5,
        "last_login_at": r.6,
        "created_at": r.7,
    })
}

/// Lowercase, 3-64 characters of a-z 0-9 . _ - (matches the table check).
fn clean_username(raw: &str) -> Result<String, AppError> {
    let u = raw.trim().to_ascii_lowercase();
    let valid = (3..=64).contains(&u.len())
        && u.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
        && u.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    if valid {
        Ok(u)
    } else {
        Err(AppError::bad_request(
            "`username` must be 3-64 characters: letters, digits, dot, dash or underscore",
        ))
    }
}

fn clean_name(raw: &str) -> Result<String, AppError> {
    let n = raw.trim();
    if n.is_empty() || n.chars().count() > 100 {
        return Err(AppError::bad_request(
            "`display_name` must be 1-100 characters",
        ));
    }
    Ok(n.to_owned())
}

pub(crate) fn clean_phone(raw: Option<String>) -> Result<Option<String>, AppError> {
    match raw
        .map(|p| p.replace([' ', '-'], ""))
        .filter(|p| !p.is_empty())
    {
        Some(p) if is_e164(&p) => Ok(Some(p)),
        Some(_) => Err(AppError::bad_request(
            "`phone` must be an E.164 mobile number like +919876543210",
        )),
        None => Ok(None),
    }
}

fn org_role(raw: &str) -> Result<Role, AppError> {
    match raw {
        "org_admin" => Ok(Role::OrgAdmin),
        "staff" => Ok(Role::Staff),
        _ => Err(AppError::bad_request("`role` must be org_admin or staff")),
    }
}

/// Maps a duplicate username to a readable conflict.
fn unique_username(e: sqlx::Error) -> AppError {
    match &e {
        sqlx::Error::Database(d) if d.constraint() == Some("users_username_idx") => {
            AppError::new(ErrorCode::Conflict, "that username is taken")
        }
        _ => e.into(),
    }
}

/// `GET /v1/users`: everyone in the organisation.
pub async fn list_users(State(state): State<AppState>, p: Principal) -> ApiResult<Json<Value>> {
    let rows: Vec<UserRow> = sqlx::query_as(&format!(
        "SELECT {USER_COLUMNS} FROM users WHERE tenant_id = $1 ORDER BY display_name"
    ))
    .bind(p.tenant.0)
    .fetch_all(&state.db)
    .await
    .map_err(AppError::from)?;
    Ok(Json(
        json!({ "users": rows.into_iter().map(user_json).collect::<Vec<_>>() }),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateUser {
    username: String,
    display_name: String,
    password: String,
    role: String,
    #[serde(default)]
    phone: Option<String>,
}

/// `POST /v1/users`: add an admin or staff member.
pub async fn create_user(
    State(state): State<AppState>,
    p: Principal,
    body: Bytes,
) -> ApiResult<(StatusCode, Json<Value>)> {
    p.require_person()?;
    let req: CreateUser = parse(&body)?;
    let user = create_in_org(&state, p.tenant.0, req).await?;
    Ok((StatusCode::CREATED, Json(user)))
}

async fn create_in_org(state: &AppState, tenant: Uuid, req: CreateUser) -> Result<Value, AppError> {
    let username = clean_username(&req.username)?;
    let display_name = clean_name(&req.display_name)?;
    let role = org_role(&req.role)?;
    let phone = clean_phone(req.phone)?;
    if let Some(p) = &phone {
        check_destination(&state.config.limits, p, "`phone`")?;
    }
    auth::check_password(&req.password)?;
    let hash = auth::hash_password_async(req.password).await?;
    let row: UserRow = sqlx::query_as(&format!(
        "INSERT INTO users (id, tenant_id, username, display_name, password_hash, role, phone) \
         VALUES ($1, $2, $3, $4, $5, $6, $7) RETURNING {USER_COLUMNS}"
    ))
    .bind(Uuid::now_v7())
    .bind(tenant)
    .bind(username)
    .bind(display_name)
    .bind(hash)
    .bind(role.as_str())
    .bind(phone)
    .fetch_one(&state.db)
    .await
    .map_err(unique_username)?;
    Ok(user_json(row))
}

/// The first admin of a new organisation (used by the platform's create).
pub async fn create_first_admin(
    state: &AppState,
    tenant: Uuid,
    admin: Value,
) -> Result<Value, AppError> {
    let mut admin = admin;
    if let Some(obj) = admin.as_object_mut() {
        obj.insert("role".to_owned(), Value::from("org_admin"));
    }
    let req: CreateUser = serde_json::from_value(admin)
        .map_err(|e| AppError::bad_request(format!("invalid `admin`: {e}")))?;
    create_in_org(state, tenant, req).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UpdateUser {
    #[serde(default)]
    display_name: Option<String>,
    #[serde(default)]
    password: Option<String>,
    #[serde(default)]
    role: Option<String>,
    /// `null` clears the number; leave the key out to keep it.
    #[serde(default, with = "serde_with_double_option")]
    phone: Option<Option<String>>,
    #[serde(default)]
    active: Option<bool>,
}

/// Distinguishes a missing `phone` (keep) from `"phone": null` (clear).
mod serde_with_double_option {
    use serde::{Deserialize, Deserializer};

    pub fn deserialize<'de, D>(d: D) -> Result<Option<Option<String>>, D::Error>
    where
        D: Deserializer<'de>,
    {
        Ok(Some(Option::<String>::deserialize(d)?))
    }
}

/// `PUT /v1/users/{id}`: rename, change role, phone, password, or
/// deactivate. A new password or deactivation signs the person out.
pub async fn update_user(
    State(state): State<AppState>,
    p: Principal,
    Path(id): Path<Uuid>,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    p.require_person()?;
    let req: UpdateUser = parse(&body)?;
    let is_self = p.user_id() == Some(id);
    if is_self && (req.active == Some(false) || req.role.as_deref() == Some("staff")) {
        return Err(AppError::bad_request(
            "you cannot deactivate yourself or remove your own admin role",
        )
        .into());
    }
    let display_name = req.display_name.as_deref().map(clean_name).transpose()?;
    let role = req.role.as_deref().map(org_role).transpose()?;
    let phone = match req.phone {
        Some(v) => Some(clean_phone(v)?),
        None => None,
    };
    if let Some(Some(p)) = &phone {
        check_destination(&state.config.limits, p, "`phone`")?;
    }
    let hash = match req.password {
        Some(pw) => {
            auth::check_password(&pw)?;
            Some(auth::hash_password_async(pw).await?)
        }
        None => None,
    };
    let row: Option<UserRow> = sqlx::query_as(&format!(
        "UPDATE users SET \
           display_name = COALESCE($3, display_name), \
           role = COALESCE($4, role), \
           phone = CASE WHEN $5 THEN $6 ELSE phone END, \
           password_hash = COALESCE($7, password_hash), \
           active = COALESCE($8, active), \
           updated_at = now() \
         WHERE id = $1 AND tenant_id = $2 RETURNING {USER_COLUMNS}"
    ))
    .bind(id)
    .bind(p.tenant.0)
    .bind(display_name)
    .bind(role.map(Role::as_str))
    .bind(phone.is_some())
    .bind(phone.flatten())
    .bind(&hash)
    .bind(req.active)
    .fetch_optional(&state.db)
    .await
    .map_err(AppError::from)?;
    let row = row.ok_or_else(|| AppError::not_found("user not found"))?;
    if hash.is_some() || req.active == Some(false) || role.is_some() {
        // Keep the session that is changing its own password.
        let keep = match (&p.actor, is_self) {
            (auth::Actor::User { session, .. }, true) => Some(*session),
            _ => None,
        };
        auth::end_sessions(&state, id, keep).await?;
    }
    Ok(Json(user_json(row)))
}

/// `DELETE /v1/users/{id}`: remove someone. Their past calls stay.
pub async fn delete_user(
    State(state): State<AppState>,
    p: Principal,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    p.require_person()?;
    if p.user_id() == Some(id) {
        return Err(AppError::bad_request("you cannot delete yourself").into());
    }
    // Only someone in this organisation: checked before their sessions are
    // touched, so an admin elsewhere cannot sign a stranger out.
    let member: Option<(Uuid,)> =
        sqlx::query_as("SELECT id FROM users WHERE id = $1 AND tenant_id = $2")
            .bind(id)
            .bind(p.tenant.0)
            .fetch_optional(&state.db)
            .await
            .map_err(AppError::from)?;
    if member.is_none() {
        return Err(AppError::not_found("user not found").into());
    }
    auth::end_sessions(&state, id, None).await?;
    sqlx::query("DELETE FROM users WHERE id = $1 AND tenant_id = $2")
        .bind(id)
        .bind(p.tenant.0)
        .execute(&state.db)
        .await
        .map_err(AppError::from)?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usernames_and_phones() {
        assert_eq!(clean_username(" Priya.K ").unwrap(), "priya.k");
        assert!(clean_username("ab").is_err());
        assert!(clean_username("-abc").is_err());
        assert!(clean_username("a b c").is_err());
        assert_eq!(
            clean_phone(Some("+91 98765-43210".into())).unwrap(),
            Some("+919876543210".into())
        );
        assert!(clean_phone(Some("98765".into())).is_err());
        assert_eq!(clean_phone(Some(String::new())).unwrap(), None);
    }

    #[test]
    fn phone_can_be_kept_or_cleared() {
        let keep: UpdateUser = serde_json::from_str("{}").unwrap();
        assert!(keep.phone.is_none());
        let clear: UpdateUser = serde_json::from_str(r#"{"phone": null}"#).unwrap();
        assert_eq!(clear.phone, Some(None));
    }
}
