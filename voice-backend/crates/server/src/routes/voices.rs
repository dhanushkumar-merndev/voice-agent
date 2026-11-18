//! `/v1/voices/preview`: hear a TTS voice before giving it to an agent;
//! `/v1/admin/voices`: the daily voice list sync (platform admin).

use axum::{
    body::Bytes,
    extract::State,
    http::header,
    response::{IntoResponse, Response},
    Json,
};
use serde_json::{json, Value};
use common::{assets::Voice, ids::DEFAULT_TENANT, AppError, ErrorCode};
use serde::Deserialize;

use crate::{
    error::ApiResult,
    services::{auth::Principal, util::check_spend_rate},
    state::AppState,
};

/// Longest custom preview text (a greeting is at most 100 characters).
const MAX_TEXT_CHARS: usize = 200;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PreviewBody {
    /// TTS model (`bulbul:v4-flash`).
    model: String,
    /// Speaker ID from the voice catalog.
    voice: String,
    /// Language to speak (BCP-47).
    language: String,
    /// What to say; left out, the catalog's sample line for the language.
    #[serde(default)]
    text: Option<String>,
}

/// `POST /v1/voices/preview` → `audio/wav`, 8 kHz μ-law: exactly what a
/// caller hears on the phone. The catalog's sample lines are made once for
/// the whole platform and cached; custom text (an agent's greeting) is
/// cached per organisation. Only a cache miss counts against the spend
/// rate limit.
pub async fn preview(
    State(state): State<AppState>,
    p: Principal,
    body: Bytes,
) -> ApiResult<Response> {
    let req: PreviewBody = serde_json::from_slice(&body)
        .map_err(|e| AppError::bad_request(format!("invalid JSON body: {e}")))?;
    let catalog = state.voices.get();
    let model = catalog
        .models
        .get(&req.model)
        .filter(|_| state.assets.pricing.tts.contains_key(&req.model))
        .ok_or_else(|| AppError::bad_request(format!("unknown `model` `{}`", req.model)))?;
    let langs = model.speaker_languages(&req.voice).ok_or_else(|| {
        AppError::bad_request(format!("`{}` is not a {} voice", req.voice, req.model))
    })?;
    if !langs.contains(&req.language) {
        return Err(AppError::bad_request(format!(
            "`{}` does not speak {}",
            req.voice, req.language
        ))
        .into());
    }
    let custom = req
        .text
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty());
    let (tenant, text) = match custom {
        Some(t) => {
            if t.chars().count() > MAX_TEXT_CHARS {
                return Err(AppError::bad_request(format!(
                    "`text` must be at most {MAX_TEXT_CHARS} characters"
                ))
                .into());
            }
            (p.tenant, t.to_owned())
        }
        None => {
            let line = catalog.samples.get(&req.language).ok_or_else(|| {
                AppError::bad_request(format!("no sample line for {}", req.language))
            })?;
            (DEFAULT_TENANT, line.clone())
        }
    };
    let voice = Voice {
        language: req.language,
        model: req.model,
        speaker: req.voice,
        pace: 1.0,
    };
    if !state.lines.has(&voice, &text) {
        check_spend_rate(&state, p.tenant)?;
    }
    let clip = state
        .lines
        .get_or_synthesize(tenant, &voice, &text)
        .await?;
    if clip.is_empty() {
        return Err(AppError::new(ErrorCode::ProviderError, "speech could not be made").into());
    }
    let wav = audio::wav::mulaw_wav(&clip);
    Ok((
        [
            (header::CONTENT_TYPE, "audio/wav"),
            (header::CACHE_CONTROL, "private, max-age=86400"),
        ],
        wav,
    )
        .into_response())
}

/// `GET /v1/admin/voices`: voices offered per model and the last sync.
pub async fn sync_status(State(state): State<AppState>) -> Json<Value> {
    let catalog = state.voices.get();
    Json(json!({
        "enabled": state.config.web.voice_sync,
        "source": state.config.web.voice_sync_url,
        "last_sync": state.voices.last_sync(),
        "models": catalog.models.iter().map(|(name, m)| json!({
            "model": name, "voices": m.speakers.len(), "retired": m.retired,
        })).collect::<Vec<_>>(),
    }))
}

/// `POST /v1/admin/voices`: reads Sarvam's voice list now.
pub async fn sync_now(
    State(state): State<AppState>,
) -> ApiResult<Json<crate::services::voice_sync::SyncReport>> {
    Ok(Json(crate::services::voice_sync::refresh(&state).await?))
}
