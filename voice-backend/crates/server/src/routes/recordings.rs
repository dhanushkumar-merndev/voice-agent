//! Recorded lines: upload, list, listen, remove.

use axum::{
    body::Bytes,
    extract::{Path, State},
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use base64::Engine;
use chrono::{DateTime, Utc};
use common::{AppError, ErrorCode};
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::{
    error::ApiResult,
    services::{auth::Principal, recordings},
    state::AppState,
};

#[derive(sqlx::FromRow)]
struct Row {
    id: Uuid,
    text: String,
    duration_ms: i32,
    updated_at: DateTime<Utc>,
}

fn row_json(r: &Row) -> Value {
    json!({ "id": r.id, "text": r.text, "duration_ms": r.duration_ms, "updated_at": r.updated_at })
}

/// `GET /v1/recordings`.
pub async fn list(State(state): State<AppState>, p: Principal) -> ApiResult<Json<Value>> {
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT id, text, duration_ms, updated_at FROM line_recordings WHERE tenant_id = $1 ORDER BY text",
    )
    .bind(p.tenant.0)
    .fetch_all(&state.db)
    .await
    .map_err(AppError::from)?;
    Ok(Json(
        json!({ "recordings": rows.iter().map(row_json).collect::<Vec<_>>() }),
    ))
}

#[derive(Deserialize)]
struct Upload {
    /// The line exactly as it is written where it is used.
    text: String,
    /// A WAV, base64: 8 kHz mono, 16-bit PCM or μ-law.
    audio: String,
}

/// `POST /v1/recordings` `{text, audio}`: adds or replaces the recording of
/// a line.
pub async fn upload(
    State(state): State<AppState>,
    p: Principal,
    body: Bytes,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let req: Upload = serde_json::from_slice(&body)
        .map_err(|e| AppError::bad_request(format!("invalid JSON body: {e}")))?;
    let text = req.text.trim();
    if text.is_empty() || text.chars().count() > 1000 {
        return Err(AppError::bad_request("`text` must be 1 to 1000 characters").into());
    }
    let wav = base64::engine::general_purpose::STANDARD
        .decode(req.audio.trim())
        .map_err(|_| AppError::bad_request("`audio` must be base64"))?;
    let mulaw = recordings::to_mulaw(&wav)?;
    let duration_ms = (mulaw.len() / 8) as i32;
    let key = recordings::text_key(text);
    let (id, created): (Uuid, bool) = sqlx::query_as(
        "INSERT INTO line_recordings (id, tenant_id, text_key, text, audio, duration_ms) \
         VALUES ($1, $2, $3, $4, $5, $6) \
         ON CONFLICT (tenant_id, text_key) DO UPDATE SET text = EXCLUDED.text, \
           audio = EXCLUDED.audio, duration_ms = EXCLUDED.duration_ms, updated_at = now() \
         RETURNING id, (xmax = 0)",
    )
    .bind(Uuid::now_v7())
    .bind(p.tenant.0)
    .bind(&key)
    .bind(text)
    .bind(&mulaw)
    .bind(duration_ms)
    .fetch_one(&state.db)
    .await
    .map_err(AppError::from)?;
    let row = find(&state, &p, id).await?;
    let status = if created {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    state.recordings.forget(p.tenant, text);
    Ok((status, Json(row_json(&row))))
}

async fn find(state: &AppState, p: &Principal, id: Uuid) -> Result<Row, AppError> {
    sqlx::query_as(
        "SELECT id, text, duration_ms, updated_at FROM line_recordings WHERE id = $1 AND tenant_id = $2",
    )
    .bind(id)
    .bind(p.tenant.0)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| AppError::new(ErrorCode::NotFound, "recording not found"))
}

/// `GET /v1/recordings/{id}/audio`: the recording as a WAV.
pub async fn audio(
    State(state): State<AppState>,
    p: Principal,
    Path(id): Path<Uuid>,
) -> ApiResult<Response> {
    find(&state, &p, id).await?;
    let (mulaw,): (Vec<u8>,) = sqlx::query_as("SELECT audio FROM line_recordings WHERE id = $1")
        .bind(id)
        .fetch_one(&state.db)
        .await
        .map_err(AppError::from)?;
    Ok((
        [(header::CONTENT_TYPE, "audio/wav")],
        audio::wav::mulaw_wav(&mulaw),
    )
        .into_response())
}

/// `DELETE /v1/recordings/{id}`: the line is synthesized again.
pub async fn remove(
    State(state): State<AppState>,
    p: Principal,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    let r = find(&state, &p, id).await?;
    sqlx::query("DELETE FROM line_recordings WHERE id = $1")
        .bind(id)
        .execute(&state.db)
        .await
        .map_err(AppError::from)?;
    state.recordings.forget(p.tenant, &r.text);
    Ok(StatusCode::NO_CONTENT)
}
