//! `/v1/calls` and the local-only `/v1/dev/sim-calls`.

use std::time::Duration;

use axum::{
    body::Bytes,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use chrono::{DateTime, Utc};
use common::{ids::CallId, AppError, ErrorCode};
use pipeline::CallCommand;
use serde_json::{json, Value};

use crate::{
    error::{ApiError, ApiResult},
    services::auth::Principal,
    services::{
        billing,
        calls::{self, CreateCall},
        idempotency::{self, Begin},
        registry::CallPlan,
        training::{self, Feedback},
        util::{percentile, sha256_hex},
    },
    state::AppState,
};

fn parse_body<T: serde::de::DeserializeOwned>(body: &[u8]) -> Result<T, AppError> {
    serde_json::from_slice(body)
        .map_err(|e| AppError::bad_request(format!("invalid JSON body: {e}")))
}

/// `POST /v1/calls`: place an outbound call.
pub async fn create_call(
    State(state): State<AppState>,
    p: Principal,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Response> {
    if state.call_limiter.check_key(&p.tenant).is_err() {
        return Err(ApiError(AppError::new(
            ErrorCode::RateLimited,
            "too many call requests; slow down",
        )));
    }
    let req: CreateCall = parse_body(&body)?;
    let key = idempotency::header(&headers)?;
    let claimed = match idempotency::begin(
        &state.db,
        p.tenant,
        "POST /v1/calls",
        key,
        &sha256_hex(&body),
    )
    .await?
    {
        Begin::Replay(status, body) => return Ok((status, Json(body)).into_response()),
        Begin::Fresh(k) => k,
    };
    match calls::create(&state, p.tenant, p.user_id(), req, false).await {
        Ok(slot) => {
            let body = json!({ "call_id": slot.id, "status": "queued" });
            idempotency::finish(&state.db, claimed, StatusCode::CREATED, &body).await;
            Ok((StatusCode::CREATED, Json(body)).into_response())
        }
        Err(e) => {
            idempotency::abandon(&state.db, claimed).await;
            Err(ApiError(e))
        }
    }
}

/// `POST /v1/dev/sim-calls`: a call without Plivo, for `voice-sim` (APP_ENV=local only).
pub async fn create_sim_call(
    State(state): State<AppState>,
    p: Principal,
    body: Bytes,
) -> ApiResult<Response> {
    let mut req: CreateCall = parse_body(&body)?;
    if req.to.trim().is_empty() {
        req.to = "+910000000000".into();
    }
    let slot = calls::create(&state, p.tenant, p.user_id(), req, true).await?;
    let body = json!({
        "call_id": slot.id,
        "stream_url": calls::stream_url(&state, slot.id),
    });
    Ok((StatusCode::CREATED, Json(body)).into_response())
}

#[derive(sqlx::FromRow)]
struct CallRow {
    id: uuid::Uuid,
    status: String,
    to_number: String,
    lead_name: String,
    kb_id: Option<uuid::Uuid>,
    language: String,
    detected_language: Option<String>,
    voice: Option<String>,
    plivo_call_uuid: Option<String>,
    created_at: DateTime<Utc>,
    started_at: Option<DateTime<Utc>>,
    answered_at: Option<DateTime<Utc>>,
    ended_at: Option<DateTime<Utc>>,
    duration_secs: Option<i32>,
    end_reason: Option<String>,
    /// The provider's words when the call could not be placed.
    error_detail: Option<String>,
    /// Lost frames and gaps through the relay (staff calls).
    relay_stats: Option<Value>,
    recording_key: Option<String>,
    extracted_fields: Option<Value>,
    stt_seconds: f64,
    tts_chars: i32,
    llm_usage: Value,
    cost_inr: f64,
    cost_breakdown: Value,
    telephony_cost_inr: Option<f64>,
    telephony_billed_secs: Option<i32>,
    telephony_rate_inr_per_min: Option<f64>,
    agent_id: Option<uuid::Uuid>,
    collect_fields: Value,
    review: Option<Value>,
    rating: Option<i16>,
    rating_note: Option<String>,
    caller_rating: Option<i16>,
    caller_rating_reason: Option<String>,
    charge_paise: Option<i64>,
    charge_breakdown: Option<Value>,
    direction: String,
    business_number: Option<String>,
    handled_by: Option<String>,
    ivr_menu_id: Option<uuid::Uuid>,
    ivr_path: Option<Value>,
    ivr_secs: Option<i32>,
    user_id: Option<uuid::Uuid>,
    connected_at: Option<DateTime<Utc>>,
}

/// What the organisation is charged for a call (GST included): `total` is
/// null until the call has ended and been priced.
fn charge_json(paise: Option<i64>, breakdown: Option<&Value>, ended: bool) -> Value {
    match paise {
        Some(p) => {
            let mut v = breakdown
                .filter(|b| b.is_object())
                .cloned()
                .unwrap_or_else(|| json!({ "lines": [] }));
            v["total"] = json!(billing::inr(p));
            v["pending"] = json!(false);
            v
        }
        None => json!({ "total": null, "pending": ended, "lines": [] }),
    }
}

/// Rounds ₹ to paise precision for display.
fn inr(v: f64) -> f64 {
    (v * 10_000.0).round() / 10_000.0
}

/// The `cost` object of a call: AI services, the phone charge and totals.
fn cost_json(call: &CallRow, gst_percent: f64) -> Value {
    let part = |k: &str| {
        call.cost_breakdown
            .get(k)
            .and_then(Value::as_f64)
            .unwrap_or(0.0)
    };
    let telephony = call.telephony_cost_inr.unwrap_or(0.0);
    let total = call.cost_inr + telephony;
    let minutes = call
        .duration_secs
        .filter(|&d| d > 0)
        .map(|d| f64::from(d) / 60.0);
    json!({
        "currency": "INR",
        "ai": {
            "stt": inr(part("stt")),
            "tts": inr(part("tts")),
            "llm": inr(part("llm")),
            // Part of `llm`: replies cut short (barge-in, hedging) whose
            // usage the provider never reported, estimated from their size.
            "llm_estimated": inr(part("llm_estimated")),
            // Greeting audio synthesized for this call (not yet cached).
            "tts_greeting": inr(part("tts_greeting")),
            "extraction": inr(part("extraction")),
            // Post-call review that suggests lessons.
            "review": inr(part("review")),
            // Post-call batch STT of the caller's turns.
            "stt_retranscribe": inr(part("stt_retranscribe")),
            // Staff calls: both sides transcribed as they speak.
            "stt_staff": inr(part("stt_staff")),
            // Voicemail message transcribed.
            "stt_voicemail": inr(part("stt_voicemail")),
            // IVR menu lines synthesized for this call (not yet cached).
            "tts_ivr": inr(part("tts_ivr")),
            "total": inr(call.cost_inr),
            // Reply characters played from cached audio (not billed by TTS).
            "tts_cached_chars": call.cost_breakdown.get("tts_cached_chars").and_then(Value::as_u64).unwrap_or(0),
        },
        "telephony": {
            "call": call.telephony_cost_inr.map(inr),
            "billed_secs": call.telephony_billed_secs,
            "rate_per_min": call.telephony_rate_inr_per_min,
            // Plivo's call record arrives shortly after hangup.
            // Asked again for two days; after that it is not coming.
            "pending": call.telephony_cost_inr.is_none()
                && call.ended_at.is_some_and(|e| Utc::now() - e < chrono::Duration::days(2)),
            // Paid seconds after the call ended (billing blocks round up).
            "unused_paid_secs": call.telephony_billed_secs.zip(call.duration_secs).map(|(b, d)| (b - d).max(0)),
        },
        "per_minute_excl_gst": minutes.map(|m| inr(total / m)),
        "total_excl_gst": inr(total),
        "gst_percent": gst_percent,
        "total_incl_gst": inr(total * (1.0 + gst_percent / 100.0)),
    })
}

#[derive(sqlx::FromRow)]
struct TurnRow {
    seq: i32,
    role: String,
    text: String,
    live_text: Option<String>,
    language: Option<String>,
    interrupted: bool,
    started_at: DateTime<Utc>,
}

#[derive(sqlx::FromRow, serde::Serialize)]
struct LatencyRow {
    turn_seq: i32,
    speech_end_ms: Option<i32>,
    stt_final_ms: Option<i32>,
    llm_first_token_ms: Option<i32>,
    tts_first_byte_ms: Option<i32>,
    first_audio_sent_ms: Option<i32>,
    spoken_chars: i32,
    cap_triggered: bool,
    llm_model: Option<String>,
    llm_attempts: i16,
}

fn stage(values: impl Iterator<Item = Option<i32>>) -> Value {
    let v: Vec<i64> = values.flatten().map(i64::from).collect();
    json!({ "p50": percentile(&v, 50.0), "p95": percentile(&v, 95.0), "n": v.len() })
}

/// `GET /v1/calls/{id}`: status, transcript, extracted fields, recording, latency, cost.
pub async fn get_call(
    State(state): State<AppState>,
    p: Principal,
    Path(id): Path<CallId>,
) -> ApiResult<Json<Value>> {
    let call: CallRow = sqlx::query_as("SELECT * FROM calls WHERE id = $1 AND tenant_id = $2")
        .bind(id.0)
        .bind(p.tenant.0)
        .fetch_optional(&state.db)
        .await
        .map_err(AppError::from)?
        .ok_or_else(|| AppError::not_found("call not found"))?;
    let lessons: Vec<training::Lesson> = sqlx::query_as(
        "SELECT id, agent_id, call_id, lesson, mistake, source, status, created_at, decided_at \
         FROM agent_lessons WHERE call_id = $1 ORDER BY created_at",
    )
    .bind(id.0)
    .fetch_all(&state.db)
    .await
    .map_err(AppError::from)?;
    let turns: Vec<TurnRow> = sqlx::query_as(
        "SELECT seq, role, text, live_text, language, interrupted, started_at FROM call_turns WHERE call_id = $1 ORDER BY seq",
    )
    .bind(id.0)
    .fetch_all(&state.db)
    .await
    .map_err(AppError::from)?;
    let latency: Vec<LatencyRow> = sqlx::query_as(
        "SELECT turn_seq, speech_end_ms, stt_final_ms, llm_first_token_ms, tts_first_byte_ms, first_audio_sent_ms, \
         spoken_chars, cap_triggered, llm_model, llm_attempts FROM turn_latency WHERE call_id = $1 ORDER BY turn_seq",
    )
    .bind(id.0)
    .fetch_all(&state.db)
    .await
    .map_err(AppError::from)?;
    let appointments: Vec<(DateTime<Utc>, i32, String, String)> = sqlx::query_as(
        "SELECT starts_at, duration_mins, name, status FROM appointments \
         WHERE call_id = $1 ORDER BY starts_at",
    )
    .bind(id.0)
    .fetch_all(&state.db)
    .await
    .map_err(AppError::from)?;
    let followups: Vec<(String, DateTime<Utc>)> = sqlx::query_as(
        "SELECT topic, created_at FROM call_followups WHERE call_id = $1 ORDER BY created_at",
    )
    .bind(id.0)
    .fetch_all(&state.db)
    .await
    .map_err(AppError::from)?;

    let agent_name: Option<(String,)> = match call.agent_id {
        Some(a) => sqlx::query_as("SELECT name FROM agents WHERE id = $1")
            .bind(a)
            .fetch_optional(&state.db)
            .await
            .map_err(AppError::from)?,
        None => None,
    };
    let agent_name = agent_name.map(|(n,)| n);
    let recording_url = match &call.recording_key {
        Some(key) => match state
            .storage
            .presign_get(key, Duration::from_secs(300))
            .await
        {
            Ok(url) => Some(url),
            Err(e) => {
                tracing::warn!(call = %id, error = %e, "could not sign recording URL");
                None
            }
        },
        None => None,
    };

    let staff_name: Option<String> = match call.user_id {
        Some(u) => sqlx::query_as::<_, (String,)>("SELECT display_name FROM users WHERE id = $1")
            .bind(u)
            .fetch_optional(&state.db)
            .await
            .map_err(AppError::from)?
            .map(|(n,)| n),
        None => None,
    };
    let mut out = json!({
    "call_id": call.id,
    "status": call.status,
    "to": call.to_number,
    "lead_name": call.lead_name,
    "agent_id": call.agent_id,
    "agent_name": agent_name,
    // The agent's fields at call time; values land in extracted_fields.custom.
    "collect_fields": call.collect_fields,
    "knowledge_base_id": call.kb_id,
    "language": call.language,
    "detected_language": call.detected_language,
    "voice": call.voice,
    "plivo_call_uuid": call.plivo_call_uuid,
    "created_at": call.created_at,
    "started_at": call.started_at,
    "answered_at": call.answered_at,
    "ended_at": call.ended_at,
    "duration_secs": call.duration_secs,
    "end_reason": call.end_reason,
    "direction": call.direction,
    "business_number": call.business_number,
    "handled_by": call.handled_by.as_deref().unwrap_or("ai"),
    "ivr_menu_id": call.ivr_menu_id,
    "ivr_path": call.ivr_path,
    "ivr_secs": call.ivr_secs,
    "staff_id": call.user_id,
    "staff_name": staff_name,
    "connected_at": call.connected_at,
    "in_progress": state.calls.get(id).is_some(),
    "transcript": turns.iter().map(|t| json!({
        "seq": t.seq,
        "role": t.role,
        "text": t.text,
        "language": t.language,
        "interrupted": t.interrupted,
        // What the realtime STT heard, when re-transcription changed it.
        "live_text": t.live_text,
        "at": t.started_at,
    })).collect::<Vec<_>>(),
    "extracted_fields": call.extracted_fields,
    "follow_ups": followups.iter().map(|(t, at)| json!({ "topic": t, "at": at })).collect::<Vec<_>>(),
    "appointments": appointments.iter().map(|(at, mins, name, status)| json!({
        "starts_at": at, "duration_mins": mins, "name": name, "status": status,
    })).collect::<Vec<_>>(),
    "recording_url": recording_url,
    "recording_url_expires_in_secs": recording_url.as_ref().map(|_| 300),
    "latency": {
        "turns": latency.len(),
        "voice_to_voice_ms": stage(latency.iter().map(|l| l.first_audio_sent_ms)),
        "stt_final_ms": stage(latency.iter().map(|l| l.stt_final_ms)),
        "llm_first_token_ms": stage(latency.iter().map(|l| l.llm_first_token_ms)),
        "tts_first_byte_ms": stage(latency.iter().map(|l| l.tts_first_byte_ms)),
        "per_turn": latency,
    },
    "usage": {
        "stt_seconds": call.stt_seconds,
        "tts_chars": call.tts_chars,
        "llm": call.llm_usage,
    },
    "charge": charge_json(call.charge_paise, call.charge_breakdown.as_ref(), call.ended_at.is_some()),
    // What the reviewer thought, and the lessons it suggested.
    "review": call.review,
    "lessons": lessons,
    "rating": call.rating,
    "rating_note": call.rating_note,
    });
    out["relay_stats"] = json!(call.relay_stats);
    out["caller_rating"] = json!(call.caller_rating);
    out["caller_rating_reason"] = json!(call.caller_rating_reason);
    out["caller_flagged"] = json!(call
        .caller_rating
        .is_some_and(|r| r <= i16::from(crate::services::conduct::FLAG_AT)));
    // What the call really cost (providers, Plivo) is the platform's business.
    if p.is_platform() {
        out["cost"] = cost_json(&call, state.pricing().telephony.gst_percent);
        out["cost_inr"] = json!(inr(call.cost_inr + call.telephony_cost_inr.unwrap_or(0.0)));
        // Raw provider errors can mention the platform's own account.
        out["error_detail"] = json!(call.error_detail);
    } else if let Some(o) = out.as_object_mut() {
        o.remove("usage");
    }
    Ok(Json(out))
}

/// Query for [`list_calls`].
#[derive(Debug, serde::Deserialize)]
pub struct ListQuery {
    /// Page size, 1-200 (default 50).
    limit: Option<i64>,
    /// Rows to skip.
    offset: Option<i64>,
    /// Only calls with this status.
    status: Option<String>,
    /// Only calls placed with this agent.
    agent_id: Option<uuid::Uuid>,
    /// `inbound` or `outbound`.
    direction: Option<String>,
    /// `true`: only callers flagged for abusive language (1-2 stars).
    flagged: Option<bool>,
}

#[derive(sqlx::FromRow)]
struct ListRow {
    id: uuid::Uuid,
    status: String,
    to_number: String,
    lead_name: String,
    language: String,
    detected_language: Option<String>,
    created_at: DateTime<Utc>,
    answered_at: Option<DateTime<Utc>>,
    ended_at: Option<DateTime<Utc>>,
    duration_secs: Option<i32>,
    end_reason: Option<String>,
    cost_inr: f64,
    telephony_cost_inr: Option<f64>,
    interest_level: Option<String>,
    summary: Option<String>,
    appointments: i64,
    v2v_p50: Option<f64>,
    agent_id: Option<uuid::Uuid>,
    agent_name: Option<String>,
    review_score: Option<i16>,
    rating: Option<i16>,
    caller_rating: Option<i16>,
    caller_rating_reason: Option<String>,
    charge_paise: Option<i64>,
    direction: String,
    handled_by: Option<String>,
    ivr_label: Option<String>,
    staff_name: Option<String>,
    total: i64,
}

/// `GET /v1/calls?limit=&offset=&status=`: newest calls first, with phone
/// numbers masked to the last 4 digits.
pub async fn list_calls(
    State(state): State<AppState>,
    p: Principal,
    axum::extract::Query(q): axum::extract::Query<ListQuery>,
) -> ApiResult<Json<Value>> {
    let limit = q.limit.unwrap_or(50).clamp(1, 200);
    let offset = q.offset.unwrap_or(0).max(0);
    let rows: Vec<ListRow> = sqlx::query_as(
        "SELECT c.id, c.status, c.to_number, \
           COALESCE(NULLIF(c.lead_name, ''), c.extracted_fields->>'name', '') AS lead_name, c.language, c.detected_language, \
           c.created_at, c.answered_at, c.ended_at, c.duration_secs, c.end_reason, c.cost_inr, \
           c.telephony_cost_inr, c.extracted_fields->>'interest_level' AS interest_level, \
           c.extracted_fields->>'summary' AS summary, \
           (SELECT count(*) FROM appointments a WHERE a.call_id = c.id) AS appointments, \
           (SELECT percentile_cont(0.5) WITHIN GROUP (ORDER BY l.first_audio_sent_ms) \
              FROM turn_latency l WHERE l.call_id = c.id) AS v2v_p50, \
           c.agent_id, g.name AS agent_name, c.review_score, c.rating, c.caller_rating, c.caller_rating_reason, c.charge_paise, \
           c.direction, c.handled_by, \
           (SELECT e->>'label' FROM jsonb_array_elements(COALESCE(c.ivr_path, '[]'::jsonb)) e \
              WHERE e->>'digit' IS NOT NULL ORDER BY (e->>'at_ms')::int8 DESC LIMIT 1) AS ivr_label, \
           su.display_name AS staff_name, count(*) OVER () AS total \
         FROM calls c LEFT JOIN agents g ON g.id = c.agent_id LEFT JOIN users su ON su.id = c.user_id \
         WHERE c.tenant_id = $1 AND ($2::text IS NULL OR c.status = $2) \
           AND ($5::uuid IS NULL OR c.agent_id = $5) \
           AND ($6::text IS NULL OR c.direction = $6) \
           AND ($7::bool IS NOT TRUE OR c.caller_rating <= 2) \
         ORDER BY c.created_at DESC LIMIT $3 OFFSET $4",
    )
    .bind(p.tenant.0)
    .bind(q.status.as_deref())
    .bind(limit)
    .bind(offset)
    .bind(q.agent_id)
    .bind(q.direction.as_deref())
    .bind(q.flagged)
    .fetch_all(&state.db)
    .await
    .map_err(AppError::from)?;
    let gst = 1.0 + state.pricing().telephony.gst_percent / 100.0;
    let platform = p.is_platform();
    let total = rows.first().map_or(0, |r| r.total);
    Ok(Json(json!({
        "total": total,
        "limit": limit,
        "offset": offset,
        "calls": rows.iter().map(|r| {
            let excl = r.cost_inr + r.telephony_cost_inr.unwrap_or(0.0);
            let mut v = json!({
                "call_id": r.id,
                "status": r.status,
                "to": common::mask::mask_phone(&r.to_number),
                "lead_name": r.lead_name,
                "agent_id": r.agent_id,
                "agent_name": r.agent_name,
                "language": r.language,
                "detected_language": r.detected_language,
                "created_at": r.created_at,
                "answered_at": r.answered_at,
                "ended_at": r.ended_at,
                "duration_secs": r.duration_secs,
                "end_reason": r.end_reason,
                "in_progress": state.calls.get(CallId(r.id)).is_some(),
                "interest_level": r.interest_level,
                "summary": r.summary,
                "appointments": r.appointments,
                "voice_to_voice_p50_ms": r.v2v_p50.map(|v| v.round() as i64),
                "review_score": r.review_score,
                "rating": r.rating,
                "caller_rating": r.caller_rating,
                "caller_rating_reason": r.caller_rating_reason,
                "charge": r.charge_paise.map(billing::inr),
                "charge_pending": r.charge_paise.is_none() && r.ended_at.is_some(),
                "direction": r.direction,
                "handled_by": r.handled_by.as_deref().unwrap_or("ai"),
                "ivr_label": r.ivr_label,
                "staff_name": r.staff_name,
            });
            if platform {
                v["cost_excl_gst"] = json!(inr(excl));
                v["cost_incl_gst"] = json!(inr(excl * gst));
                v["telephony_pending"] = json!(
                    r.telephony_cost_inr.is_none()
                        && r.answered_at.is_some()
                        && r.ended_at.is_some_and(|e| Utc::now() - e < chrono::Duration::days(2))
                );
            }
            v
        }).collect::<Vec<_>>(),
    })))
}

/// Query for [`cost_summary`].
#[derive(Debug, serde::Deserialize)]
pub struct CostQuery {
    /// Month as `YYYY-MM` (India time); defaults to the current month.
    month: Option<String>,
}

#[derive(sqlx::FromRow)]
struct CostTotals {
    calls: i64,
    answered: i64,
    talk_secs: i64,
    stt: f64,
    tts: f64,
    llm: f64,
    extraction: f64,
    stt_retranscribe: f64,
    review: f64,
    tts_greeting: f64,
    tts_ivr: f64,
    stt_voicemail: f64,
    stt_staff: f64,
    ai: f64,
    telephony: f64,
    telephony_pending: i64,
}

/// `GET /v1/costs?month=YYYY-MM`: every cost for a month: AI services,
/// phone charges and the number rent, before and after GST.
pub async fn cost_summary(
    State(state): State<AppState>,
    p: Principal,
    axum::extract::Query(q): axum::extract::Query<CostQuery>,
) -> ApiResult<Json<Value>> {
    let month = q.month.unwrap_or_else(|| {
        Utc::now()
            .with_timezone(&chrono_tz::Asia::Kolkata)
            .format("%Y-%m")
            .to_string()
    });
    let first = chrono::NaiveDate::parse_from_str(&format!("{month}-01"), "%Y-%m-%d")
        .map_err(|_| AppError::bad_request("month must be YYYY-MM"))?;
    let t: CostTotals = sqlx::query_as(
        "SELECT count(*) AS calls, count(answered_at) AS answered, \
           COALESCE(sum(duration_secs), 0)::int8 AS talk_secs, \
           COALESCE(sum((cost_breakdown->>'stt')::float8), 0) AS stt, \
           COALESCE(sum((cost_breakdown->>'tts')::float8), 0) AS tts, \
           COALESCE(sum((cost_breakdown->>'llm')::float8), 0) AS llm, \
           COALESCE(sum((cost_breakdown->>'extraction')::float8), 0) AS extraction, \
           COALESCE(sum((cost_breakdown->>'stt_retranscribe')::float8), 0) AS stt_retranscribe, \
           COALESCE(sum((cost_breakdown->>'review')::float8), 0) AS review, \
           COALESCE(sum((cost_breakdown->>'tts_greeting')::float8), 0) AS tts_greeting, \
           COALESCE(sum((cost_breakdown->>'tts_ivr')::float8), 0) AS tts_ivr, \
           COALESCE(sum((cost_breakdown->>'stt_voicemail')::float8), 0) AS stt_voicemail, \
           COALESCE(sum((cost_breakdown->>'stt_staff')::float8), 0) AS stt_staff, \
           COALESCE(sum(cost_inr), 0) AS ai, \
           COALESCE(sum(telephony_cost_inr), 0) AS telephony, \
           count(*) FILTER (WHERE answered_at IS NOT NULL AND telephony_cost_inr IS NULL) AS telephony_pending \
         FROM calls WHERE tenant_id = $1 \
           AND created_at >= ($2::date)::timestamp AT TIME ZONE 'Asia/Kolkata' \
           AND created_at < (($2::date) + interval '1 month') AT TIME ZONE 'Asia/Kolkata'",
    )
    .bind(p.tenant.0)
    .bind(first)
    .fetch_one(&state.db)
    .await
    .map_err(AppError::from)?;

    let other = super::stats::off_call_spend(
        &state,
        p.tenant,
        "created_at >= ($2::date)::timestamp AT TIME ZONE 'Asia/Kolkata' \
         AND created_at < (($2::date) + interval '1 month') AT TIME ZONE 'Asia/Kolkata'",
        first,
    )
    .await?;
    let rates = &state.pricing().telephony;
    // The platform rents every number it holds, assigned or not.
    let numbers: i64 = sqlx::query_scalar("SELECT count(*) FROM phone_numbers")
        .fetch_one(&state.db)
        .await
        .map_err(AppError::from)?;
    let rental = rates.number_rental_inr_per_month * numbers as f64;
    let total = t.ai + t.telephony + rental + other.total;
    let gst = rates.gst_percent;
    let per_call = |v: f64| (t.answered > 0).then(|| inr(v / t.answered as f64));
    Ok(Json(json!({
        "month": month,
        "currency": "INR",
        "calls": t.calls,
        "answered_calls": t.answered,
        "talk_minutes": inr(t.talk_secs as f64 / 60.0),
        "ai": {
            "stt": inr(t.stt),
            "tts": inr(t.tts),
            "llm": inr(t.llm),
            "extraction": inr(t.extraction),
            "stt_retranscribe": inr(t.stt_retranscribe),
            "review": inr(t.review),
            "tts_greeting": inr(t.tts_greeting),
            "tts_ivr": inr(t.tts_ivr),
            "stt_voicemail": inr(t.stt_voicemail),
            "stt_staff": inr(t.stt_staff),
            // Anything not itemised above, so the parts always add up.
            "other": inr((t.ai - t.stt - t.tts - t.llm - t.extraction - t.stt_retranscribe - t.review
                - t.tts_greeting - t.tts_ivr - t.stt_voicemail - t.stt_staff).max(0.0)),
            "total": inr(t.ai),
        },
        "other": other.json(),
        "telephony": {
            "calls": inr(t.telephony),
            "calls_waiting_for_plivo_cost": t.telephony_pending,
            "number_rental": inr(rental),
            "numbers": numbers,
            "total": inr(t.telephony + rental),
        },
        "total_excl_gst": inr(total),
        "gst_percent": gst,
        "total_incl_gst": inr(total * (1.0 + gst / 100.0)),
        "per_talk_minute_excl_gst": (t.talk_secs > 0).then(|| inr((t.ai + t.telephony) / (t.talk_secs as f64 / 60.0))),
        "per_answered_call_excl_gst": {
            "ai_and_phone": per_call(t.ai + t.telephony),
            "including_number_rental": per_call(total),
        },
    })))
}

/// `POST /v1/calls/{id}/hangup`: end a call.
pub async fn hangup_call(
    State(state): State<AppState>,
    p: Principal,
    Path(id): Path<CallId>,
) -> ApiResult<Response> {
    if let Some(slot) = state.calls.get(id).filter(|s| s.tenant == p.tenant) {
        if slot.command(CallCommand::Hangup) {
            return Ok((
                StatusCode::ACCEPTED,
                Json(json!({ "status": "hangup_requested" })),
            )
                .into_response());
        }
        // Staff calls: end the staff member's mobile leg too.
        let mut ended_leg = false;
        for leg in state.calls.of(p.tenant) {
            if matches!(&leg.plan, CallPlan::Leg(l) if l.staff && l.parent == id) {
                crate::services::bridge::hangup_any(&state, leg.id, false).await;
                ended_leg = true;
            }
        }
        // Not streaming yet: hang up the ringing call, or cancel the
        // request if Plivo has not reported a call UUID yet.
        if let Some(plivo) = &state.plivo() {
            let result = match (slot.plivo_uuid(), slot.request_uuid()) {
                (Some(uuid), _) => Some(plivo.hangup(&uuid).await),
                (None, Some(request)) => Some(plivo.cancel_request(&request).await),
                (None, None) if ended_leg => Some(Ok(())),
                (None, None) => None,
            };
            if let Some(result) = result {
                result.map_err(|e| AppError::new(ErrorCode::ProviderError, e.to_string()))?;
                return Ok((
                    StatusCode::ACCEPTED,
                    Json(json!({ "status": "hangup_requested" })),
                )
                    .into_response());
            }
        }
    }
    let row: Option<(String,)> =
        sqlx::query_as("SELECT status FROM calls WHERE id = $1 AND tenant_id = $2")
            .bind(id.0)
            .bind(p.tenant.0)
            .fetch_optional(&state.db)
            .await
            .map_err(AppError::from)?;
    match row {
        None => Err(ApiError(AppError::not_found("call not found"))),
        Some((status,)) => Err(ApiError(AppError::new(
            ErrorCode::Conflict,
            format!("call is not active (status: {status})"),
        ))),
    }
}

/// `POST /v1/calls/{id}/feedback`: a person rates the call (1 or -1) with an
/// optional note. A bad rating or a note is reviewed again in the
/// background so the note becomes a suggested lesson for the agent.
pub async fn call_feedback(
    State(state): State<AppState>,
    p: Principal,
    Path(id): Path<CallId>,
    body: Bytes,
) -> ApiResult<Response> {
    let feedback: Feedback = parse_body(&body)?;
    if state.calls.get(id).is_some() {
        return Err(ApiError(AppError::new(
            ErrorCode::Conflict,
            "the call is still going; rate it after it ends",
        )));
    }
    training::save_feedback(&state, p.tenant, id, &feedback).await?;
    let handled_by: Option<String> =
        sqlx::query_scalar("SELECT handled_by FROM calls WHERE id = $1 AND tenant_id = $2")
            .bind(id.0)
            .bind(p.tenant.0)
            .fetch_optional(&state.db)
            .await
            .map_err(AppError::from)?
            .flatten();
    // The review is paid for by the platform, so it has the same limit as
    // other such requests; over it, the rating is kept and nothing more.
    let reviewing = training::reviewable(handled_by.as_deref())
        && (feedback.rating < 0 || !feedback.note.trim().is_empty())
        && crate::services::util::check_spend_rate(&state, p.tenant).is_ok();
    if reviewing {
        let state = state.clone();
        tokio::spawn(async move {
            if let Err(e) = training::review(&state, p.tenant, id, Some(&feedback)).await {
                tracing::warn!(call = %id, error = %e, "review with feedback failed");
            }
        });
    }
    Ok((
        StatusCode::ACCEPTED,
        Json(json!({ "status": "saved", "reviewing": reviewing })),
    )
        .into_response())
}

/// `POST /v1/calls/{id}/review`: reviews a finished call again now and
/// returns the score, mistakes and suggested lessons.
pub async fn review_call(
    State(state): State<AppState>,
    p: Principal,
    Path(id): Path<CallId>,
) -> ApiResult<Json<training::Review>> {
    if state.calls.get(id).is_some() {
        return Err(ApiError(AppError::new(
            ErrorCode::Conflict,
            "the call is still going; review it after it ends",
        )));
    }
    crate::services::util::check_spend_rate(&state, p.tenant)?;
    Ok(Json(training::review(&state, p.tenant, id, None).await?))
}
