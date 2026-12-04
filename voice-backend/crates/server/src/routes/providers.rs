//! `/v1/admin/providers`: the platform's Sarvam and Plivo keys (platform
//! super admin only; every `/v1/admin` route needs `Perm::Platform`).
//!
//! Values go in and never come out: reads return only whether a key is
//! set, where it comes from, its last four characters and who changed it.

use std::time::Duration;

use axum::{
    body::Bytes,
    extract::{Path, Query, State},
    Json,
};
use common::{secret::Secret, AppError};
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::{
    error::ApiResult,
    services::{
        auth::Principal,
        billing::{self, Rates},
        catalog::{self, Catalog, Kind, Parts, Range},
        secrets,
        util::check_spend_rate,
    },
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
        "mirai_api_key" => state.config.mirai.api_key.is_some(),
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

/// Prices, models and defaults for the settings page.
async fn catalog_view(state: &AppState) -> Result<Value, AppError> {
    let c = state.catalog();
    let mut used_by: std::collections::BTreeMap<String, Vec<String>> = Default::default();
    for (kind, model, agent) in catalog::models_in_use(&state.db).await? {
        used_by
            .entry(format!("{}:{model}", kind_str(kind)))
            .or_default()
            .push(agent);
    }
    let t = &c.pricing.telephony;
    Ok(json!({
        "models": c.models.iter().map(|m| c.model_json(m)).collect::<Vec<_>>(),
        "defaults": c.defaults,
        "used_by": used_by,
        "rates": {
            "usd_to_inr": t.usd_to_inr,
            "plivo_usd_per_min": c.plivo_usd_per_min,
            "number_rental_inr_per_month": t.number_rental_inr_per_month,
            "gst_percent": t.gst_percent,
            "stt_inr_per_minute": c.pricing.stt.inr_per_minute,
        },
        "settings": c.settings,
    }))
}

fn kind_str(k: Kind) -> &'static str {
    match k {
        Kind::Stt => "stt",
        Kind::Llm => "llm",
        Kind::Tts => "tts",
    }
}

/// `GET /v1/admin/providers`: keys, then prices and models.
pub async fn get(State(state): State<AppState>, _p: Principal) -> ApiResult<Json<Value>> {
    let mut out = keys_view(&state).await?;
    out["catalog"] = catalog_view(&state).await?;
    Ok(Json(out))
}

/// `PUT /v1/admin/providers/settings`: the whole set of price and model
/// changes (what `GET` returned as `catalog.settings`, edited). Applies to
/// calls that start from now on.
pub async fn put_settings(
    State(state): State<AppState>,
    p: Principal,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    let mut settings: catalog::Settings = parse(&body)?;
    settings.updated_by = match p.user_id() {
        Some(id) => sqlx::query_scalar("SELECT username FROM users WHERE id = $1")
            .bind(id)
            .fetch_optional(&state.db)
            .await
            .map_err(AppError::from)?,
        None => None,
    };
    let in_use = catalog::models_in_use(&state.db).await?;
    let built = catalog::validate(&state.assets.pricing, &state.config, &settings, &in_use)?;
    catalog::save(&state.db, &settings).await?;
    state.live.set_catalog(built);
    tracing::info!(by = ?settings.updated_by, "provider prices and models changed");
    Ok(Json(json!({ "catalog": catalog_view(&state).await? })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
/// Minutes and models for an estimate.
pub struct EstimateQuery {
    #[serde(default)]
    mins: Option<f64>,
    #[serde(default)]
    stt: Option<String>,
    #[serde(default)]
    llm: Option<String>,
    #[serde(default)]
    tts: Option<String>,
    /// Organisation estimate: use this agent's models.
    #[serde(default)]
    agent_id: Option<Uuid>,
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

/// One end of an estimate: parts, fee and GST for `mins` minutes.
fn side(parts: Parts, mins: f64, rates: &Rates) -> Value {
    let p = parts.times(mins);
    let cost = p.total();
    let fee = rates.ai_per_min * mins;
    let gst = (cost + fee) * rates.gst_percent / 100.0;
    json!({
        "stt": round2(p.stt),
        "llm": round2(p.llm),
        "tts": round2(p.tts),
        "phone": round2(p.phone),
        "cost": round2(cost),
        "fee": round2(fee),
        "gst": round2(gst),
        "total": round2(cost + fee + gst),
    })
}

fn estimate_json(c: &Catalog, range: &Range, mins: f64, models: [&str; 3], rates: &Rates) -> Value {
    let label = |kind: Kind, id: &str| c.model(kind, id).map_or(id.to_owned(), |m| m.label.clone());
    json!({
        "mins": mins,
        "models": {
            "stt": { "id": models[0], "label": label(Kind::Stt, models[0]) },
            "llm": { "id": models[1], "label": label(Kind::Llm, models[1]) },
            "tts": { "id": models[2], "label": label(Kind::Tts, models[2]) },
        },
        "source": if range.from_calls > 0 { "calls" } else { "typical" },
        "from_calls": range.from_calls,
        "low": side(range.low, mins, rates),
        "high": side(range.high, mins, rates),
        "per_min": {
            "low": side(range.low, 1.0, rates),
            "high": side(range.high, 1.0, rates),
        },
        "fee_per_min": rates.ai_per_min,
        "gst_percent": rates.gst_percent,
    })
}

fn minutes(q: &EstimateQuery) -> Result<f64, AppError> {
    let mins = q.mins.unwrap_or(30.0);
    if !(mins > 0.0 && mins <= 600.0) {
        return Err(AppError::bad_request("`mins` must be between 1 and 600"));
    }
    Ok(mins)
}

/// `GET /v1/admin/providers/estimate?mins=&stt=&llm=&tts=`: what a call of
/// `mins` minutes costs with these models (defaults when left out), low
/// and high, at the platform's default fee.
pub async fn estimate(
    State(state): State<AppState>,
    _p: Principal,
    Query(q): Query<EstimateQuery>,
) -> ApiResult<Json<Value>> {
    let mins = minutes(&q)?;
    let c = state.catalog();
    let d = &c.defaults;
    let stt = q.stt.as_deref().unwrap_or(&d.stt);
    let llm = q.llm.as_deref().unwrap_or(&d.llm);
    let tts = q.tts.as_deref().unwrap_or(&d.tts);
    for (kind, id) in [(Kind::Stt, stt), (Kind::Llm, llm), (Kind::Tts, tts)] {
        if c.model(kind, id).is_none() {
            return Err(AppError::bad_request(format!("unknown model `{id}`")).into());
        }
    }
    let samples = catalog::recent_usage(&state.db).await?;
    let range = c.range(&samples, stt, llm, tts);
    let rates = billing::default_rates(&state.db).await?;
    Ok(Json(estimate_json(
        &c,
        &range,
        mins,
        [stt, llm, tts],
        &rates,
    )))
}

/// `GET /v1/estimate?mins=&agent_id=&stt=&llm=&tts=`: the same for the
/// organisation, at its own rates. Models: those given, else the agent's,
/// else the platform defaults; each must be one agents may use.
pub async fn org_estimate(
    State(state): State<AppState>,
    p: Principal,
    Query(q): Query<EstimateQuery>,
) -> ApiResult<Json<Value>> {
    let mins = minutes(&q)?;
    let c = state.catalog();
    let agent: Option<(Option<String>, Option<String>, Option<String>)> = match q.agent_id {
        Some(id) => Some(
            sqlx::query_as(
                "SELECT stt_model, llm_model, tts_model FROM agents WHERE id = $1 AND tenant_id = $2",
            )
            .bind(id)
            .bind(p.tenant.0)
            .fetch_optional(&state.db)
            .await
            .map_err(AppError::from)?
            .ok_or_else(|| AppError::not_found("agent not found"))?,
        ),
        None => None,
    };
    let (a_stt, a_llm, a_tts) = agent.unwrap_or_default();
    let d = &c.defaults;
    let stt = q.stt.or(a_stt).unwrap_or_else(|| d.stt.clone());
    let llm = q.llm.or(a_llm).unwrap_or_else(|| d.llm.clone());
    let tts = q.tts.or(a_tts).unwrap_or_else(|| d.tts.clone());
    c.check(Kind::Stt, Some(&stt))?;
    c.check(Kind::Llm, Some(&llm))?;
    c.check(Kind::Tts, Some(&tts))?;
    let samples = catalog::recent_usage(&state.db).await?;
    let range = c.range(&samples, &stt, &llm, &tts);
    let rates = billing::account(&state.db, p.tenant).await?.rates;
    Ok(Json(estimate_json(
        &c,
        &range,
        mins,
        [&stt, &llm, &tts],
        &rates,
    )))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct KeysBody {
    #[serde(default)]
    sarvam_api_key: Option<String>,
    #[serde(default)]
    mirai_api_key: Option<String>,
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
        ("mirai_api_key", req.mirai_api_key),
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
    let env: [(&str, Option<&str>); 4] = [
        (
            "sarvam_api_key",
            state.config.sarvam.api_key.as_ref().map(Secret::expose),
        ),
        (
            "mirai_api_key",
            state.config.mirai.api_key.as_ref().map(Secret::expose),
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
    mirai_api_key: Option<String>,
    #[serde(default)]
    plivo_auth_id: Option<String>,
    #[serde(default)]
    plivo_auth_token: Option<String>,
}

/// `POST /v1/admin/providers/test {provider: sarvam|mirai|plivo}`: checks a key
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
        "mirai" => {
            let key = typed(req.mirai_api_key)
                .or_else(|| keys.mirai.as_ref().map(|k| k.expose().to_owned()));
            let Some(key) = key else {
                return Ok(Json(
                    json!({ "ok": false, "message": "No Mirai key to test" }),
                ));
            };
            Ok(Json(test_mirai(&state, &key).await))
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
        _ => Err(AppError::bad_request("`provider` must be sarvam, mirai or plivo").into()),
    }
}

/// Lists the voices, which needs a valid key and costs nothing.
async fn test_mirai(state: &AppState, key: &str) -> Value {
    let resp = state
        .http
        .get(format!("{}/v2/voices", state.config.mirai.base_url))
        .bearer_auth(key)
        .timeout(Duration::from_secs(10))
        .send()
        .await;
    match resp {
        Ok(r) if r.status().is_success() => json!({ "ok": true, "message": "Mirai key works" }),
        Ok(r) if r.status().as_u16() == 401 || r.status().as_u16() == 403 => {
            json!({ "ok": false, "message": "Mirai refused this key" })
        }
        Ok(r) => json!({ "ok": false, "message": format!("Mirai answered {}", r.status()) }),
        Err(e) => json!({ "ok": false, "message": format!("Could not reach Mirai: {e}") }),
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
