//! Call lifecycle: create → dial → (ring: prewarm) → answer → media stream → finalize.

use std::{
    sync::{atomic::Ordering, Arc},
    time::{Duration, Instant},
};

use async_trait::async_trait;
use audio::frame::Framer;
use axum::extract::ws::{Message, WebSocket};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use common::{
    ids::{AgentId, CallId, KbId, TenantId, DEFAULT_TENANT},
    mask::mask_phone,
    AppError, ErrorCode,
};
use futures_util::{SinkExt, StreamExt};
use pipeline::{CallControl, CallParams, Deps, MediaIn, MediaOut, Prewarmed, ToolBackend};
use providers::stt::SttOptions;
use serde::Deserialize;
use telephony::{
    client::MakeCall,
    stream::{Inbound, Outbound},
};
use tokio::sync::{mpsc, watch};

use super::{
    agents::LeadField,
    booking::{BookOutcome, Booking},
    crm::CrmRef,
    postcall,
    registry::CallPlan,
    registry::CallSlot,
    util::{check_call_hours, check_destination, is_e164, is_language, stream_token},
};
use crate::state::AppState;

/// Plivo's ring time when the request does not set one.
const DEFAULT_RING_TIMEOUT_SECS: u32 = 45;

/// `POST /v1/calls` body.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateCall {
    /// Destination, E.164.
    pub to: String,
    /// Lead's name.
    pub lead_name: String,
    /// Agent to use (`/v1/agents`): its prompt, fields to collect,
    /// knowledge base and defaults. Fields set in this request win.
    #[serde(default)]
    pub agent_id: Option<AgentId>,
    /// Persona name (`prompts/personas/<name>.txt`): who the agent is and
    /// what the call is for.
    #[serde(default)]
    pub persona: Option<String>,
    /// Extra per-call instructions, added after the persona. Required when
    /// no persona is given.
    #[serde(default)]
    pub system_prompt: String,
    /// Knowledge base to search.
    #[serde(default)]
    pub knowledge_base_id: Option<KbId>,
    /// `auto` or BCP-47.
    #[serde(default)]
    pub language: Option<String>,
    /// TTS speaker override.
    #[serde(default)]
    pub voice: Option<String>,
    /// Live LLM for this call (a model in `config/pricing.toml`, e.g. `gemma4`).
    #[serde(default)]
    pub llm_model: Option<String>,
    /// TTS model override (a model in `config/pricing.toml`, e.g. `bulbul:v3`).
    /// Needs `voice`, since speaker names differ between models.
    #[serde(default)]
    pub tts_model: Option<String>,
    /// Short greeting after the fixed disclosure line (at most 100
    /// characters). The disclosure itself cannot be changed per call.
    #[serde(default)]
    pub greeting: Option<String>,
    /// Call length cap.
    #[serde(default)]
    pub max_duration_secs: Option<u32>,
    /// Lets the agent check and book appointments (`config/booking.toml`).
    /// Defaults to the agent's setting, else off.
    #[serde(default)]
    pub booking: Option<bool>,
    /// The CRM call this one reports to (`services::crm`).
    #[serde(default)]
    pub crm: Option<CrmRef>,
    /// Details to read from the transcript after the call, on top of the
    /// agent's fields. Unlike those, they add nothing to the prompt: the
    /// caller's own instructions say what to ask.
    #[serde(default)]
    pub extract_fields: Option<Vec<LeadField>>,
    /// Language to open in when `language` is `auto`; the call still follows
    /// the customer if they switch.
    #[serde(default)]
    pub initial_language: Option<String>,
    /// Caller ID, E.164. Must be a number on the Plivo account. Defaults to
    /// `PLIVO_FROM_NUMBER`.
    #[serde(default)]
    pub from: Option<String>,
    /// Seconds to ring before giving up.
    #[serde(default)]
    pub ring_timeout_secs: Option<u32>,
}

/// Validates the request, prepares greeting audio and knowledge, stores
/// the call and registers it. Simulated calls skip Plivo and call hours.
pub async fn create(
    state: &AppState,
    tenant: TenantId,
    created_by: Option<uuid::Uuid>,
    mut req: CreateCall,
    simulated: bool,
) -> Result<Arc<CallSlot>, AppError> {
    if state.lifecycle.is_draining() {
        return Err(AppError::new(
            ErrorCode::Unavailable,
            "server is shutting down",
        ));
    }
    let org = super::auth::org_info(state, tenant).await?;
    if !org.has("ai") {
        return Err(AppError::new(
            ErrorCode::Forbidden,
            "AI calling is not enabled for this organisation",
        ));
    }
    check_concurrency(state, tenant, org.max_concurrent_calls)?;
    if !simulated && !is_e164(&req.to) {
        return Err(AppError::bad_request(
            "`to` must be an E.164 number like +919876543210",
        ));
    }
    if !simulated {
        check_destination(&state.config.limits, &req.to, "`to`")?;
    }
    let ring_timeout = req.ring_timeout_secs.unwrap_or(DEFAULT_RING_TIMEOUT_SECS);
    if !(10..=120).contains(&ring_timeout) {
        return Err(AppError::bad_request(
            "`ring_timeout_secs` must be between 10 and 120",
        ));
    }
    // Money before the slow work (greeting audio, knowledge search). What
    // the call may cost is held until it ends; the guard frees it on every
    // early return below.
    let call_id = CallId::new();
    let want = planned_secs(state, tenant, &req).await;
    let cap =
        super::billing::can_start_call(state, tenant, super::billing::Kind::Ai, call_id, want)
            .await?;
    let hold = state.calls.hold_guard(call_id);
    // The caller ID is always one of the organisation's own numbers. Without
    // Plivo the request is refused further down, after it is validated.
    let from = if simulated || state.plivo().is_none() {
        None
    } else {
        Some(caller_id(state, tenant, req.from.as_deref()).await?)
    };
    let ai = prepare_ai(
        state,
        tenant,
        call_id,
        &mut req,
        cap,
        Purpose::Dial { simulated },
    )
    .await?;
    let max_duration = ai.max_duration;
    sqlx::query(
        "INSERT INTO calls (id, tenant_id, to_number, lead_name, system_prompt, kb_id, language, voice, greeting, max_duration_secs, status, agent_id, collect_fields, cost_inr, cost_breakdown, crm_call_id, crm_context_token, created_by, business_number) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, 'queued', $11, $12, $13, jsonb_build_object('tts_greeting', $13::float8), $14, $15, $16, $17)",
    )
    .bind(call_id.0)
    .bind(tenant.0)
    .bind(&req.to)
    .bind(req.lead_name.trim())
    .bind(&ai.system_prompt)
    .bind(ai.kb_id.map(|k| k.0))
    .bind(&ai.language)
    .bind(&req.voice)
    .bind(&ai.greeting_text)
    .bind(max_duration as i32)
    .bind(ai.agent_id)
    .bind(sqlx::types::Json(&ai.fields))
    .bind(ai.greeting_tts_inr)
    .bind(req.crm.as_ref().map(|c| c.call_id))
    .bind(req.crm.as_ref().map(|c| c.context_token.as_str()))
    .bind(created_by)
    .bind(&from)
    .execute(&state.db)
    .await?;

    let mut slot = CallSlot::new(
        call_id,
        tenant,
        CallPlan::Ai(Box::new(ai.params)),
        max_duration,
        simulated,
    );
    slot.kb_id = ai.kb_id;
    slot.booking = ai.booking;
    let slot = Arc::new(slot);
    state.calls.insert(slot.clone());
    hold.keep();

    if !simulated {
        if let Err(e) = dial(state, &slot, &req.to, from.as_deref(), ring_timeout).await {
            state.calls.remove(call_id);
            // Plivo's own words when it refused; else ours.
            super::util::note_call_error(&state.db, call_id, &e.public_message()).await;
            sqlx::query("UPDATE calls SET status = 'failed', end_reason = $2, ended_at = now() WHERE id = $1")
                .bind(call_id.0)
                .bind("dial_failed")
                .execute(&state.db)
                .await?;
            return Err(e);
        }
    }
    Ok(slot)
}

/// The longest a call is meant to last, known before it is prepared: the
/// request's limit, else the agent's, else the default. Used to size the
/// money held for the call.
pub(crate) async fn planned_secs(state: &AppState, tenant: TenantId, req: &CreateCall) -> u32 {
    let from_agent = match (req.max_duration_secs, req.agent_id) {
        (None, Some(id)) => super::agents::get(state, tenant, id)
            .await
            .ok()
            .and_then(|a| a.max_duration_secs)
            .and_then(|d| u32::try_from(d).ok()),
        _ => None,
    };
    req.max_duration_secs
        .or(from_agent)
        .unwrap_or(state.config.pipeline.default_max_duration_secs)
        .clamp(10, 3600)
}

/// Why an AI agent is being prepared.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Purpose {
    /// An outbound call (`simulated`: no Plivo leg).
    Dial { simulated: bool },
    /// An inbound call handed to the agent: no lead name, inbound greeting.
    Inbound,
}

/// An AI agent ready to talk: pipeline parameters plus what is stored on
/// the call row.
pub(crate) struct AiCall {
    pub params: CallParams,
    pub kb_id: Option<KbId>,
    pub booking: bool,
    pub system_prompt: String,
    pub language: String,
    pub greeting_text: String,
    pub max_duration: u32,
    pub fields: Vec<LeadField>,
    pub agent_id: Option<uuid::Uuid>,
    pub greeting_tts_inr: f64,
}

/// Validates the request and prepares everything the AI agent needs:
/// prompt, voice, greeting audio and knowledge. Shared by outbound calls
/// and inbound calls handed to an agent. `cap` limits the duration (money
/// left); inbound calls have no lead name yet.
pub(crate) async fn prepare_ai(
    state: &AppState,
    tenant: TenantId,
    call_id: CallId,
    req: &mut CreateCall,
    cap: Option<u32>,
    purpose: Purpose,
) -> Result<AiCall, AppError> {
    let cfg = &state.config;
    let inbound = purpose == Purpose::Inbound;
    if !inbound && (req.lead_name.trim().is_empty() || req.lead_name.chars().count() > 100) {
        return Err(AppError::bad_request(
            "`lead_name` must be 1-100 characters",
        ));
    }
    let agent = match req.agent_id {
        Some(id) => Some(super::agents::get(state, tenant, id).await?),
        None => None,
    };
    if let Some(a) = &agent {
        if req.persona.is_some() {
            return Err(AppError::bad_request(
                "give `agent_id` or `persona`, not both",
            ));
        }
        req.knowledge_base_id = req.knowledge_base_id.or(a.kb_id.map(KbId));
        // An agent's own greeting is for calls it places.
        if !inbound {
            req.greeting = req.greeting.take().or_else(|| a.greeting.clone());
        }
        req.language = req.language.take().or_else(|| Some(a.language.clone()));
        req.voice = req.voice.take().or_else(|| a.voice.clone());
        req.booking = req.booking.or(Some(a.booking));
        req.max_duration_secs = req
            .max_duration_secs
            .or(a.max_duration_secs.and_then(|d| u32::try_from(d).ok()));
    }
    let booking = req.booking.unwrap_or(false);
    let mut fields = agent.as_ref().map(|a| a.fields.clone()).unwrap_or_default();
    // Built-in personas and the CRM link belong to the platform's own
    // organisation; every other organisation uses its agents.
    if tenant != DEFAULT_TENANT {
        if req.persona.is_some() {
            return Err(AppError::bad_request(
                "`persona` is not available to this organisation; use an `agent_id`",
            ));
        }
        if req.crm.is_some() {
            return Err(AppError::bad_request(
                "`crm` is not available to this organisation",
            ));
        }
        // Organisations pay one rate per AI minute, whatever the model costs.
        if req.llm_model.is_some() || req.tts_model.is_some() {
            return Err(AppError::bad_request(
                "`llm_model` and `tts_model` cannot be chosen by this organisation",
            ));
        }
        if booking {
            return Err(AppError::bad_request(
                "appointment booking is not available to this organisation",
            ));
        }
    }
    // The agent's chosen voice comes with its model, for every organisation
    // (the model the voice belongs to is not a free choice of model).
    if let Some(a) = &agent {
        if req.tts_model.is_none() && req.voice.is_some() && req.voice == a.voice {
            req.tts_model = a.tts_model.clone();
        }
    }
    if let Some(link) = &req.crm {
        link.validate()?;
    }
    if req.from.as_deref().is_some_and(|from| !is_e164(from)) {
        return Err(AppError::bad_request(
            "`from` must be an E.164 number like +918012345678",
        ));
    }
    if req
        .initial_language
        .as_deref()
        .is_some_and(|l| l == "auto" || !is_language(l))
    {
        return Err(AppError::bad_request(
            "`initial_language` must be a BCP-47 code like hi-IN",
        ));
    }
    if req.system_prompt.len() > 20_000 {
        return Err(AppError::bad_request(
            "`system_prompt` must be at most 20000 bytes",
        ));
    }
    let persona = match req.persona.as_deref().map(str::trim) {
        Some(name) => Some(state.assets.personas.get(name).ok_or_else(|| {
            let mut known: Vec<&str> = state.assets.personas.keys().map(String::as_str).collect();
            known.sort_unstable();
            AppError::bad_request(format!(
                "unknown `persona` `{name}`; available: {}",
                known.join(", ")
            ))
        })?),
        None => None,
    };
    if persona.is_none() && agent.is_none() && req.system_prompt.trim().is_empty() {
        return Err(AppError::bad_request(
            "give an `agent_id`, a `persona` or a `system_prompt`",
        ));
    }
    let pricing = state.pricing();
    if let Some(model) = &req.llm_model {
        if !pricing.llm.contains_key(model) {
            let mut known: Vec<&str> = pricing.llm.keys().map(String::as_str).collect();
            known.sort_unstable();
            return Err(AppError::bad_request(format!(
                "unknown `llm_model` `{model}`; available: {}",
                known.join(", ")
            )));
        }
    }
    if let Some(model) = &req.tts_model {
        if !pricing.tts.contains_key(model) {
            let mut known: Vec<&str> = pricing.tts.keys().map(String::as_str).collect();
            known.sort_unstable();
            return Err(AppError::bad_request(format!(
                "unknown `tts_model` `{model}`; available: {}",
                known.join(", ")
            )));
        }
        if req.voice.as_deref().is_none_or(|v| v.trim().is_empty()) {
            return Err(AppError::bad_request(
                "`tts_model` needs `voice` (speaker names differ between models)",
            ));
        }
    }
    if let Some(g) = &req.greeting {
        check_greeting(g)?;
    }
    if booking && state.booking.is_none() {
        return Err(AppError::bad_request(
            "`booking` needs a valid config/booking.toml",
        ));
    }
    // The persona or agent, this call's extra instructions, the details
    // the agent should collect, then lessons from past calls (train.md).
    let collect = super::agents::collect_prompt(&fields);
    if let Some(mut extra) = req.extract_fields.take() {
        super::agents::clean_fields(&mut extra)?;
        fields.extend(extra);
        // Agent fields and these share one extraction schema.
        let mut seen = std::collections::HashSet::new();
        if !fields.iter().all(|f| seen.insert(f.key.as_str())) {
            return Err(AppError::bad_request(
                "`extract_fields` repeats a key the agent already collects",
            ));
        }
    }
    let training = super::training::training_prompt(
        &state.assets.train,
        agent.as_ref().map_or("", |a| a.training_notes.as_str()),
    );
    let inbound_note = if inbound {
        "This person phoned the business; you did not call them. You do not know their name yet: \
         ask for it when it helps."
    } else {
        ""
    };
    let system_prompt = [
        Some(inbound_note),
        persona.map(String::as_str),
        agent.as_ref().map(|a| a.prompt.as_str()),
        Some(req.system_prompt.trim()),
        Some(collect.as_str()),
        Some(training.as_str()),
    ]
    .into_iter()
    .flatten()
    .filter(|p| !p.is_empty())
    .collect::<Vec<_>>()
    .join("\n\n");
    if req
        .greeting
        .as_ref()
        .is_some_and(|g| g.chars().count() > 500)
    {
        return Err(AppError::bad_request(
            "`greeting` must be at most 500 characters",
        ));
    }
    let language = req
        .language
        .clone()
        .unwrap_or_else(|| cfg.pipeline.default_language.clone());
    if !is_language(&language) {
        return Err(AppError::bad_request(
            "`language` must be `auto` or a BCP-47 code like hi-IN",
        ));
    }
    let max_duration = req
        .max_duration_secs
        .unwrap_or(cfg.pipeline.default_max_duration_secs);
    if !(10..=3600).contains(&max_duration) {
        return Err(AppError::bad_request(
            "`max_duration_secs` must be between 10 and 3600",
        ));
    }
    // A prepaid balance (or a credit limit) also caps how long the call may run.
    let max_duration = cap.map_or(max_duration, |c| max_duration.min(c.max(10)));
    // Whether a real call can be placed now: after request errors, before
    // any paid speech is made.
    if let Purpose::Dial { simulated: false } = purpose {
        check_call_hours(&cfg.call_hours)?;
        if state.plivo().is_none() || cfg.plivo.from_number.is_none() {
            return Err(AppError::new(
                ErrorCode::ProviderNotConfigured,
                "Plivo is not configured (PLIVO_AUTH_ID, PLIVO_AUTH_TOKEN, PLIVO_FROM_NUMBER)",
            ));
        }
    }
    if !state.providers().configured {
        return Err(AppError::new(
            ErrorCode::ProviderNotConfigured,
            "SARVAM_API_KEY is not configured",
        ));
    }
    if state.vad.is_none() {
        return Err(AppError::new(
            ErrorCode::ProviderNotConfigured,
            "VAD model missing: run scripts/download_models.sh",
        ));
    }
    if let Some(kb) = req.knowledge_base_id {
        let exists: Option<(uuid::Uuid,)> =
            sqlx::query_as("SELECT id FROM knowledge_bases WHERE id = $1 AND tenant_id = $2")
                .bind(kb.0)
                .bind(tenant.0)
                .fetch_optional(&state.db)
                .await?;
        if exists.is_none() {
            return Err(AppError::not_found("knowledge base not found"));
        }
    }

    let fixed_language = (language != "auto").then(|| language.clone());
    let initial_language = fixed_language
        .clone()
        .or_else(|| req.initial_language.clone())
        .unwrap_or_else(|| {
            if cfg.pipeline.default_language != "auto" {
                cfg.pipeline.default_language.clone()
            } else {
                state.assets.voices.fallback_language.clone()
            }
        });
    let mut voice = state.assets.voices.resolve(
        &initial_language,
        &cfg.sarvam.tts_model,
        req.voice.as_deref(),
    );
    if let Some(model) = &req.tts_model {
        voice.model = model.clone();
    }
    let lines = state.assets.lines(&initial_language).clone();
    let greeting_body = req
        .greeting
        .clone()
        .filter(|g| !g.trim().is_empty())
        .unwrap_or_else(|| {
            if inbound {
                let own = lines.inbound_greeting.trim();
                if own.is_empty() {
                    state.assets.lines("en-IN").inbound_greeting.clone()
                } else {
                    own.to_owned()
                }
            } else {
                lines.default_greeting.clone()
            }
        });
    // `{name}` in any greeting is the lead's name ("Hi {name}, I'm Riya…").
    let greeting_body = fill_name(&greeting_body, &req.lead_name);
    // The fixed disclosure always comes first; the request cannot replace it.
    let greeting_text = format!("{} {}", lines.disclosure, greeting_body.trim());

    let kb_query: String = format!("{} {}", req.lead_name, system_prompt)
        .chars()
        .take(1000)
        .collect();
    // Two clips: the disclosure is the same neutral voice on every call (made
    // once for the platform at startup) and always plays in full; the body,
    // in the agent's voice, can be interrupted.
    let notice_voice = disclosure_voice(state, &initial_language);
    let (disclosure_audio, greeting_audio, kb_context) = tokio::join!(
        async {
            state
                .lines
                .get_or_synthesize(DEFAULT_TENANT, &notice_voice, &lines.disclosure)
                .await
                .map(|a| (a, 0.0))
        },
        state
            .lines
            .get_or_synthesize_billed(tenant, &voice, greeting_body.trim()),
        async {
            match req.knowledge_base_id {
                Some(kb) if state.kb.available() => state.kb.search(kb, &kb_query, 3).await.ok(),
                _ => None,
            }
        }
    );
    // TTS for a greeting not in the cache yet is this call's cost.
    let mut greeting_tts_inr = 0.0;
    let mut cached = |clip: Result<(bytes::Bytes, f64), AppError>, what: &str| match clip {
        Ok((a, cost)) => {
            greeting_tts_inr += cost;
            Some(a)
        }
        Err(e) => {
            tracing::warn!(call = %call_id, error = %e, "{what} not cached; will synthesize live");
            None
        }
    };
    let disclosure_audio = cached(disclosure_audio, "disclosure");
    let greeting_audio = cached(greeting_audio, "greeting");
    let kb_context = kb_context.filter(|h| !h.is_empty()).map(|hits| {
        hits.iter()
            .map(|h| format!("- {}", h.content.replace('\n', " ")))
            .collect::<Vec<_>>()
            .join("\n")
    });

    // Models: the per-call choice (platform only), then the agent's, then
    // the platform default (all live, so the admin's changes apply).
    let catalog = state.catalog();
    let llm_model = req
        .llm_model
        .clone()
        .or_else(|| agent.as_ref().and_then(|a| a.llm_model.clone()))
        .unwrap_or_else(|| catalog.defaults.llm.clone());
    let stt_model = agent
        .as_ref()
        .and_then(|a| a.stt_model.clone())
        .unwrap_or_else(|| catalog.defaults.stt.clone());
    let endpoint = |m: &str| providers::llm::LlmEndpoint {
        url: cfg.llm.url_for(m),
        model: m.to_owned(),
    };
    let params = CallParams {
        call_id: call_id.to_string(),
        lead_name: if inbound && req.lead_name.trim().is_empty() {
            "the caller".to_owned()
        } else {
            req.lead_name.trim().to_owned()
        },
        system_prompt: system_prompt.clone(),
        has_kb: req.knowledge_base_id.is_some() && state.kb.available(),
        has_booking: booking,
        today: match (&state.booking, booking) {
            (Some(b), true) => b.calendar_line(chrono::Utc::now()),
            // Without booking the agent still needs dates for "next Saturday".
            _ => super::booking::date_line(
                chrono::Utc::now()
                    .with_timezone(&chrono_tz::Asia::Kolkata)
                    .date_naive(),
                14,
            ),
        },
        kb_context,
        fixed_language,
        initial_language,
        voice_override: req.voice.clone(),
        tts_model: req.tts_model.clone(),
        llm_primary: Some(endpoint(&llm_model)),
        llm_fallback: Some(endpoint(&catalog.defaults.llm_fallback)),
        stt_model: Some(stt_model),
        greeting_text: greeting_text.clone(),
        disclosure_text: lines.disclosure.clone(),
        disclosure_audio,
        greeting_audio,
        max_duration: Duration::from_secs(u64::from(max_duration)),
    };

    // Cache this call's fixed lines and common phrases in the background
    // (only missing audio is synthesized, once, then stored). Other
    // languages are warmed by `warm_all_voices` while no call is live: doing
    // them here made every call burst TTS requests and hit Sarvam's rate
    // limit, which broke the live audio.
    {
        let state = state.clone();
        let missing: Vec<String> = line_texts(&state, &voice.language)
            .into_iter()
            .filter(|t| !state.lines.has(&voice, t))
            .collect();
        if !missing.is_empty() {
            tokio::spawn(async move { state.lines.warm(tenant, &voice, missing).await });
        }
    }

    Ok(AiCall {
        params,
        kb_id: req.knowledge_base_id,
        booking,
        system_prompt,
        language,
        greeting_text,
        max_duration,
        fields,
        agent_id: agent.as_ref().map(|a| a.id),
        greeting_tts_inr,
    })
}

/// Refuses a call when the organisation already has `max` calls in
/// flight (0 = no cap of its own), or the whole platform is at
/// `MAX_ACTIVE_CALLS`: past what the server can carry, every live call
/// would stutter, so new ones wait instead.
pub(crate) fn check_concurrency(
    state: &AppState,
    tenant: TenantId,
    max: i32,
) -> Result<(), AppError> {
    let platform_cap = usize::try_from(state.config.limits.max_active_calls).unwrap_or(0);
    if platform_cap > 0 && state.calls.count_calls() >= platform_cap {
        tracing::warn!(
            cap = platform_cap,
            "call refused: the platform is at MAX_ACTIVE_CALLS"
        );
        return Err(AppError::limited(
            "the platform is handling as many calls as it can; try again in a minute",
            60,
        ));
    }
    let Ok(max) = usize::try_from(max) else {
        return Ok(());
    };
    if max > 0 && state.calls.count_for(tenant) >= max {
        return Err(AppError::new(
            ErrorCode::RateLimited,
            format!(
                "this organisation already has {max} calls in progress; try again when one ends"
            ),
        ));
    }
    Ok(())
}

/// The organisation's caller ID: `wanted` if it is one of its numbers, else
/// its first number. Only the platform's own organisation may fall back to
/// `PLIVO_FROM_NUMBER`, so one organisation can never show another's number.
pub async fn caller_id(
    state: &AppState,
    tenant: TenantId,
    wanted: Option<&str>,
) -> Result<String, AppError> {
    let numbers: Vec<(String,)> =
        sqlx::query_as("SELECT number FROM phone_numbers WHERE tenant_id = $1 ORDER BY created_at")
            .bind(tenant.0)
            .fetch_all(&state.db)
            .await?;
    // `PLIVO_FROM_NUMBER` is the platform organisation's, unless the
    // platform admin has since given that number to someone else.
    let mut own_default = (tenant == DEFAULT_TENANT)
        .then(|| state.config.plivo.from_number.clone())
        .flatten();
    if let Some(n) = &own_default {
        let taken: Option<(i32,)> = sqlx::query_as(
            "SELECT 1 FROM phone_numbers WHERE number = $1 AND tenant_id IS DISTINCT FROM $2",
        )
        .bind(n)
        .bind(tenant.0)
        .fetch_optional(&state.db)
        .await?;
        if taken.is_some() {
            own_default = None;
        }
    }
    if let Some(w) = wanted {
        if numbers.iter().any(|(n,)| n == w) || own_default.as_deref() == Some(w) {
            return Ok(w.to_owned());
        }
        return Err(AppError::bad_request(
            "`from` is not one of this organisation's numbers",
        ));
    }
    if let Some((n,)) = numbers.into_iter().next() {
        return Ok(n);
    }
    own_default.ok_or_else(|| {
        AppError::bad_request(
            "this organisation has no phone number yet; ask the platform admin for one",
        )
    })
}

pub(crate) async fn dial(
    state: &AppState,
    slot: &CallSlot,
    to: &str,
    from: Option<&str>,
    ring_timeout: u32,
) -> Result<(), AppError> {
    let (Some(plivo), Some(from)) = (&state.plivo(), from) else {
        return Err(AppError::new(
            ErrorCode::ProviderNotConfigured,
            "Plivo is not configured",
        ));
    };
    // Every customer call leaves through here: the last line of defence
    // against a destination the platform does not dial.
    check_destination(&state.config.limits, to, "the number")?;
    let base = &state.config.public_base_url;
    let id = slot.id;
    let answer = format!("{base}/plivo/answer/{id}");
    let ring = format!("{base}/plivo/ring/{id}");
    let hangup = format!("{base}/plivo/hangup/{id}");
    let resp = plivo
        .make_call(&MakeCall {
            from,
            to,
            answer_url: &answer,
            answer_method: "POST",
            ring_url: &ring,
            ring_method: "POST",
            hangup_url: &hangup,
            hangup_method: "POST",
            time_limit: slot.max_duration_secs + 30,
            ring_timeout,
        })
        .await;
    let resp = match resp {
        Ok(r) => r,
        Err(e) => {
            tracing::error!(call = %id, error = %e, "plivo make_call failed");
            super::util::note_call_error(&state.db, id, &e.to_string()).await;
            return Err(AppError::new(
                ErrorCode::ProviderError,
                "could not place the call",
            ));
        }
    };
    tracing::info!(call = %id, to = %mask_phone(to), request_uuid = %resp.request_uuid, "call placed");
    slot.set_request_uuid(&resp.request_uuid);
    sqlx::query("UPDATE calls SET started_at = now() WHERE id = $1")
        .bind(id.0)
        .execute(&state.db)
        .await?;
    Ok(())
}

/// Opens STT and two TTS sessions while the phone rings, and touches the
/// LLM endpoint so its TLS connection is warm.
pub async fn prewarm(state: AppState, slot: Arc<CallSlot>) {
    if slot.streaming.load(Ordering::Relaxed) {
        return;
    }
    let CallPlan::Ai(params) = &slot.plan else {
        return; // inbound calls are answered at once; nothing rings
    };
    let started = Instant::now();
    let p = state.providers();
    let mut voice = state.assets.voices.resolve(
        &params.initial_language,
        &state.config.sarvam.tts_model,
        params.voice_override.as_deref(),
    );
    if let Some(model) = &params.tts_model {
        voice.model = model.clone();
    }
    let (stt, tts_a, tts_b, _) = tokio::join!(
        p.stt.open(SttOptions {
            language: params.fixed_language.clone(),
            model: params.stt_model.clone(),
        }),
        p.tts.open(&voice),
        p.tts.open(&voice),
        warm_llm(&state),
    );
    let mut guard = slot.prewarmed.lock().await;
    if slot.streaming.load(Ordering::Relaxed) {
        return; // too late; the stream opened its own
    }
    let stt = stt
        .map_err(|e| tracing::warn!(call = %slot.id, error = %e, "prewarm stt failed"))
        .ok();
    let tts = match (tts_a, tts_b) {
        (Ok(a), b) => Some((a, b.ok())),
        (Err(e), Ok(b)) => {
            tracing::warn!(call = %slot.id, error = %e, "prewarm tts failed");
            Some((b, None))
        }
        (Err(e), Err(_)) => {
            tracing::warn!(call = %slot.id, error = %e, "prewarm tts failed");
            None
        }
    };
    *guard = Some(Prewarmed { stt, tts });
    tracing::info!(call = %slot.id, ms = started.elapsed().as_millis() as u64, "prewarmed");
}

/// Fixed lines and phrases worth caching for `language`. A language without
/// its own lines file gets none: its fallback lines would be in English.
/// Synthesizes every language's fixed lines, phrases and voice intro that
/// are not cached yet, one request at a time and only while no call is
/// live, so a call that switches language plays them instantly without
/// this ever competing with a call for the TTS rate limit. Run once after
/// startup.
pub async fn warm_all_voices(state: &AppState) {
    let tenant = DEFAULT_TENANT;
    let mut languages: Vec<String> = state.assets.voices.languages.keys().cloned().collect();
    languages.sort();
    let (mut made, mut failed) = (0u32, 0u32);
    for language in languages {
        let voice = state
            .assets
            .voices
            .resolve(&language, &state.config.sarvam.tts_model, None);
        // The AI and recording notice, in its own voice.
        let notice = disclosure_voice(state, &language);
        let disclosure = state.assets.lines(&language).disclosure.clone();
        if !disclosure.trim().is_empty()
            && state.assets.line_languages().any(|l| l == language)
            && !state.lines.has(&notice, &disclosure)
        {
            match state
                .lines
                .get_or_synthesize(tenant, &notice, &disclosure)
                .await
            {
                Ok(_) => made += 1,
                Err(e) => {
                    failed += 1;
                    tracing::debug!(%language, error = %e, "warm-up notice failed; will retry next start");
                }
            }
        }
        let mut texts = line_texts(state, &language);
        texts.extend(
            state
                .assets
                .voices
                .intro(&language, &voice)
                .map(str::to_owned),
        );
        for text in texts {
            if state.lines.has(&voice, &text) {
                continue;
            }
            while !state.calls.is_empty() {
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
            if state.lifecycle.is_draining() {
                return;
            }
            match state.lines.get_or_synthesize(tenant, &voice, &text).await {
                Ok(_) => made += 1,
                Err(e) => {
                    failed += 1;
                    tracing::debug!(%language, error = %e, "warm-up line failed; will retry next start");
                    // Back off: failures are usually rate limits or timeouts.
                    tokio::time::sleep(Duration::from_secs(10)).await;
                }
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }
    tracing::info!(made, failed, "all voices warmed");
}

fn line_texts(state: &AppState, language: &str) -> Vec<String> {
    if !state.assets.line_languages().any(|l| l == language) {
        return Vec::new();
    }
    let l = state.assets.lines(language).clone();
    let mut texts = vec![
        l.reprompt,
        l.silence_goodbye,
        l.goodbye,
        l.short_goodbye,
        l.one_moment,
        l.apology,
        l.send_on_whatsapp,
        l.budget_closing,
        l.max_duration_closing,
        l.inbound_greeting,
        l.unavailable,
        l.voicemail_prompt,
        l.invalid_key,
    ];
    texts.extend(l.checking);
    texts.extend(l.phrases);
    texts.retain(|t| !t.trim().is_empty());
    texts
}

/// Sends a cheap request to the LLM host so a pooled TLS connection is ready.
pub async fn warm_llm(state: &AppState) {
    let url = state.config.llm.primary_url();
    let _ = state
        .http
        .head(&url)
        .timeout(Duration::from_secs(3))
        .send()
        .await;
}

/// Longest greeting a request may add after the fixed disclosure line
/// (about 7 s of speech together with it).
const MAX_GREETING_CHARS: usize = 130;

/// How much faster than the language's normal voice the AI and recording
/// notice is spoken. 1.0: the same pace as the greeting after it, so the
/// call opens in one steady voice (a faster notice sounded like a different
/// speaker, 2026-12-01).
const DISCLOSURE_PACE: f32 = 1.0;

/// The voice of the AI and recording notice: the language's neutral
/// default voice, a little faster, the same for every agent.
pub fn disclosure_voice(state: &AppState, language: &str) -> common::assets::Voice {
    let mut v = state
        .assets
        .voices
        .resolve(language, &state.config.sarvam.tts_model, None);
    v.pace = (v.pace * DISCLOSURE_PACE).clamp(0.5, 2.0);
    v
}

/// `{name}` in a greeting becomes the lead's name ("there" when unknown).
pub fn fill_name(greeting: &str, lead_name: &str) -> String {
    let name = lead_name.trim();
    greeting.replace("{name}", if name.is_empty() { "there" } else { name })
}

/// A request's greeting must be short: the disclosure is added by the
/// system, so the greeting only introduces the caller's reason for calling.
pub(crate) fn check_greeting(greeting: &str) -> Result<(), AppError> {
    let chars = greeting.trim().chars().count();
    if chars > MAX_GREETING_CHARS {
        return Err(AppError::bad_request(format!(
            "`greeting` is {chars} characters; keep it under {MAX_GREETING_CHARS} \
             (one short intro and a question). The AI and recording notice is added automatically."
        )));
    }
    Ok(())
}

struct CallTools {
    state: AppState,
    tenant: TenantId,
    call: CallId,
    kb: Option<KbId>,
    booking: Option<Arc<Booking>>,
}

#[async_trait]
impl ToolBackend for CallTools {
    async fn search_knowledge(&self, query: &str) -> Result<Vec<String>, String> {
        let Some(kb) = self.kb else {
            return Err("no knowledge base for this call".into());
        };
        let hits = self
            .state
            .kb
            .search(kb, query, 3)
            .await
            .map_err(|e| e.to_string())?;
        Ok(hits.into_iter().map(|h| h.content).collect())
    }

    async fn send_details(&self, topic: &str) -> Result<(), String> {
        let topic: String = topic.chars().take(500).collect();
        sqlx::query(
            "INSERT INTO call_followups (id, tenant_id, call_id, topic) VALUES ($1, $2, $3, $4)",
        )
        .bind(uuid::Uuid::now_v7())
        .bind(self.tenant.0)
        .bind(self.call.0)
        .bind(topic)
        .execute(&self.state.db)
        .await
        .map(|_| ())
        .map_err(|e| e.to_string())
    }

    async fn check_availability(&self, date: &str, time: Option<&str>) -> Result<String, String> {
        let Some(booking) = &self.booking else {
            return Err("booking is not enabled for this call".into());
        };
        let reply = booking
            .check(&self.state.db, self.tenant, date, time, chrono::Utc::now())
            .await
            .map_err(|e| e.to_string())?;
        tracing::info!(call = %self.call, %date, ?time, %reply, "availability checked");
        Ok(reply)
    }

    async fn book_appointment(&self, date: &str, time: &str, name: &str) -> Result<String, String> {
        let Some(booking) = &self.booking else {
            return Err("booking is not enabled for this call".into());
        };
        let outcome = booking
            .book(
                &self.state.db,
                self.tenant,
                Some(self.call.0),
                (date, time, name),
                chrono::Utc::now(),
            )
            .await
            .map_err(|e| e.to_string())?;
        tracing::info!(call = %self.call, %date, %time, ?outcome, "booking attempted");
        Ok(match outcome {
            BookOutcome::Booked(s) | BookOutcome::Rejected(s) => s,
        })
    }
}

struct PlivoControl {
    state: AppState,
    slot: Arc<CallSlot>,
}

#[async_trait]
impl CallControl for PlivoControl {
    async fn hangup(&self) {
        if self.slot.simulated {
            return;
        }
        let (Some(plivo), Some(uuid)) = (&self.state.plivo(), self.slot.plivo_uuid()) else {
            return;
        };
        if let Err(e) = plivo.hangup(&uuid).await {
            tracing::warn!(call = %self.slot.id, error = %e, "plivo hangup failed");
        }
    }
}

/// Runs the media WebSocket for a call until it ends, then finalizes it.
pub async fn run_media(state: AppState, slot: Arc<CallSlot>, socket: WebSocket) {
    if slot.streaming.swap(true, Ordering::SeqCst) {
        tracing::warn!(call = %slot.id, "second media stream rejected");
        return;
    }
    let _guard = state.lifecycle.call_started();
    let (media, reader, writer) = attach(&state, &slot, socket);
    match &slot.plan {
        CallPlan::Ai(params) => {
            let prewarmed = slot.prewarmed.lock().await.take().unwrap_or_default();
            let outcome = run_ai(
                &state,
                &slot,
                (**params).clone(),
                AiExtras {
                    kb: slot.kb_id,
                    booking: slot.booking,
                },
                prewarmed,
                media,
            )
            .await;
            detach(&slot, reader, writer).await;
            postcall::finalize(&state, &slot, outcome).await;
        }
        CallPlan::Inbound(plan) => {
            let plan = plan.clone();
            super::inbound::run(&state, &slot, plan, media).await;
            detach(&slot, reader, writer).await;
        }
        CallPlan::Leg(leg) => {
            let handoff = leg
                .handoff
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take();
            let (done_tx, done_rx) = tokio::sync::oneshot::channel();
            let sent = handoff.is_some_and(|tx| tx.send((media, done_tx)).is_ok());
            if sent {
                // Until the session using this leg is done with it.
                let _ = done_rx.await;
            } else {
                tracing::warn!(call = %slot.id, "leg connected with nobody waiting; closing");
            }
            detach(&slot, reader, writer).await;
        }
    }
}

/// Stops the socket tasks once the call's sessions are done.
async fn detach(
    slot: &CallSlot,
    reader: tokio::task::JoinHandle<()>,
    writer: tokio::task::JoinHandle<()>,
) {
    reader.abort();
    if tokio::time::timeout(Duration::from_secs(1), writer)
        .await
        .is_err()
    {
        tracing::debug!(call = %slot.id, "writer did not finish in time");
    }
    *slot
        .commands
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
}

/// Connects the Plivo WebSocket to channels: what the caller sends comes
/// out of `Media::rx`, what we send to `Media::tx` goes to the caller.
fn attach(
    state: &AppState,
    slot: &Arc<CallSlot>,
    socket: WebSocket,
) -> (
    super::ivr::Media,
    tokio::task::JoinHandle<()>,
    tokio::task::JoinHandle<()>,
) {
    let (media_tx, media_rx) = mpsc::channel::<MediaIn>(512);
    let (out_tx, mut out_rx) = mpsc::channel::<MediaOut>(512);
    let (stream_id_tx, stream_id_rx) = watch::channel::<Option<String>>(None);
    let (mut sink, mut stream) = socket.split();

    // Writer: pipeline output → Plivo JSON.
    let writer = tokio::spawn(async move {
        let mut b64 = String::with_capacity(256);
        while let Some(m) = out_rx.recv().await {
            let text = match m {
                MediaOut::Play(frame) => {
                    b64.clear();
                    STANDARD.encode_string(&frame, &mut b64);
                    Outbound::play_mulaw(&b64).to_json()
                }
                MediaOut::Checkpoint(name) => match stream_id_rx.borrow().clone() {
                    Some(sid) => Outbound::Checkpoint {
                        stream_id: &sid,
                        name: &name,
                    }
                    .to_json(),
                    None => continue,
                },
                MediaOut::Clear => match stream_id_rx.borrow().clone() {
                    Some(sid) => Outbound::ClearAudio { stream_id: &sid }.to_json(),
                    None => continue,
                },
                MediaOut::Close => {
                    let _ = sink.send(Message::Close(None)).await;
                    break;
                }
            };
            if sink.send(Message::Text(text.into())).await.is_err() {
                break;
            }
        }
    });

    // Reader: Plivo JSON → pipeline input.
    let reader_state = state.clone();
    let reader_slot = slot.clone();
    let reader = tokio::spawn(async move {
        let mut framer = Framer::new(audio::FRAME_SAMPLES);
        let mut frames = Vec::with_capacity(4);
        while let Some(Ok(msg)) = stream.next().await {
            let text = match msg {
                Message::Text(t) => t,
                Message::Close(_) => break,
                _ => continue,
            };
            let Ok(event) = serde_json::from_str::<Inbound>(text.as_str()) else {
                continue;
            };
            match event {
                Inbound::Start { start, .. } => {
                    let _ = stream_id_tx.send(Some(start.stream_id.clone()));
                    if reader_slot.plivo_uuid().is_none() && !reader_slot.simulated {
                        reader_slot.set_plivo_uuid(&start.call_id);
                    }
                    let _ = sqlx::query(
                        "UPDATE calls SET status = 'in_progress', answered_at = COALESCE(answered_at, now()) \
                         WHERE id = $1 AND status IN ('queued', 'ringing', 'in_progress')",
                    )
                    .bind(reader_slot.id.0)
                    .execute(&reader_state.db)
                    .await;
                    if media_tx.send(MediaIn::Start).await.is_err() {
                        break;
                    }
                }
                Inbound::Media { media } => {
                    let Ok(raw) = STANDARD.decode(media.payload.as_bytes()) else {
                        continue;
                    };
                    frames.clear();
                    framer.push(&raw, &mut frames);
                    for f in frames.drain(..) {
                        // Never block on a slow pipeline; dropping a frame beats stalling.
                        let _ = media_tx.try_send(MediaIn::Audio(f));
                    }
                }
                Inbound::PlayedStream { name } => {
                    let _ = media_tx.try_send(MediaIn::Played(name));
                }
                Inbound::Dtmf { dtmf } => {
                    let _ = media_tx.try_send(MediaIn::Dtmf(dtmf.digit));
                }
                Inbound::ClearedAudio {} => {}
            }
        }
    });

    (
        super::ivr::Media {
            rx: media_rx,
            tx: out_tx,
        },
        reader,
        writer,
    )
}

/// What the AI agent's tools need besides the pipeline parameters.
pub(crate) struct AiExtras {
    /// Knowledge base to search.
    pub kb: Option<KbId>,
    /// Appointment booking on.
    pub booking: bool,
}

/// Runs the AI agent on the call's stream until the call ends. The
/// pipeline waits for `MediaIn::Start`, which the stream sends first; a
/// session that took over mid-call (inbound) sends one itself.
pub(crate) async fn run_ai(
    state: &AppState,
    slot: &Arc<CallSlot>,
    params: CallParams,
    extras: AiExtras,
    prewarmed: Prewarmed,
    media: super::ivr::Media,
) -> pipeline::CallOutcome {
    let Some(vad) = state.vad.clone() else {
        tracing::error!(call = %slot.id, "VAD model missing; cannot run the AI agent");
        return pipeline::CallOutcome {
            end_reason: "internal_error".to_owned(),
            ..Default::default()
        };
    };
    let (cmd_tx, cmd_rx) = mpsc::channel(4);
    *slot
        .commands
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(cmd_tx);
    let deps = Deps {
        stt: state.providers().stt.clone(),
        tts: state.providers().tts.clone(),
        llm: state.providers().llm.clone(),
        vad,
        assets: state.assets.clone(),
        lines: state.lines.clone(),
    };
    let tools = Arc::new(CallTools {
        state: state.clone(),
        tenant: slot.tenant,
        call: slot.id,
        kb: extras.kb,
        booking: if extras.booking {
            state.booking.clone()
        } else {
            None
        },
    });
    let control = Arc::new(PlivoControl {
        state: state.clone(),
        slot: slot.clone(),
    });
    // Its own task, so a bug in the pipeline ends only this call, and the
    // phone line is still hung up and the call still saved.
    let pipeline_task = tokio::spawn(pipeline::run_call(
        params,
        state.pipeline.clone(),
        deps,
        tools,
        control.clone(),
        prewarmed,
        media.rx,
        media.tx,
        cmd_rx,
        state.lifecycle.shutdown_token(),
    ));
    match pipeline_task.await {
        Ok(outcome) => outcome,
        Err(e) => {
            tracing::error!(call = %slot.id, error = %e, "call pipeline crashed; hanging up");
            control.hangup().await;
            pipeline::CallOutcome {
                end_reason: "internal_error".to_owned(),
                ..Default::default()
            }
        }
    }
}

/// Hangs up the phone side of a call (no-op for simulated calls).
pub(crate) async fn hangup_line(state: &AppState, slot: &Arc<CallSlot>) {
    PlivoControl {
        state: state.clone(),
        slot: slot.clone(),
    }
    .hangup()
    .await;
}

/// The media WebSocket URL Plivo connects to (token included).
pub fn stream_url(state: &AppState, call: CallId) -> String {
    format!(
        "{}/plivo/stream/{call}?t={}",
        state.config.public_ws_base_url(),
        stream_token(state.config.api_key.expose(), call)
    )
}

#[cfg(test)]
mod tests {
    use super::check_greeting;

    #[test]
    fn long_greetings_are_refused() {
        assert!(check_greeting(
            "This is Priya from Star Smile Dental. Shall we book your check-up?"
        )
        .is_ok());
        // Counted in characters, so Indic scripts get the same room as English.
        assert!(check_greeting("ಸ್ಟಾರ್ ಸ್ಮೈಲ್ ಡೆಂಟಲ್ ಕ್ಲಿನಿಕ್‌ನಿಂದ ಕರೆ ಮಾಡುತ್ತಿದ್ದೇನೆ. ನಿಮ್ಮ ಚೆಕ್-ಅಪ್ ಬುಕ್ ಮಾಡೋಣವೇ?").is_ok());
        assert!(check_greeting(&"Hello and welcome, ".repeat(8)).is_err());
        assert_eq!(
            super::fill_name("Hi {name}, I'm Riya.", " Vinay "),
            "Hi Vinay, I'm Riya."
        );
        assert_eq!(
            super::fill_name("Hi {name}, I'm Riya.", ""),
            "Hi there, I'm Riya."
        );
    }
}
