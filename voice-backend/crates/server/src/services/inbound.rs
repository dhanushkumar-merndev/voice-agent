//! An inbound call's session: the number's route (menus, AI agent,
//! message, voicemail) runs on the call's audio stream.

use std::{sync::Arc, time::Instant};

use common::{
    ids::{AgentId, CallId, TenantId},
    metric_names, AppError,
};
use pipeline::MediaIn;
use serde_json::Value;
use tokio::sync::mpsc;

use super::{
    billing::{self, Kind},
    bridge,
    calls::{self, AiExtras, CreateCall},
    ivr::{self, Action, Decision, Media},
    postcall, queue,
    registry::{CallSlot, InboundPlan, Stage},
};
use crate::state::AppState;

/// Language for lines said before any menu set one.
const DEFAULT_LANGUAGE: &str = "en-IN";

/// Runs the call until it ends, then saves and charges it.
pub async fn run(state: &AppState, slot: &Arc<CallSlot>, plan: InboundPlan, mut media: Media) {
    // The stream's first event; nothing can be played before it.
    loop {
        match media.rx.recv().await {
            Some(MediaIn::Start) => break,
            Some(_) => {}
            None => {
                finish(state, slot, "caller_hangup").await;
                return;
            }
        }
    }
    let began = Instant::now();
    let mut path = Vec::new();
    let mut tts = 0.0;
    let mut language = DEFAULT_LANGUAGE.to_owned();
    let decision = match plan.route {
        Action::Menu { id } => {
            let _ = sqlx::query("UPDATE calls SET ivr_menu_id = $2 WHERE id = $1")
                .bind(slot.id.0)
                .bind(id)
                .execute(&state.db)
                .await;
            ivr::run_menus(
                state,
                slot.tenant,
                id,
                &mut media,
                &mut path,
                &mut tts,
                &mut language,
            )
            .await
        }
        other => Decision::Route(other),
    };
    let menu_secs = began.elapsed().as_secs() as i32;
    save_menu_part(state, slot.id, &path, menu_secs, tts).await;
    tts = 0.0;

    let action = match decision {
        Decision::Gone => {
            finish(state, slot, "caller_hangup").await;
            return;
        }
        Decision::Route(a) => a,
    };
    tracing::info!(call = %slot.id, route = action.kind(), menu_secs, "inbound call routed");
    let label = path
        .iter()
        .rev()
        .find(|p| !p["digit"].is_null())
        .and_then(|p| p["label"].as_str())
        .map(str::to_owned);
    let mut action = action;
    // A team's fallback runs here too (once: a fallback to a team is
    // treated as nobody available).
    let mut queued = false;
    // A team's fallback may also be a menu: it plays once.
    let mut fallback_menu = true;
    loop {
        match action {
            Action::Agent { id, greeting } => {
                slot.set_stage(Stage::now("ai"));
                let secs = began.elapsed().as_secs() as i32;
                // Everything before the agent (menus, waiting for staff) is
                // charged as menu-and-queue time, not as AI time.
                let r = sqlx::query("UPDATE calls SET ivr_secs = $2 WHERE id = $1")
                    .bind(slot.id.0)
                    .bind(secs)
                    .execute(&state.db)
                    .await;
                if let Err(e) = r {
                    tracing::warn!(call = %slot.id, error = %e, "could not save the wait before the agent");
                }
                to_agent(state, slot, &plan.caller, id, greeting, secs, media).await;
            }
            Action::Menu { id } if queued && fallback_menu => {
                fallback_menu = false;
                slot.set_stage(Stage::now("menu"));
                let decision = ivr::run_menus(
                    state,
                    slot.tenant,
                    id,
                    &mut media,
                    &mut path,
                    &mut tts,
                    &mut language,
                )
                .await;
                save_menu_part(state, slot.id, &path, began.elapsed().as_secs() as i32, tts).await;
                tts = 0.0;
                match decision {
                    Decision::Gone => finish(state, slot, "caller_hangup").await,
                    Decision::Route(next) => {
                        action = next;
                        continue;
                    }
                }
            }
            Action::Team { id } if !queued => {
                queued = true;
                let info = queue::CallInfo {
                    caller: plan.caller.clone(),
                    business_number: plan.business_number.clone(),
                    label: label.clone(),
                };
                match queue::run(state, slot, id, &info, &mut media).await {
                    queue::Outcome::Talked {
                        user,
                        connected,
                        tracks,
                    } => {
                        finish(state, slot, "completed").await;
                        state.desk.call_done(user, slot.id, true);
                        let state = state.clone();
                        let id = slot.id;
                        tokio::spawn(async move {
                            bridge::transcribe_staff_call(&state, id, connected, *tracks).await
                        });
                    }
                    queue::Outcome::Gone => finish(state, slot, "caller_hangup").await,
                    queue::Outcome::Fallback(next) => {
                        tracing::info!(call = %slot.id, fallback = next.kind(), "team fallback");
                        action = next;
                        continue;
                    }
                }
            }
            Action::Team { .. } => {
                let text = state.assets.lines(&language).unavailable.clone();
                ivr::say_and_wait(state, slot.tenant, &language, &text, &mut media, &mut tts).await;
                calls::hangup_line(state, slot).await;
                add_tts(state, slot.id, tts).await;
                finish(state, slot, "no_staff").await;
            }
            Action::Message { text } => {
                slot.set_stage(Stage::now("message"));
                ivr::say_and_wait(state, slot.tenant, &language, &text, &mut media, &mut tts).await;
                calls::hangup_line(state, slot).await;
                add_tts(state, slot.id, tts).await;
                finish(state, slot, "message_played").await;
            }
            Action::Voicemail { prompt } => {
                slot.set_stage(Stage::now("voicemail"));
                let audio = ivr::take_voicemail(
                    state,
                    slot.tenant,
                    &language,
                    prompt.as_deref(),
                    &mut media,
                    &mut tts,
                )
                .await;
                calls::hangup_line(state, slot).await;
                add_tts(state, slot.id, tts).await;
                let reason = if audio.is_empty() {
                    "caller_hangup"
                } else {
                    // Transcription and summary follow; the charge waits.
                    postcall::postcall_started(state, slot.id).await;
                    "voicemail"
                };
                finish(state, slot, reason).await;
                if !audio.is_empty() {
                    let state = state.clone();
                    let id = slot.id;
                    tokio::spawn(async move { voicemail(&state, id, &language, audio).await });
                }
            }
            Action::Hangup | Action::Menu { .. } => {
                calls::hangup_line(state, slot).await;
                finish(state, slot, "ivr_hangup").await;
            }
        }
        break;
    }
}

/// Stores the keys pressed, time in menus and prompt synthesis cost.
async fn save_menu_part(state: &AppState, call: CallId, path: &[Value], secs: i32, tts: f64) {
    let r = sqlx::query("UPDATE calls SET ivr_path = $2, ivr_secs = $3 WHERE id = $1")
        .bind(call.0)
        .bind((!path.is_empty()).then(|| Value::Array(path.to_vec())))
        .bind(secs)
        .execute(&state.db)
        .await;
    if let Err(e) = r {
        tracing::warn!(%call, error = %e, "could not save IVR path");
    }
    add_tts(state, call, tts).await;
}

async fn add_tts(state: &AppState, call: CallId, inr: f64) {
    if inr > 0.0 {
        postcall::record_cost("tts", "tts_ivr", inr);
        if let Err(e) = postcall::add_cost(state, call, "tts_ivr", inr).await {
            tracing::warn!(%call, error = %e, "could not add IVR speech cost");
        }
    }
}

/// Ends a call nobody (or only the IVR) talked on: status, duration,
/// charge, and the slot is freed.
pub(crate) async fn finish(state: &AppState, slot: &CallSlot, reason: &str) {
    let r = sqlx::query(
        "UPDATE calls SET \
           status = CASE WHEN status IN ('queued', 'ringing', 'in_progress') THEN 'completed' ELSE status END, \
           ended_at = COALESCE(ended_at, now()), \
           duration_secs = COALESCE(duration_secs, EXTRACT(EPOCH FROM (now() - answered_at))::int), \
           end_reason = COALESCE(end_reason, $2), \
           handled_by = COALESCE(handled_by, 'ivr') \
         WHERE id = $1",
    )
    .bind(slot.id.0)
    .bind(reason)
    .execute(&state.db)
    .await;
    if let Err(e) = r {
        tracing::error!(call = %slot.id, error = %e, "could not save inbound call");
    }
    billing::charge_call(&state.db, slot.id).await;
    state.calls.remove(slot.id);
    metrics::counter!(metric_names::CALLS_TOTAL, "outcome" => reason.to_owned()).increment(1);
}

/// Hands the call to an AI agent until it ends.
async fn to_agent(
    state: &AppState,
    slot: &Arc<CallSlot>,
    caller: &str,
    agent: uuid::Uuid,
    greeting: Option<String>,
    menu_secs: i32,
    mut media: Media,
) {
    let ai = match prepare_agent(state, slot, caller, agent, greeting, menu_secs).await {
        Ok(ai) => ai,
        Err(e) => {
            tracing::warn!(call = %slot.id, error = %e, "agent could not take the inbound call");
            let lines = state.assets.lines(DEFAULT_LANGUAGE);
            let mut tts = 0.0;
            ivr::say_and_wait(
                state,
                slot.tenant,
                DEFAULT_LANGUAGE,
                &lines.unavailable,
                &mut media,
                &mut tts,
            )
            .await;
            calls::hangup_line(state, slot).await;
            add_tts(state, slot.id, tts).await;
            finish(state, slot, "agent_unavailable").await;
            return;
        }
    };
    // The pipeline starts on `Start`, which the menus already consumed.
    let (tx, rx) = mpsc::channel::<MediaIn>(512);
    let _ = tx.send(MediaIn::Start).await;
    let mut caller_rx = media.rx;
    tokio::spawn(async move {
        while let Some(m) = caller_rx.recv().await {
            if tx.send(m).await.is_err() {
                break;
            }
        }
    });
    let outcome = calls::run_ai(
        state,
        slot,
        ai.params,
        AiExtras {
            kb: ai.kb_id,
            booking: ai.booking,
        },
        Default::default(),
        Media { rx, tx: media.tx },
    )
    .await;
    postcall::finalize(state, slot, outcome).await;
}

/// Checks the organisation may use AI now and prepares the agent; stores
/// the agent's part on the call row.
async fn prepare_agent(
    state: &AppState,
    slot: &CallSlot,
    caller: &str,
    agent: uuid::Uuid,
    greeting: Option<String>,
    menu_secs: i32,
) -> Result<calls::AiCall, AppError> {
    let org = super::auth::org_info(state, slot.tenant).await?;
    if !org.has("ai") {
        return Err(AppError::bad_request(
            "AI calling is not enabled for this organisation",
        ));
    }
    let mut req = CreateCall {
        to: caller.to_owned(),
        agent_id: Some(AgentId(agent)),
        greeting,
        ..Default::default()
    };
    // From here the call is held at the AI rate (it replaces the hold
    // taken when the call came in).
    let want = calls::planned_secs(state, slot.tenant, &req).await;
    let cap = billing::can_start_call(state, slot.tenant, Kind::Ai, slot.id, want).await?;
    // Menu time is already used from what the organisation can spend.
    let cap = cap.map(|c| c.saturating_sub(menu_secs.max(0) as u32).max(30));
    let ai = calls::prepare_ai(
        state,
        slot.tenant,
        slot.id,
        &mut req,
        cap,
        calls::Purpose::Inbound,
    )
    .await?;
    sqlx::query(
        "UPDATE calls SET agent_id = $2, system_prompt = $3, kb_id = $4, language = $5, voice = $6, \
           greeting = $7, max_duration_secs = $8, collect_fields = $9, handled_by = 'ai', \
           cost_inr = cost_inr + $10, \
           cost_breakdown = cost_breakdown || jsonb_build_object('tts_greeting', $10::float8) \
         WHERE id = $1",
    )
    .bind(slot.id.0)
    .bind(ai.agent_id)
    .bind(&ai.system_prompt)
    .bind(ai.kb_id.map(|k| k.0))
    .bind(&ai.language)
    .bind(&req.voice)
    .bind(&ai.greeting_text)
    .bind(ai.max_duration as i32)
    .bind(sqlx::types::Json(&ai.fields))
    .bind(ai.greeting_tts_inr)
    .execute(&state.db)
    .await?;
    Ok(ai)
}

/// Longest piece of a voicemail sent to batch speech-to-text.
const VOICEMAIL_PIECE_SECS: usize = 28;

/// Transcribes a voicemail, stores it as the caller's turn and writes the
/// summary. Without Sarvam (fake mode) the turn says how long it was.
async fn voicemail(state: &AppState, call: CallId, language: &str, audio: Vec<u8>) {
    voicemail_work(state, call, language, audio).await;
    postcall::postcall_done(state, call).await;
}

async fn voicemail_work(state: &AppState, call: CallId, language: &str, audio: Vec<u8>) {
    let secs = audio.len() as f64 / f64::from(audio::SAMPLE_RATE);
    let text = match transcribe(state, call, language, &audio).await {
        Some(t) if !t.trim().is_empty() => t,
        _ => format!("(Voicemail, {secs:.0} seconds; no transcript)"),
    };
    let r = sqlx::query(
        "INSERT INTO call_turns (id, tenant_id, call_id, seq, role, text, language, interrupted, started_at, ended_at) \
         SELECT $1, tenant_id, id, 0, 'user', $2, $3, false, now() - make_interval(secs => $4), now() FROM calls WHERE id = $5 \
         ON CONFLICT (call_id, seq) DO NOTHING",
    )
    .bind(uuid::Uuid::now_v7())
    .bind(&text)
    .bind(language)
    .bind(secs)
    .bind(call.0)
    .execute(&state.db)
    .await;
    if let Err(e) = r {
        tracing::warn!(%call, error = %e, "could not store voicemail transcript");
        return;
    }
    if let Err(e) = postcall::extract(state, call).await {
        tracing::warn!(%call, error = %e, "voicemail summary failed");
    }
}

/// Batch speech-to-text of the whole voicemail, piece by piece. `None`
/// without Sarvam.
async fn transcribe(
    state: &AppState,
    call: CallId,
    language: &str,
    audio: &[u8],
) -> Option<String> {
    let key = state.config.sarvam.api_key.as_ref()?;
    if state.config.provider_mode == common::config::ProviderMode::Fake {
        return None;
    }
    let config = providers::sarvam::SarvamBatchSttConfig {
        url: state.config.sarvam.stt_rest_url.clone(),
        model: state.config.sarvam.stt_rest_model.clone(),
        api_key: key.expose().to_owned(),
        // The menu's language: callers mostly answer in it.
        language: Some(language.to_owned()).filter(|l| !l.is_empty()),
        keyterms: super::util::call_keyterms(state, call).await,
    };
    let piece = VOICEMAIL_PIECE_SECS * audio::SAMPLE_RATE as usize;
    let mut text = Vec::new();
    let mut billed = 0.0;
    for chunk in audio.chunks(piece) {
        let wav = audio::wav::mulaw_wav(chunk);
        match providers::sarvam::transcribe_wav(&state.http, &config, wav).await {
            Ok(r) => {
                billed += chunk.len() as f64 / f64::from(audio::SAMPLE_RATE);
                text.push(r.transcript.trim().to_owned());
            }
            Err(e) => tracing::warn!(%call, error = %e, "voicemail transcription failed"),
        }
    }
    let cost = state.assets.pricing.stt_cost(billed);
    if cost > 0.0 {
        postcall::record_cost("stt", "stt_voicemail", cost);
        let _ = postcall::add_cost(state, call, "stt_voicemail", cost).await;
    }
    Some(text.join(" "))
}

/// Number of the organisation `number` belongs to, and its route.
pub async fn number_route(
    state: &AppState,
    number: &str,
) -> Result<Option<(TenantId, Option<Action>)>, AppError> {
    let row: Option<(Option<uuid::Uuid>, Option<Value>)> =
        sqlx::query_as("SELECT tenant_id, route FROM phone_numbers WHERE number = $1")
            .bind(number)
            .fetch_optional(&state.db)
            .await?;
    Ok(row.and_then(|(tenant, route)| {
        let tenant = tenant?;
        let route = route.and_then(|r| match serde_json::from_value::<Action>(r) {
            Ok(a) => Some(a),
            Err(e) => {
                tracing::warn!(%number, error = %e, "number's route is not valid");
                None
            }
        });
        Some((TenantId(tenant), route))
    }))
}
