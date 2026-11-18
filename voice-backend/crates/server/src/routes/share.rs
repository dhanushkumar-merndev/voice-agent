//! Recording links for shared lead PDFs.
//!
//! - `POST /v1/calls/{id}/recording-link`: a signed link to the call's audio
//!   that works for the organisation's link lifetime (Settings).
//! - `GET /share/recordings/{token}`: the public download (no sign-in; the
//!   link is the permission). Checked again on every use.
//! - `GET`/`PUT /v1/settings/sharing`: the lifetime, 0-720 hours (0 = off).

use axum::{
    body::Bytes,
    extract::{Path, State},
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use chrono::Utc;
use common::{ids::CallId, AppError};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::{
    error::ApiResult,
    services::{
        auth::Principal,
        ratelimit::Client,
        share::{self, Link, MAX_HOURS},
    },
    state::AppState,
};

/// Tenant, recording key and start time of the linked call.
type CallRow = (uuid::Uuid, Option<String>, chrono::DateTime<Utc>);

async fn link_hours(state: &AppState, tenant: uuid::Uuid) -> Result<i32, AppError> {
    let row: Option<(i32,)> =
        sqlx::query_as("SELECT recording_link_hours FROM tenants WHERE id = $1")
            .bind(tenant)
            .fetch_optional(&state.db)
            .await?;
    Ok(row.map_or(0, |(h,)| h))
}

/// `POST /v1/calls/{id}/recording-link`.
pub async fn create(
    State(state): State<AppState>,
    Path(id): Path<CallId>,
    p: Principal,
) -> ApiResult<Json<Value>> {
    let row: Option<(Option<String>,)> =
        sqlx::query_as("SELECT recording_key FROM calls WHERE id = $1 AND tenant_id = $2")
            .bind(id.0)
            .bind(p.tenant.0)
            .fetch_optional(&state.db)
            .await
            .map_err(AppError::from)?;
    let Some((key,)) = row else {
        return Err(AppError::not_found("call not found").into());
    };
    if key.is_none() {
        return Err(AppError::not_found("this call has no recording").into());
    }
    let hours = link_hours(&state, p.tenant.0).await?;
    if hours <= 0 {
        return Err(AppError::new(
            common::ErrorCode::Conflict,
            "recording links are turned off in Settings",
        )
        .into());
    }
    let issued = Utc::now().timestamp();
    let link = Link {
        call: id,
        issued,
        expires: issued + i64::from(hours) * 3600,
    };
    let token = share::token(state.config.api_key.expose(), &link);
    let url = format!("{}/share/recordings/{token}", state.config.public_base_url);
    tracing::info!(call = %id, hours, "recording link made");
    Ok(Json(json!({
        "url": url,
        "hours": hours,
        "expires_at": chrono::DateTime::from_timestamp(link.expires, 0),
    })))
}

fn page(status: StatusCode, message: &str) -> Response {
    (
        status,
        [
            (header::CONTENT_TYPE, "text/plain; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        message.to_owned(),
    )
        .into_response()
}

/// `GET /share/recordings/{token}`: the MP3, as a download.
pub async fn download(
    State(state): State<AppState>,
    Path(token): Path<String>,
    client: Client,
) -> Response {
    if state.limits.refused(client.ip).is_err()
        || state
            .limits
            .request(&format!("share|{}", client.ip))
            .is_err()
    {
        return page(
            StatusCode::TOO_MANY_REQUESTS,
            "Too many requests. Wait a minute and try again.",
        );
    }
    let Some(link) = share::verify(state.config.api_key.expose(), &token) else {
        state.limits.wrong_key(client.ip);
        return page(StatusCode::NOT_FOUND, "This recording link is not valid.");
    };
    let row: Result<Option<CallRow>, _> =
        sqlx::query_as("SELECT tenant_id, recording_key, created_at FROM calls WHERE id = $1")
            .bind(link.call.0)
            .fetch_optional(&state.db)
            .await;
    let (tenant, key, created) = match row {
        Ok(Some((t, Some(k), c))) => (t, k, c),
        Ok(_) => return page(StatusCode::GONE, "This recording is no longer available."),
        Err(e) => {
            tracing::warn!(error = %e, "recording link lookup failed");
            return page(
                StatusCode::SERVICE_UNAVAILABLE,
                "Please try again in a minute.",
            );
        }
    };
    let hours = match link_hours(&state, tenant).await {
        Ok(h) => h,
        Err(_) => {
            return page(
                StatusCode::SERVICE_UNAVAILABLE,
                "Please try again in a minute.",
            )
        }
    };
    if let Err(why) = share::usable(&link, hours, Utc::now()) {
        return page(StatusCode::GONE, why);
    }
    let audio = match state.storage.get(&key).await {
        Ok(a) => a,
        Err(e) => {
            tracing::warn!(call = %link.call, error = %e, "recording link: storage read failed");
            return page(
                StatusCode::SERVICE_UNAVAILABLE,
                "Please try again in a minute.",
            );
        }
    };
    tracing::info!(call = %link.call, "recording downloaded through a shared link");
    let name = format!(
        "call-recording-{}.mp3",
        created
            .with_timezone(&chrono_tz::Asia::Kolkata)
            .format("%Y-%m-%d-%H%M")
    );
    (
        [
            (header::CONTENT_TYPE, "audio/mpeg".to_owned()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{name}\""),
            ),
            (header::CACHE_CONTROL, "no-store".to_owned()),
            (header::REFERRER_POLICY, "no-referrer".to_owned()),
        ],
        audio,
    )
        .into_response()
}

/// `GET /v1/settings/sharing`.
pub async fn get_settings(State(state): State<AppState>, p: Principal) -> ApiResult<Json<Value>> {
    let hours = link_hours(&state, p.tenant.0).await?;
    Ok(Json(json!({
        "recording_link_hours": hours,
        "max_hours": MAX_HOURS,
        "public_base_url": state.config.public_base_url,
    })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SharingBody {
    recording_link_hours: i32,
}

/// `PUT /v1/settings/sharing` `{recording_link_hours}` (organisation admins).
pub async fn put_settings(
    State(state): State<AppState>,
    p: Principal,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    let req: SharingBody = serde_json::from_slice(&body)
        .map_err(|e| AppError::bad_request(format!("invalid JSON body: {e}")))?;
    if !(0..=MAX_HOURS).contains(&req.recording_link_hours) {
        return Err(AppError::bad_request(format!(
            "`recording_link_hours` must be between 0 (off) and {MAX_HOURS}"
        ))
        .into());
    }
    sqlx::query("UPDATE tenants SET recording_link_hours = $2, updated_at = now() WHERE id = $1")
        .bind(p.tenant.0)
        .bind(req.recording_link_hours)
        .execute(&state.db)
        .await
        .map_err(AppError::from)?;
    get_settings(State(state), p).await
}
