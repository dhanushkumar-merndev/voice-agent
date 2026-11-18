//! Plivo-facing routes: webhooks (signature-checked) and the media WebSocket.
//!
//! Webhooks are form-encoded POSTs signed with `X-Plivo-Signature-V3`;
//! unsigned or wrongly signed requests get 403. The media WebSocket is
//! authenticated with the per-call token embedded in the URL we gave
//! Plivo in the answer XML.

use axum::{
    body::Bytes,
    extract::{ws::WebSocketUpgrade, Path, Query, State},
    http::{header, HeaderMap, StatusCode, Uri},
    response::{IntoResponse, Response},
};
use std::sync::{Arc, Mutex};

use common::{ids::CallId, mask::mask_phone, AppError, ErrorCode};
use serde::Deserialize;
use serde_json::Value;
use subtle::ConstantTimeEq;
use telephony::{signature, xml};

use crate::{
    error::{ApiError, ApiResult},
    services::{
        auth, billing, calls, crm, inbound, ivr, postcall,
        registry::{CallPlan, CallSlot, InboundPlan, Stage},
        util::stream_token,
    },
    state::AppState,
};

/// Parsed, verified webhook parameters.
struct Form(Vec<(String, String)>);

impl Form {
    fn get(&self, key: &str) -> Option<&str> {
        self.0
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
            .filter(|v| !v.is_empty())
    }
}

fn verify(state: &AppState, uri: &Uri, headers: &HeaderMap, body: &[u8]) -> Result<Form, AppError> {
    let params: Vec<(String, String)> = form_urlencoded::parse(body).into_owned().collect();
    let forbidden = |m: &str| AppError::new(ErrorCode::InvalidSignature, m.to_owned());
    let keys = state.live.keys();
    let tokens = keys.plivo_tokens();
    if tokens.is_empty() {
        return Err(forbidden("Plivo is not configured"));
    }
    let header = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
    let (Some(sig), Some(nonce)) = (
        header(signature::SIGNATURE_HEADER),
        header(signature::NONCE_HEADER),
    ) else {
        return Err(forbidden("missing Plivo signature"));
    };
    let path = uri.path_and_query().map_or(uri.path(), |p| p.as_str());
    let url = format!("{}{path}", state.config.public_base_url);
    if tokens
        .iter()
        .any(|t| signature::verify_post(t.expose(), &url, &params, nonce, sig))
    {
        Ok(Form(params))
    } else {
        tracing::warn!(%url, "rejected webhook with invalid Plivo signature");
        Err(forbidden("invalid Plivo signature"))
    }
}

fn xml_response(body: String) -> Response {
    ([(header::CONTENT_TYPE, "application/xml")], body).into_response()
}

/// `POST /plivo/answer/{call_id}`: start recording and connect the media stream.
pub async fn answer(
    State(state): State<AppState>,
    Path(id): Path<CallId>,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Response> {
    let form = verify(&state, &uri, &headers, &body)?;
    let Some(slot) = state.calls.get(id) else {
        tracing::warn!(call = %id, "answer for unknown call; hanging up");
        return Ok(xml_response(xml::hangup()));
    };
    if let Some(uuid) = form.get("CallUUID") {
        slot.set_plivo_uuid(uuid);
        sqlx::query(
            "UPDATE calls SET plivo_call_uuid = $2, status = 'in_progress', answered_at = COALESCE(answered_at, now()) WHERE id = $1",
        )
        .bind(id.0)
        .bind(uuid)
        .execute(&state.db)
        .await
        .map_err(AppError::from)?;
        crm::call_answered(&state, id);

        // Record the whole call. Plivo's default time limit is 60 s.
        if let Some(plivo) = state.plivo() {
            let uuid = uuid.to_owned();
            let callback = format!("{}/plivo/recording/{id}", state.config.public_base_url);
            let limit = slot.max_duration_secs + 60;
            tokio::spawn(async move {
                if let Err(e) = plivo.start_recording(&uuid, limit, &callback).await {
                    tracing::error!(call = %id, error = %e, "could not start recording");
                }
            });
        }
    }
    let ws = calls::stream_url(&state, id);
    let status_cb = format!("{}/plivo/stream-status/{id}", state.config.public_base_url);
    Ok(xml_response(xml::stream_answer(
        &ws,
        &status_cb,
        slot.max_duration_secs + 120,
    )))
}

/// `POST /plivo/ring/{call_id}`: the phone is ringing; prewarm connections.
pub async fn ring(
    State(state): State<AppState>,
    Path(id): Path<CallId>,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<StatusCode> {
    let form = verify(&state, &uri, &headers, &body)?;
    if let Some(slot) = state.calls.get(id) {
        if let Some(uuid) = form.get("CallUUID") {
            slot.set_plivo_uuid(uuid);
        }
        sqlx::query("UPDATE calls SET status = 'ringing', plivo_call_uuid = COALESCE($2, plivo_call_uuid) WHERE id = $1 AND status = 'queued'")
            .bind(id.0)
            .bind(form.get("CallUUID"))
            .execute(&state.db)
            .await
            .map_err(AppError::from)?;
        tokio::spawn(calls::prewarm(state.clone(), slot));
    }
    Ok(StatusCode::OK)
}

/// Maps Plivo's final `CallStatus` to ours.
fn final_status(call_status: Option<&str>) -> &'static str {
    match call_status.unwrap_or_default() {
        "completed" => "completed",
        "busy" => "busy",
        "no-answer" | "timeout" | "cancel" => "no_answer",
        _ => "failed",
    }
}

/// `POST /plivo/hangup/{call_id}`: final status and duration.
pub async fn hangup(
    State(state): State<AppState>,
    Path(id): Path<CallId>,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<StatusCode> {
    let form = verify(&state, &uri, &headers, &body)?;
    call_ended(&state, id, &form).await?;
    Ok(StatusCode::OK)
}

/// `POST /plivo/inbound-hangup`: an inbound call ended (Plivo application
/// hangup URL; the call is found by its CallUUID).
pub async fn inbound_hangup(
    State(state): State<AppState>,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<StatusCode> {
    let form = verify(&state, &uri, &headers, &body)?;
    let Some(uuid) = form.get("CallUUID") else {
        return Ok(StatusCode::OK);
    };
    let row: Option<(uuid::Uuid,)> =
        sqlx::query_as("SELECT id FROM calls WHERE plivo_call_uuid = $1 AND direction = 'inbound'")
            .bind(uuid)
            .fetch_optional(&state.db)
            .await
            .map_err(AppError::from)?;
    match row {
        Some((id,)) => call_ended(&state, CallId(id), &form).await?,
        // Rejected before a call row existed.
        None => tracing::debug!("hangup for an inbound call we did not take"),
    }
    Ok(StatusCode::OK)
}

/// Stores Plivo's final status and duration, charges the call and fetches
/// the phone cost and recording.
async fn call_ended(state: &AppState, id: CallId, form: &Form) -> Result<(), AppError> {
    let status = final_status(form.get("CallStatus"));
    let duration: Option<i32> = form.get("Duration").and_then(|d| d.parse().ok());
    let reason = form
        .get("HangupCauseName")
        .or_else(|| form.get("HangupCause"))
        .or_else(|| form.get("CallStatus"));
    sqlx::query(
        "UPDATE calls SET status = $2, ended_at = COALESCE(ended_at, now()), \
         duration_secs = COALESCE($3, duration_secs, EXTRACT(EPOCH FROM (now() - answered_at))::int), \
         end_reason = COALESCE(end_reason, $4), plivo_call_uuid = COALESCE(plivo_call_uuid, $5) WHERE id = $1",
    )
    .bind(id.0)
    .bind(status)
    .bind(duration)
    .bind(reason)
    .bind(form.get("CallUUID"))
    .execute(&state.db)
    .await?;
    // Plivo's duration is what it bills, so charge from it when it arrives first.
    billing::charge_call(&state.db, id).await;
    // Unanswered calls never stream: drop the slot (and any prewarmed sockets).
    let streaming = state
        .calls
        .get(id)
        .is_some_and(|slot| slot.streaming.load(std::sync::atomic::Ordering::Relaxed));
    if !streaming {
        state.calls.remove(id);
        // A streamed call reports through `postcall` once it is transcribed.
        crm::call_ended(state, id, status, duration);
    }
    if let Some(uuid) = form.get("CallUUID") {
        tokio::spawn(postcall::fetch_telephony_cost(
            state.clone(),
            id,
            uuid.to_owned(),
        ));
        if form.get("AnswerTime").is_some() || duration.is_some_and(|d| d > 0) {
            tokio::spawn(postcall::recording_fallback(
                state.clone(),
                id,
                uuid.to_owned(),
            ));
        }
    }
    tracing::info!(call = %id, %status, reason = ?reason, "call ended (plivo)");
    Ok(())
}

/// The leg and its call, if the leg is still known.
fn leg_of(state: &AppState, leg: CallId) -> Option<(Arc<CallSlot>, CallId)> {
    let slot = state.calls.get(leg)?;
    let parent = match &slot.plan {
        CallPlan::Leg(l) => l.parent,
        _ => return None,
    };
    Some((slot, parent))
}

/// `POST /plivo/leg/answer/{leg}`: a staff member picked up their mobile;
/// connect its audio stream.
pub async fn leg_answer(
    State(state): State<AppState>,
    Path(id): Path<CallId>,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Response> {
    let form = verify(&state, &uri, &headers, &body)?;
    let Some((slot, _)) = leg_of(&state, id) else {
        return Ok(xml_response(xml::hangup()));
    };
    if let Some(uuid) = form.get("CallUUID") {
        slot.set_plivo_uuid(uuid);
    }
    sqlx::query(
        "UPDATE call_legs SET status = 'answered', answered_at = now(), plivo_call_uuid = COALESCE($2, plivo_call_uuid) WHERE id = $1",
    )
    .bind(id.0)
    .bind(form.get("CallUUID"))
    .execute(&state.db)
    .await
    .map_err(AppError::from)?;
    let ws = calls::stream_url(&state, id);
    let status_cb = format!("{}/plivo/stream-status/{id}", state.config.public_base_url);
    Ok(xml_response(xml::stream_answer(
        &ws,
        &status_cb,
        3600 + 120,
    )))
}

/// `POST /plivo/leg/ring/{leg}`: the staff mobile is ringing.
pub async fn leg_ring(
    State(state): State<AppState>,
    Path(id): Path<CallId>,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<StatusCode> {
    let form = verify(&state, &uri, &headers, &body)?;
    if let Some((slot, _)) = leg_of(&state, id) {
        if let Some(uuid) = form.get("CallUUID") {
            slot.set_plivo_uuid(uuid);
        }
    }
    sqlx::query("UPDATE call_legs SET status = 'ringing', plivo_call_uuid = COALESCE($2, plivo_call_uuid) WHERE id = $1 AND status = 'dialing'")
        .bind(id.0)
        .bind(form.get("CallUUID"))
        .execute(&state.db)
        .await
        .map_err(AppError::from)?;
    Ok(StatusCode::OK)
}

/// `POST /plivo/leg/hangup/{leg}`: the staff mobile call ended. Unanswered,
/// the leg is dropped at once so the queue moves on.
pub async fn leg_hangup(
    State(state): State<AppState>,
    Path(id): Path<CallId>,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<StatusCode> {
    let form = verify(&state, &uri, &headers, &body)?;
    let status = match final_status(form.get("CallStatus")) {
        "no_answer" => "no_answer",
        "busy" => "busy",
        "completed" => "completed",
        _ => "failed",
    };
    let duration: Option<i32> = form.get("Duration").and_then(|d| d.parse().ok());
    let parent: Option<(uuid::Uuid,)> = sqlx::query_as(
        "UPDATE call_legs SET status = $2, ended_at = COALESCE(ended_at, now()), duration_secs = COALESCE($3, duration_secs), \
           plivo_call_uuid = COALESCE(plivo_call_uuid, $4) WHERE id = $1 RETURNING call_id",
    )
    .bind(id.0)
    .bind(status)
    .bind(duration)
    .bind(form.get("CallUUID"))
    .fetch_optional(&state.db)
    .await
    .map_err(AppError::from)?;
    let streaming = state
        .calls
        .get(id)
        .is_some_and(|slot| slot.streaming.load(std::sync::atomic::Ordering::Relaxed));
    if !streaming {
        state.calls.remove(id);
    }
    if let (Some((call,)), Some(uuid)) = (parent, form.get("CallUUID")) {
        if duration.is_some_and(|d| d > 0) {
            tokio::spawn(postcall::fetch_leg_cost(
                state.clone(),
                id,
                CallId(call),
                uuid.to_owned(),
            ));
        }
    }
    tracing::info!(leg = %id, %status, "staff leg ended (plivo)");
    Ok(StatusCode::OK)
}

/// Plivo sends numbers without `+` (`918012345678`).
fn e164(raw: &str) -> String {
    let digits: String = raw.chars().filter(char::is_ascii_digit).collect();
    format!("+{digits}")
}

/// Longest inbound call.
const INBOUND_MAX_SECS: u32 = 1800;

/// `POST /plivo/inbound`: someone called one of the organisations' numbers
/// (Plivo application answer URL). Takes the call onto the media stream,
/// where the number's route runs; refused calls are rejected unanswered so
/// nobody is charged.
pub async fn inbound(
    State(state): State<AppState>,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Response> {
    let form = verify(&state, &uri, &headers, &body)?;
    let (Some(to), Some(uuid)) = (form.get("To"), form.get("CallUUID")) else {
        return Ok(xml_response(xml::reject()));
    };
    let number = e164(to);
    let caller = form.get("From").map(e164).unwrap_or_default();
    match take_inbound(&state, &number, &caller, uuid).await {
        Ok(id) => {
            let ws = calls::stream_url(&state, id);
            let status_cb = format!("{}/plivo/stream-status/{id}", state.config.public_base_url);
            // What the organisation can pay for bounds the whole call.
            let max = state
                .calls
                .get(id)
                .map_or(INBOUND_MAX_SECS, |s| s.max_duration_secs);
            Ok(xml_response(xml::stream_answer(&ws, &status_cb, max + 120)))
        }
        Err(why) => {
            tracing::info!(number = %number, caller = %mask_phone(&caller), %why, "inbound call rejected");
            Ok(xml_response(xml::reject()))
        }
    }
}

/// Checks the call may be taken, stores it and registers its session.
/// `Err` says why not (logged; the caller hears busy).
async fn take_inbound(
    state: &AppState,
    number: &str,
    caller: &str,
    uuid: &str,
) -> Result<CallId, String> {
    // Plivo may ask again for a call we already took (a slow first answer):
    // give the same call, never a second one or a busy tone.
    let taken: Option<(uuid::Uuid,)> =
        sqlx::query_as("SELECT id FROM calls WHERE plivo_call_uuid = $1")
            .bind(uuid)
            .fetch_optional(&state.db)
            .await
            .map_err(|e| e.to_string())?;
    if let Some((id,)) = taken {
        return match state.calls.get(CallId(id)) {
            Some(_) => Ok(CallId(id)),
            None => Err("that call has already ended".into()),
        };
    }
    if state.lifecycle.is_draining() {
        return Err("server is shutting down".into());
    }
    // Someone ringing again and again must not run up the organisation's bill.
    if !state.limits.inbound(number, caller) {
        return Err("too many calls from this caller in the last minute".into());
    }
    let (tenant, route) = inbound::number_route(state, number)
        .await
        .map_err(|e| e.to_string())?
        .ok_or("number is not assigned to an organisation")?;
    let route = route.ok_or("number has no route")?;
    let org = auth::org_info(state, tenant)
        .await
        .map_err(|e| e.to_string())?;
    let (feature, kind) = match &route {
        ivr::Action::Agent { .. } => ("ai", billing::Kind::Ai),
        ivr::Action::Team { .. } => ("staff_calling", billing::Kind::Staff),
        _ => ("ivr", billing::Kind::Ivr),
    };
    if !org.has(feature) {
        return Err(format!("feature `{feature}` is off for the organisation"));
    }
    calls::check_concurrency(state, tenant, org.max_concurrent_calls).map_err(|e| e.to_string())?;
    let id = CallId::new();
    let cap = billing::can_start_call(state, tenant, kind, id, INBOUND_MAX_SECS)
        .await
        .map_err(|e| e.to_string())?;
    let hold = state.calls.hold_guard(id);
    let max = cap.map_or(INBOUND_MAX_SECS, |c| c.clamp(10, INBOUND_MAX_SECS));

    sqlx::query(
        "INSERT INTO calls (id, tenant_id, to_number, lead_name, system_prompt, language, max_duration_secs, \
           status, plivo_call_uuid, started_at, answered_at, direction, business_number, handled_by) \
         VALUES ($1, $2, $3, '', '', 'auto', $4, 'in_progress', $5, now(), now(), 'inbound', $6, \
           CASE WHEN $7 THEN 'ai' ELSE 'ivr' END)",
    )
    .bind(id.0)
    .bind(tenant.0)
    .bind(caller)
    .bind(max as i32)
    .bind(uuid)
    .bind(number)
    .bind(matches!(route, ivr::Action::Agent { .. }))
    .execute(&state.db)
    .await
    .map_err(|e| e.to_string())?;
    let mut slot = CallSlot::new(
        id,
        tenant,
        CallPlan::Inbound(InboundPlan {
            business_number: number.to_owned(),
            caller: caller.to_owned(),
            route,
        }),
        max,
        false,
    );
    slot.plivo_uuid = Mutex::new(Some(uuid.to_owned()));
    slot.stage = Mutex::new(Stage::now("menu"));
    let slot = Arc::new(slot);
    state.calls.insert(slot);
    hold.keep();
    if let Some(plivo) = state.plivo() {
        let uuid = uuid.to_owned();
        let callback = format!("{}/plivo/recording/{id}", state.config.public_base_url);
        tokio::spawn(async move {
            if let Err(e) = plivo.start_recording(&uuid, max + 60, &callback).await {
                tracing::error!(call = %id, error = %e, "could not start recording");
            }
        });
    }
    tracing::info!(call = %id, number = %number, caller = %mask_phone(caller), "inbound call taken");
    Ok(id)
}

/// `POST /plivo/recording/{call_id}`: recording ready.
pub async fn recording(
    State(state): State<AppState>,
    Path(id): Path<CallId>,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<StatusCode> {
    let form = verify(&state, &uri, &headers, &body)?;
    // The Record API callback posts one `response` field holding JSON;
    // XML <Record> callbacks use flat `RecordUrl`/`RecordingID` fields.
    let nested: Option<Value> = form
        .get("response")
        .and_then(|r| serde_json::from_str(r).ok());
    let field = |flat: &str, json_key: &str| -> Option<String> {
        form.get(flat).map(str::to_owned).or_else(|| {
            nested
                .as_ref()
                .and_then(|v| v.get(json_key))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        })
    };
    let Some(url) = field("record_url", "record_url").or_else(|| field("RecordUrl", "record_url"))
    else {
        let keys: Vec<&str> = form.0.iter().map(|(k, _)| k.as_str()).collect();
        tracing::warn!(call = %id, ?keys, "recording callback without record_url");
        return Err(ApiError(AppError::bad_request("record_url missing")));
    };
    tracing::info!(call = %id, "recording callback received");
    let recording_id =
        field("recording_id", "recording_id").or_else(|| field("RecordingID", "recording_id"));
    tokio::spawn(postcall::store_recording(
        state.clone(),
        id,
        url,
        recording_id,
    ));
    Ok(StatusCode::OK)
}

/// `POST /plivo/stream-status/{call_id}`: stream lifecycle events (logged).
pub async fn stream_status(
    State(state): State<AppState>,
    Path(id): Path<CallId>,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<StatusCode> {
    let form = verify(&state, &uri, &headers, &body)?;
    tracing::info!(
        call = %id,
        event = ?form.get("Event"),
        reason = ?form.get("StatusReason"),
        "stream status"
    );
    Ok(StatusCode::OK)
}

/// Query of the media WebSocket URL.
#[derive(Deserialize)]
pub struct StreamQuery {
    t: String,
}

/// `GET /plivo/stream/{call_id}?t=<token>`: bidirectional call audio.
pub async fn stream(
    State(state): State<AppState>,
    Path(id): Path<CallId>,
    Query(q): Query<StreamQuery>,
    ws: WebSocketUpgrade,
) -> ApiResult<Response> {
    let expected = stream_token(state.config.api_key.expose(), id);
    if !bool::from(q.t.as_bytes().ct_eq(expected.as_bytes())) {
        return Err(ApiError(AppError::new(
            ErrorCode::InvalidSignature,
            "invalid stream token",
        )));
    }
    let Some(slot) = state.calls.get(id) else {
        return Err(ApiError(AppError::not_found(
            "call not found or already finished",
        )));
    };
    Ok(ws
        .max_message_size(1 << 20)
        .on_upgrade(move |socket| calls::run_media(state, slot, socket)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalises_plivo_numbers() {
        assert_eq!(e164("918012345678"), "+918012345678");
        assert_eq!(e164("+91 80123 45678"), "+918012345678");
    }

    #[test]
    fn maps_final_status() {
        assert_eq!(final_status(Some("completed")), "completed");
        assert_eq!(final_status(Some("busy")), "busy");
        assert_eq!(final_status(Some("no-answer")), "no_answer");
        assert_eq!(final_status(Some("timeout")), "no_answer");
        assert_eq!(final_status(Some("failed")), "failed");
        assert_eq!(final_status(None), "failed");
    }
}
