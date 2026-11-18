//! `/v1/admin/providers`: the platform's Sarvam and Plivo keys (platform
//! super admin only; every `/v1/admin` route needs `Perm::Platform`).
//!
//! Values go in and never come out: reads return only whether a key is
//! set, where it comes from, its last four characters and who changed it.

use std::time::Duration;

use axum::{
    body::Bytes,
    extract::{Path, State},
    Json,
};
use common::{secret::Secret, AppError};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::{
    error::ApiResult,
    services::{auth::Principal, secrets, util::check_spend_rate},
    state::AppState,
};

fn parse<T: serde::de::DeserializeOwned>(body: &[u8]) -> Result<T, AppError> {
    serde_json::from_slice(body)
        .map_err(|e| AppError::bad_request(format!("invalid JSON body: {e}")))
}

/// Key status for the settings page.
async fn keys_view(state: &AppState) -> Result<Value, AppError> {
    let saved = secrets::status(&state.db, &state.vault).await?;
    let keys = state.live.keys();
    let env_has = |name: &str| match name {
        "sarvam_api_key" => state.config.sarvam.api_key.is_some(),
        "plivo_auth_id" => state.config.plivo.auth_id.is_some(),
        _ => state.config.plivo.auth_token.is_some(),
    };
    let list: Vec<Value> = secrets::NAMES
        .iter()
        .map(|name| {
            let s = saved.iter().find(|s| s.name == *name);
            json!({
                "name": name,
                "set": keys.sources.contains_key(name),
                "source": keys.sources.get(name),
                "in_env": env_has(name),
                "last4": s.and_then(|s| s.last4.clone()),
                "updated_by": s.and_then(|s| s.updated_by.clone()),
                "updated_at": s.map(|s| s.updated_at),
                "readable": s.is_none_or(|s| s.readable),
            })
        })
        .collect();
    Ok(json!({
        "can_save": state.vault.ready(),
        "fake_mode": state.config.provider_mode == common::config::ProviderMode::Fake,
        "keys": list,
        "sarvam_ready": keys.sarvam.is_some(),
        "plivo_ready": state.plivo().is_some(),
    }))
}

/// `GET /v1/admin/providers`.
pub async fn get(State(state): State<AppState>, _p: Principal) -> ApiResult<Json<Value>> {
    Ok(Json(keys_view(&state).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct KeysBody {
    #[serde(default)]
    sarvam_api_key: Option<String>,
    #[serde(default)]
    plivo_auth_id: Option<String>,
    #[serde(default)]
    plivo_auth_token: Option<String>,
}

/// `PUT /v1/admin/providers/keys`: saves the keys given (others unchanged)
/// and switches to them at once.
pub async fn put_keys(
    State(state): State<AppState>,
    p: Principal,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    let req: KeysBody = parse(&body)?;
    let given: Vec<(&str, String)> = [
        ("sarvam_api_key", req.sarvam_api_key),
        ("plivo_auth_id", req.plivo_auth_id),
        ("plivo_auth_token", req.plivo_auth_token),
    ]
    .into_iter()
    .filter_map(|(n, v)| v.map(|v| (n, v.trim().to_owned())))
    .collect();
    if given.is_empty() {
        return Err(AppError::bad_request("no key given").into());
    }
    // Every value is checked before any is saved.
    for (name, value) in &given {
        secrets::check(name, value)?;
    }
    for (name, value) in &given {
        secrets::save(&state.db, &state.vault, name, value, p.user_id()).await?;
    }
    state.reload_keys().await?;
    Ok(Json(keys_view(&state).await?))
}

/// `DELETE /v1/admin/providers/keys/{name}`: forgets a saved key; the
/// `.env` value applies again if there is one.
pub async fn delete_key(
    State(state): State<AppState>,
    Path(name): Path<String>,
    _p: Principal,
) -> ApiResult<Json<Value>> {
    if !secrets::remove(&state.db, &name).await? {
        return Err(AppError::not_found("that key is not saved").into());
    }
    state.reload_keys().await?;
    Ok(Json(keys_view(&state).await?))
}

/// `POST /v1/admin/providers/keys/from-env`: saves the `.env` keys into
/// the dashboard (encrypted), so they can be deleted from `.env`.
pub async fn keys_from_env(State(state): State<AppState>, p: Principal) -> ApiResult<Json<Value>> {
    let env: [(&str, Option<&str>); 3] = [
        (
            "sarvam_api_key",
            state.config.sarvam.api_key.as_ref().map(Secret::expose),
        ),
        ("plivo_auth_id", state.config.plivo.auth_id.as_deref()),
        (
            "plivo_auth_token",
            state.config.plivo.auth_token.as_ref().map(Secret::expose),
        ),
    ];
    let saved = secrets::status(&state.db, &state.vault).await?;
    let mut moved = Vec::new();
    for (name, value) in env {
        let Some(value) = value.filter(|v| !v.is_empty()) else {
            continue;
        };
        if saved.iter().any(|s| s.name == name) {
            continue;
        }
        secrets::save(&state.db, &state.vault, name, value, p.user_id()).await?;
        moved.push(name);
    }
    state.reload_keys().await?;
    let mut out = keys_view(&state).await?;
    out["moved"] = json!(moved);
    Ok(Json(out))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TestBody {
    provider: String,
    /// Values to try instead of the ones in use (before saving them).
    #[serde(default)]
    sarvam_api_key: Option<String>,
    #[serde(default)]
    plivo_auth_id: Option<String>,
    #[serde(default)]
    plivo_auth_token: Option<String>,
}

/// `POST /v1/admin/providers/test {provider: sarvam|plivo}`: checks a key
/// without spending anything. Sarvam gets a deliberately empty chat
/// request (refused before any model runs, but only after the key is
/// checked); Plivo is asked for the account's details.
pub async fn test(
    State(state): State<AppState>,
    p: Principal,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    let req: TestBody = parse(&body)?;
    check_spend_rate(&state, p.tenant)?;
    let keys = state.live.keys();
    let typed = |v: Option<String>| v.map(|v| v.trim().to_owned()).filter(|v| !v.is_empty());
    match req.provider.as_str() {
        "sarvam" => {
            let key = typed(req.sarvam_api_key)
                .or_else(|| keys.sarvam.as_ref().map(|k| k.expose().to_owned()));
            let Some(key) = key else {
                return Ok(Json(
                    json!({ "ok": false, "message": "No Sarvam key to test" }),
                ));
            };
            Ok(Json(test_sarvam(&state, &key).await))
        }
        "plivo" => {
            let id = typed(req.plivo_auth_id).or(keys.plivo_id.clone());
            let token = typed(req.plivo_auth_token)
                .or_else(|| keys.plivo_token.as_ref().map(|k| k.expose().to_owned()));
            let (Some(id), Some(token)) = (id, token) else {
                return Ok(Json(
                    json!({ "ok": false, "message": "Enter both the Auth ID and the Auth Token" }),
                ));
            };
            Ok(Json(test_plivo(&state, &id, &token).await))
        }
        _ => Err(AppError::bad_request("`provider` must be sarvam or plivo").into()),
    }
}

async fn test_sarvam(state: &AppState, key: &str) -> Value {
    let url = state.config.llm.primary_url();
    let resp = state
        .http
        .post(url)
        .header("api-subscription-key", key)
        .timeout(Duration::from_secs(10))
        // No messages: refused as invalid, so nothing is generated or billed.
        .json(&json!({ "model": state.config.llm.model, "messages": [], "max_tokens": 1 }))
        .send()
        .await;
    let status = match resp {
        Ok(r) => r.status().as_u16(),
        Err(e) => {
            tracing::warn!(error = %e, "Sarvam key test could not connect");
            return json!({ "ok": false, "message": "Could not reach Sarvam. Check the server's internet." });
        }
    };
    let (ok, message) = match status {
        401 | 403 => (false, "Sarvam refused this key".to_owned()),
        402 => (
            true,
            "Key works, but the Sarvam account has no credit left".to_owned(),
        ),
        429 => (
            true,
            "Key works (Sarvam is rate limiting right now)".to_owned(),
        ),
        200..=299 | 400 | 404 | 422 => (true, "Key works".to_owned()),
        s => (
            false,
            format!("Sarvam answered with an error ({s}); try again"),
        ),
    };
    json!({ "ok": ok, "message": message })
}

async fn test_plivo(state: &AppState, id: &str, token: &str) -> Value {
    let client =
        telephony::PlivoClient::new(state.http.clone(), id, token, &state.config.plivo.api_base);
    match tokio::time::timeout(Duration::from_secs(10), client.account()).await {
        Ok(Ok(account)) => {
            let text = |k: &str| account.get(k).and_then(Value::as_str).map(str::to_owned);
            json!({
                "ok": true,
                "message": "Keys work",
                "account": {
                    "name": text("name"),
                    "type": text("account_type"),
                    "credit": text("cash_credits"),
                },
            })
        }
        Ok(Err(telephony::PlivoError::Status {
            status: 401 | 403 | 404,
            ..
        })) => {
            json!({ "ok": false, "message": "Plivo refused this Auth ID and Token" })
        }
        Ok(Err(e)) => {
            tracing::warn!(error = %e, "Plivo key test failed");
            json!({ "ok": false, "message": "Plivo answered with an error; try again" })
        }
        Err(_) => json!({ "ok": false, "message": "Plivo did not answer in time" }),
    }
}
