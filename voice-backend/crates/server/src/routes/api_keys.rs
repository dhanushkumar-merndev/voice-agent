//! Organisation API keys (for the REST API and the MCP server).

use axum::{
    body::Bytes,
    extract::{Path, State},
    http::StatusCode,
    Json,
};
use chrono::{DateTime, Utc};
use common::AppError;
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::{
    error::ApiResult,
    services::{
        auth::{self, Principal, API_KEY_PREFIX, SCOPE_SETS},
        util::sha256_hex,
    },
    state::AppState,
};

type KeyRow = (
    Uuid,
    String,
    String,
    Vec<String>,
    DateTime<Utc>,
    Option<DateTime<Utc>>,
    Option<DateTime<Utc>>,
);

const KEY_COLUMNS: &str = "id, name, prefix, scopes, created_at, last_used_at, revoked_at";

fn key_json(r: KeyRow) -> Value {
    json!({
        "id": r.0,
        "name": r.1,
        "prefix": r.2,
        "scopes": r.3,
        "created_at": r.4,
        "last_used_at": r.5,
        "revoked_at": r.6,
    })
}

/// `GET /v1/api-keys`: the organisation's keys (never the secret itself).
pub async fn list_keys(State(state): State<AppState>, p: Principal) -> ApiResult<Json<Value>> {
    let rows: Vec<KeyRow> = sqlx::query_as(&format!(
        "SELECT {KEY_COLUMNS} FROM api_keys WHERE tenant_id = $1 ORDER BY created_at DESC"
    ))
    .bind(p.tenant.0)
    .fetch_all(&state.db)
    .await
    .map_err(AppError::from)?;
    Ok(Json(
        json!({ "keys": rows.into_iter().map(key_json).collect::<Vec<_>>() }),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateKey {
    name: String,
    scopes: Vec<String>,
}

/// `POST /v1/api-keys` `{name, scopes}`: the response carries the key
/// once; only its hash is kept.
pub async fn create_key(
    State(state): State<AppState>,
    p: Principal,
    body: Bytes,
) -> ApiResult<(StatusCode, Json<Value>)> {
    p.require_person()?;
    let req: CreateKey = serde_json::from_slice(&body)
        .map_err(|e| AppError::bad_request(format!("invalid JSON body: {e}")))?;
    let name = req.name.trim();
    if name.is_empty() || name.chars().count() > 100 {
        return Err(AppError::bad_request("`name` must be 1-100 characters").into());
    }
    let mut scopes = req.scopes;
    scopes.sort_by_key(|s| match s.as_str() {
        "read" => 0,
        "call" => 1,
        _ => 2,
    });
    scopes.dedup();
    if !SCOPE_SETS
        .iter()
        .any(|set| set.len() == scopes.len() && set.iter().zip(&scopes).all(|(a, b)| a == b))
    {
        return Err(AppError::bad_request(
            "`scopes` must be [\"read\"], [\"read\",\"call\"] or [\"read\",\"call\",\"manage\"]",
        )
        .into());
    }
    let secret = auth::new_secret(API_KEY_PREFIX);
    let prefix: String = secret.chars().take(API_KEY_PREFIX.len() + 6).collect();
    let row: KeyRow = sqlx::query_as(&format!(
        "INSERT INTO api_keys (id, tenant_id, name, prefix, key_hash, scopes, created_by) \
         VALUES ($1, $2, $3, $4, $5, $6, $7) RETURNING {KEY_COLUMNS}"
    ))
    .bind(Uuid::now_v7())
    .bind(p.tenant.0)
    .bind(name)
    .bind(&prefix)
    .bind(sha256_hex(secret.as_bytes()))
    .bind(&scopes)
    .bind(p.user_id())
    .fetch_one(&state.db)
    .await
    .map_err(AppError::from)?;
    let mut out = key_json(row);
    out["key"] = json!(secret);
    Ok((StatusCode::CREATED, Json(out)))
}

/// `DELETE /v1/api-keys/{id}`: revoke a key at once.
pub async fn revoke_key(
    State(state): State<AppState>,
    p: Principal,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    p.require_person()?;
    let hash: Option<(String,)> = sqlx::query_as(
        "UPDATE api_keys SET revoked_at = COALESCE(revoked_at, now()) \
         WHERE id = $1 AND tenant_id = $2 RETURNING key_hash",
    )
    .bind(id)
    .bind(p.tenant.0)
    .fetch_optional(&state.db)
    .await
    .map_err(AppError::from)?;
    let (hash,) = hash.ok_or_else(|| AppError::not_found("API key not found"))?;
    state.auth.forget(&hash);
    Ok(StatusCode::NO_CONTENT)
}
