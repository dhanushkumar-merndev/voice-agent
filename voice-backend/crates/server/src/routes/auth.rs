//! Sign-in, sign-out and "who am I".

use axum::{body::Bytes, extract::State, http::StatusCode, Json};
use common::AppError;
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::{
    error::ApiResult,
    services::auth::{self, Actor, LoginRequest, Perm, Principal},
    services::billing,
    services::ratelimit::Client,
    state::AppState,
};

fn parse<T: serde::de::DeserializeOwned>(body: &[u8]) -> Result<T, AppError> {
    serde_json::from_slice(body)
        .map_err(|e| AppError::bad_request(format!("invalid JSON body: {e}")))
}

/// `POST /v1/auth/login` (no credentials needed): `{username, password,
/// device?}` → `{token, expires_at, user, org}`.
pub async fn login(
    State(state): State<AppState>,
    client: Client,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    let req: LoginRequest = parse(&body)?;
    Ok(Json(auth::login(&state, req, client.ip).await?))
}

/// `POST /v1/auth/logout`: ends this sign-in.
pub async fn logout(State(state): State<AppState>, p: Principal) -> ApiResult<StatusCode> {
    auth::logout(&state, &p).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `GET /v1/me`: the caller, the organisation the request acts in, and
/// for the platform owner every organisation to switch between.
pub async fn me(State(state): State<AppState>, p: Principal) -> ApiResult<Json<Value>> {
    let user = match p.user_id() {
        Some(id) => {
            let row: (Uuid, String, String, String, Option<String>) = sqlx::query_as(
                "SELECT id, username, display_name, role, phone FROM users WHERE id = $1",
            )
            .bind(id)
            .fetch_one(&state.db)
            .await
            .map_err(AppError::from)?;
            json!({ "id": row.0, "username": row.1, "display_name": row.2, "role": row.3, "phone": row.4 })
        }
        None => Value::Null,
    };
    let scopes = match &p.actor {
        Actor::ApiKey { scopes, .. } => json!(scopes),
        _ => Value::Null,
    };
    let orgs = if p.is_platform() {
        let rows: Vec<(Uuid, String, String, String)> =
            sqlx::query_as("SELECT id, name, slug, status FROM tenants ORDER BY name")
                .fetch_all(&state.db)
                .await
                .map_err(AppError::from)?;
        json!(rows
            .into_iter()
            .map(|(id, name, slug, status)| json!({ "id": id, "name": name, "slug": slug, "status": status }))
            .collect::<Vec<_>>())
    } else {
        Value::Null
    };
    // Admins see the wallet; everyone learns when calls are blocked for money.
    let acct = billing::account(&state.db, p.tenant).await?;
    let billing = if p.can(Perm::Manage) {
        acct.json()
    } else {
        json!({ "mode": acct.mode, "low": acct.low(), "blocked": acct.blocked(billing::Kind::Ai) })
    };
    Ok(Json(json!({
        "billing": billing,
        "role": p.role(),
        "platform": p.is_platform(),
        "user": user,
        "scopes": scopes,
        "org": auth::org_json(&state.db, p.tenant).await?,
        "orgs": orgs,
        // Where API keys and the MCP server are used from.
        "api_base_url": state.config.public_base_url,
    })))
}

/// `PUT /v1/me/password` body.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MyPhone {
    phone: Option<String>,
}

/// `PUT /v1/me/phone`: your own mobile number, the phone rung when you
/// accept a call or press Call. `null` or "" removes it.
pub async fn set_phone(
    State(state): State<AppState>,
    p: Principal,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    let Some(id) = p.user_id() else {
        return Err(AppError::bad_request("only a signed-in person has a mobile number").into());
    };
    let req: MyPhone = parse(&body)?;
    let phone = crate::routes::users::clean_phone(req.phone)?;
    if let Some(ph) = &phone {
        crate::services::util::check_destination(&state.config.limits, ph, "`phone`")?;
    }
    sqlx::query("UPDATE users SET phone = $2, updated_at = now() WHERE id = $1")
        .bind(id)
        .bind(&phone)
        .execute(&state.db)
        .await
        .map_err(AppError::from)?;
    Ok(Json(json!({ "phone": phone })))
}

#[derive(Deserialize)]
struct ChangePassword {
    current_password: String,
    new_password: String,
}

/// `PUT /v1/me/password`: change your own password. Other sign-ins of the
/// same person are ended; this one stays.
pub async fn change_password(
    State(state): State<AppState>,
    p: Principal,
    body: Bytes,
) -> ApiResult<StatusCode> {
    let Actor::User { id, session, .. } = p.actor else {
        return Err(AppError::bad_request("only a signed-in person has a password").into());
    };
    let req: ChangePassword = parse(&body)?;
    auth::check_password(&req.new_password)?;
    // An open session must not be a way to guess the password.
    state.limits.password_try(id)?;
    let (hash,): (String,) = sqlx::query_as("SELECT password_hash FROM users WHERE id = $1")
        .bind(id)
        .fetch_one(&state.db)
        .await
        .map_err(AppError::from)?;
    let current = req.current_password;
    let ok = tokio::task::spawn_blocking(move || auth::verify_password(&current, &hash))
        .await
        .map_err(|e| AppError::Internal(e.to_string()))?;
    if !ok {
        return Err(AppError::bad_request("the current password is wrong").into());
    }
    let new_hash = auth::hash_password_async(req.new_password).await?;
    sqlx::query("UPDATE users SET password_hash = $2, updated_at = now() WHERE id = $1")
        .bind(id)
        .bind(new_hash)
        .execute(&state.db)
        .await
        .map_err(AppError::from)?;
    auth::end_sessions(&state, id, Some(session)).await?;
    Ok(StatusCode::NO_CONTENT)
}
