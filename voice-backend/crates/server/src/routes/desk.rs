//! Staff desk (screens' WebSocket, click-to-call), the live board and
//! teams.

use std::sync::Arc;

use axum::{
    body::Bytes,
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        Path, Query, State,
    },
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use common::{
    ids::{CallId, TenantId},
    AppError, ErrorCode,
};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::{
    error::{ApiError, ApiResult},
    services::{
        auth::{self, Principal},
        billing::{self, Kind},
        bridge::{self, ClickCall},
        desk::{Busy, Reply, Staff},
        hold_sound::{self, HoldSound},
        ivr::{self, Action},
        queue,
        ratelimit::Client,
        registry::{CallPlan, CallSlot, LegPlan},
        util::{check_call_hours, check_destination, is_e164},
    },
    state::AppState,
};

fn parse<T: serde::de::DeserializeOwned>(body: &[u8]) -> Result<T, AppError> {
    serde_json::from_slice(body)
        .map_err(|e| AppError::bad_request(format!("invalid JSON body: {e}")))
}

/// The signed-in person's name and mobile.
async fn me(state: &AppState, p: &Principal) -> Result<(Uuid, String, Option<String>), AppError> {
    let Some(user) = p.user_id() else {
        return Err(AppError::new(
            ErrorCode::Forbidden,
            "sign in as a person to take calls",
        ));
    };
    let (name, phone): (String, Option<String>) =
        sqlx::query_as("SELECT display_name, phone FROM users WHERE id = $1 AND active")
            .bind(user)
            .fetch_optional(&state.db)
            .await?
            .ok_or_else(|| AppError::new(ErrorCode::Forbidden, "this account is not active"))?;
    Ok((user, name, phone))
}

async fn require_staff_calling(state: &AppState, tenant: TenantId) -> Result<(), AppError> {
    let org = auth::org_info(state, tenant).await?;
    if !org.has("staff_calling") {
        return Err(AppError::new(
            ErrorCode::Forbidden,
            "staff calling is not enabled for this organisation",
        ));
    }
    Ok(())
}

/// `POST /v1/desk/ticket`: a one-time ticket (60 s) for the desk
/// WebSocket, with its URL.
pub async fn ticket(State(state): State<AppState>, p: Principal) -> ApiResult<Json<Value>> {
    require_staff_calling(&state, p.tenant).await?;
    let (user, name, phone) = me(&state, &p).await?;
    let t = state.desk.ticket(user, p.tenant, &name);
    Ok(Json(json!({
        "ticket": t,
        "url": format!("{}/desk/ws?ticket={t}", state.config.public_ws_base_url()),
        "expires_in": 60,
        "has_phone": phone.is_some(),
    })))
}

/// Query of the desk WebSocket.
#[derive(Deserialize)]
pub struct WsQuery {
    ticket: String,
}

/// `GET /desk/ws?ticket=`: a staff screen. JSON messages both ways.
pub async fn ws(
    State(state): State<AppState>,
    client: Client,
    Query(q): Query<WsQuery>,
    upgrade: WebSocketUpgrade,
) -> ApiResult<Response> {
    state.limits.refused(client.ip)?;
    let Some((user, tenant, name)) = state.desk.redeem(&q.ticket) else {
        state.limits.wrong_key(client.ip);
        return Err(ApiError(AppError::new(
            ErrorCode::Unauthorized,
            "ticket expired or used; ask for a new one",
        )));
    };
    let today = queue::calls_today(&state, user).await;
    let staff = state.desk.staff(user, tenant, &name, today);
    Ok(upgrade
        .max_message_size(64 * 1024)
        .on_upgrade(move |socket| screen(state, staff, socket)))
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ScreenMsg {
    Online { online: bool },
    Accept { offer_id: Uuid },
    Decline { offer_id: Uuid },
    Ping,
}

async fn screen(state: AppState, staff: Arc<Staff>, socket: WebSocket) {
    let (screen, mut rx) = state.desk.connect(&staff);
    let (mut sink, mut stream) = socket.split();
    let hello = json!({ "type": "hello", "user_id": staff.user, "name": staff.name });
    if sink
        .send(Message::Text(hello.to_string().into()))
        .await
        .is_err()
    {
        state.desk.disconnect(&staff, screen);
        return;
    }
    let mut keepalive = tokio::time::interval(std::time::Duration::from_secs(25));
    keepalive.tick().await;
    loop {
        tokio::select! {
            out = rx.recv() => match out {
                Some(text) => {
                    if sink.send(Message::Text(text.into())).await.is_err() {
                        break;
                    }
                }
                None => break,
            },
            msg = stream.next() => match msg {
                Some(Ok(Message::Text(t))) => match serde_json::from_str::<ScreenMsg>(t.as_str()) {
                    Ok(ScreenMsg::Online { online }) => state.desk.set_online(&staff, online),
                    Ok(ScreenMsg::Accept { offer_id }) => state.desk.reply(&staff, offer_id, Reply::Accept),
                    Ok(ScreenMsg::Decline { offer_id }) => state.desk.reply(&staff, offer_id, Reply::Decline),
                    Ok(ScreenMsg::Ping) => {
                        let _ = sink.send(Message::Text(r#"{"type":"pong"}"#.into())).await;
                    }
                    Err(_) => {
                        let _ = sink.send(Message::Text(r#"{"type":"error","message":"unknown message"}"#.into())).await;
                    }
                },
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                Some(Ok(_)) => {}
            },
            _ = keepalive.tick() => {
                if sink.send(Message::Ping(Bytes::new())).await.is_err() {
                    break;
                }
            }
        }
    }
    state.desk.disconnect(&staff, screen);
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DialBody {
    to: String,
    #[serde(default)]
    name: String,
    /// One of the organisation's numbers; default its first.
    #[serde(default)]
    from: Option<String>,
}

/// `POST /v1/desk/calls` `{to, name?, from?}`: rings the signed-in staff
/// member's mobile, then the customer, and connects them.
pub async fn click_to_call(
    State(state): State<AppState>,
    p: Principal,
    body: Bytes,
) -> ApiResult<(StatusCode, Json<Value>)> {
    if state.call_limiter.check_key(&p.tenant).is_err() {
        return Err(
            AppError::new(ErrorCode::RateLimited, "too many call requests; slow down").into(),
        );
    }
    let req: DialBody = parse(&body)?;
    let to: String = req.to.chars().filter(|c| !c.is_whitespace()).collect();
    if !is_e164(&to) {
        return Err(
            AppError::bad_request("`to` must be an E.164 number like +919876543210").into(),
        );
    }
    check_destination(&state.config.limits, &to, "`to`")?;
    if req.name.chars().count() > 100 {
        return Err(AppError::bad_request("`name` must be at most 100 characters").into());
    }
    if state.lifecycle.is_draining() {
        return Err(AppError::new(ErrorCode::Unavailable, "server is shutting down").into());
    }
    require_staff_calling(&state, p.tenant).await?;
    let (user, name, phone) = me(&state, &p).await?;
    let Some(phone) = phone else {
        return Err(AppError::bad_request(
            "add your mobile number first (account menu → My mobile number); that is the phone we ring",
        )
        .into());
    };
    let org = auth::org_info(&state, p.tenant).await?;
    crate::services::calls::check_concurrency(&state, p.tenant, org.max_concurrent_calls)?;
    check_call_hours(&state.config.call_hours)?;
    if state.plivo().is_none() {
        return Err(
            AppError::new(ErrorCode::ProviderNotConfigured, "Plivo is not configured").into(),
        );
    }
    let from = crate::services::calls::caller_id(&state, p.tenant, req.from.as_deref()).await?;
    let id = CallId::new();
    // What the call may cost is held until it ends; the guard frees it on
    // every early return below.
    let cap = billing::can_start_call(&state, p.tenant, Kind::Staff, id, 3600).await?;
    let hold = state.calls.hold_guard(id);
    let max = cap.map_or(3600, |c| c.clamp(10, 3600));
    // Take the person for this call in one step: a second press, or the
    // app and the dashboard together, must not ring them twice.
    if state.desk.get(user).is_none() {
        let today = queue::calls_today(&state, user).await;
        state.desk.staff(user, p.tenant, &name, today);
    }
    if !state.desk.set_busy(user, Busy::Ringing(id), None) {
        return Err(AppError::new(ErrorCode::Conflict, "you are already on a call").into());
    }
    let stored = sqlx::query(
        "INSERT INTO calls (id, tenant_id, to_number, lead_name, system_prompt, language, max_duration_secs, status, \
           direction, business_number, handled_by, user_id, created_by) \
         VALUES ($1, $2, $3, $4, '', 'auto', $5, 'queued', 'outbound', $6, 'staff', $7, $7)",
    )
    .bind(id.0)
    .bind(p.tenant.0)
    .bind(&to)
    .bind(req.name.trim())
    .bind(max as i32)
    .bind(&from)
    .bind(user)
    .execute(&state.db)
    .await;
    if let Err(e) = stored {
        state.desk.release(user, id, None);
        return Err(AppError::from(e).into());
    }
    let (plan, customer) = LegPlan::new(id, false);
    let slot = Arc::new(CallSlot::new(id, p.tenant, CallPlan::Leg(plan), max, false));
    state.calls.insert(slot.clone());
    hold.keep();
    tokio::spawn(bridge::click_session(
        state.clone(),
        ClickCall {
            slot,
            customer,
            user,
            phone,
            to,
            from,
            ring_secs: 40,
        },
    ));
    Ok((
        StatusCode::ACCEPTED,
        Json(json!({ "call_id": id, "status": "ringing_you" })),
    ))
}

/// `GET /v1/live`: every live call's stage and every staff member's state.
pub async fn live(State(state): State<AppState>, p: Principal) -> ApiResult<Json<Value>> {
    let slots: Vec<Arc<CallSlot>> = state
        .calls
        .of(p.tenant)
        .into_iter()
        .filter(|s| !s.is_staff_leg())
        .collect();
    let ids: Vec<Uuid> = slots.iter().map(|s| s.id.0).collect();
    type Row = (
        Uuid,
        String,
        String,
        String,
        Option<String>,
        Option<chrono::DateTime<chrono::Utc>>,
        Option<String>,
        Option<String>,
    );
    // The board is asked for every second: no live call, no query.
    let rows: Vec<Row> = if ids.is_empty() {
        Vec::new()
    } else {
        sqlx::query_as(
            "SELECT c.id, c.direction, c.to_number, c.lead_name, c.business_number, c.answered_at, g.name, \
               (SELECT e->>'label' FROM jsonb_array_elements(COALESCE(c.ivr_path, '[]'::jsonb)) e \
                  WHERE e->>'digit' IS NOT NULL ORDER BY (e->>'at_ms')::int8 DESC LIMIT 1) \
             FROM calls c LEFT JOIN agents g ON g.id = c.agent_id WHERE c.id = ANY($1) AND c.tenant_id = $2",
        )
        .bind(&ids)
        .bind(p.tenant.0)
        .fetch_all(&state.db)
        .await
        .map_err(AppError::from)?
    };
    let mut calls: Vec<Value> = rows
        .into_iter()
        .filter_map(|r| {
            let slot = slots.iter().find(|s| s.id.0 == r.0)?;
            Some(json!({
                "call_id": r.0,
                "direction": r.1,
                "number": r.2,
                "name": r.3,
                "business_number": r.4,
                "answered_at": r.5,
                "agent_name": r.6,
                "ivr_label": r.7,
                "stage": slot.stage(),
            }))
        })
        .collect();
    calls.sort_by_key(|c| c["stage"]["since_ms"].as_i64());
    Ok(Json(json!({
        "now_ms": chrono::Utc::now().timestamp_millis(),
        "calls": calls,
        "staff": state.desk.snapshot(p.tenant),
    })))
}

// ------------------------------------------------------------------ teams

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TeamBody {
    name: String,
    #[serde(default = "least_calls")]
    strategy: String,
    #[serde(default = "five")]
    offer_secs: i32,
    #[serde(default = "twenty")]
    phone_ring_secs: i32,
    #[serde(default = "ninety")]
    max_wait_secs: i32,
    #[serde(default)]
    direct_ring: bool,
    #[serde(default = "voicemail")]
    fallback: Action,
    #[serde(default)]
    member_ids: Vec<Uuid>,
}

fn least_calls() -> String {
    "least_calls".into()
}
fn five() -> i32 {
    5
}
fn twenty() -> i32 {
    20
}
fn ninety() -> i32 {
    90
}
fn voicemail() -> Action {
    Action::Voicemail { prompt: None }
}

/// Checks a team before it is saved. `platform`: the platform owner is
/// saving it; `existing`: the team being replaced, if any.
async fn check_team(
    state: &AppState,
    tenant: TenantId,
    t: &TeamBody,
    platform: bool,
    existing: Option<Uuid>,
) -> Result<(), AppError> {
    let n = t.name.trim().chars().count();
    if n == 0 || n > 100 {
        return Err(AppError::bad_request("`name` must be 1-100 characters"));
    }
    if !["least_calls", "ring_all"].contains(&t.strategy.as_str()) {
        return Err(AppError::bad_request(
            "`strategy` must be least_calls or ring_all",
        ));
    }
    if !(3..=60).contains(&t.offer_secs) {
        return Err(AppError::bad_request("`offer_secs` must be 3-60"));
    }
    if !(10..=60).contains(&t.phone_ring_secs) {
        return Err(AppError::bad_request("`phone_ring_secs` must be 10-60"));
    }
    if !(15..=600).contains(&t.max_wait_secs) {
        return Err(AppError::bad_request("`max_wait_secs` must be 15-600"));
    }
    if matches!(t.fallback, Action::Team { .. }) {
        return Err(AppError::bad_request(
            "a team's fallback cannot be another team",
        ));
    }
    ivr::validate_action(state, tenant, &t.fallback).await?;
    if t.member_ids.len() > 200 {
        return Err(AppError::bad_request("a team has at most 200 members"));
    }
    // People of this organisation, or the platform owner (who belongs to
    // no organisation but may answer any organisation's calls). Only the
    // platform owner can put themselves in a team: an organisation must
    // not be able to make their phone ring. One already in the team stays
    // when the organisation edits it.
    let found: (i64,) = sqlx::query_as(
        "SELECT count(*) FROM users u WHERE u.id = ANY($1) \
         AND (u.tenant_id = $2 OR (u.tenant_id IS NULL AND u.role = 'super_admin' \
              AND ($3 OR EXISTS (SELECT 1 FROM team_members m \
                                 WHERE m.team_id = $4 AND m.user_id = u.id))))",
    )
    .bind(&t.member_ids)
    .bind(tenant.0)
    .bind(platform)
    .bind(existing)
    .fetch_one(&state.db)
    .await?;
    let mut unique = t.member_ids.clone();
    unique.sort_unstable();
    unique.dedup();
    if found.0 as usize != unique.len() {
        return Err(AppError::bad_request(
            "every member must be a person in this organisation",
        ));
    }
    Ok(())
}

async fn team_json(state: &AppState, tenant: TenantId, id: Uuid) -> Result<Value, AppError> {
    let (team, _) = queue::load_team(state, tenant, id).await?;
    let members: Vec<(Uuid, String, Option<String>, bool)> = sqlx::query_as(
        "SELECT u.id, u.display_name, u.phone, u.active FROM team_members m JOIN users u ON u.id = m.user_id \
         WHERE m.team_id = $1 ORDER BY u.display_name",
    )
    .bind(id)
    .fetch_all(&state.db)
    .await?;
    Ok(json!({
        "id": team.id,
        "name": team.name,
        "strategy": team.strategy,
        "offer_secs": team.offer_secs,
        "phone_ring_secs": team.phone_ring_secs,
        "max_wait_secs": team.max_wait_secs,
        "direct_ring": team.direct_ring,
        "fallback": team.fallback.0,
        "members": members.iter().map(|(id, name, phone, active)| json!({
            "id": id, "name": name, "has_phone": phone.is_some(), "active": active,
        })).collect::<Vec<_>>(),
    }))
}

async fn save_team(
    state: &AppState,
    tenant: TenantId,
    id: Uuid,
    t: &TeamBody,
    new: bool,
) -> Result<(), AppError> {
    let mut tx = state.db.begin().await?;
    let sql = if new {
        "INSERT INTO teams (id, tenant_id, name, strategy, offer_secs, phone_ring_secs, max_wait_secs, direct_ring, fallback) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)"
    } else {
        "UPDATE teams SET name = $3, strategy = $4, offer_secs = $5, phone_ring_secs = $6, max_wait_secs = $7, \
           direct_ring = $8, fallback = $9, updated_at = now() WHERE id = $1 AND tenant_id = $2"
    };
    let done = sqlx::query(sql)
        .bind(id)
        .bind(tenant.0)
        .bind(t.name.trim())
        .bind(&t.strategy)
        .bind(t.offer_secs)
        .bind(t.phone_ring_secs)
        .bind(t.max_wait_secs)
        .bind(t.direct_ring)
        .bind(sqlx::types::Json(&t.fallback))
        .execute(&mut *tx)
        .await?;
    if done.rows_affected() == 0 {
        return Err(AppError::not_found("team not found"));
    }
    sqlx::query("DELETE FROM team_members WHERE team_id = $1")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO team_members (team_id, user_id) SELECT $1, unnest($2::uuid[]) ON CONFLICT DO NOTHING")
        .bind(id)
        .bind(&t.member_ids)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

/// `GET /v1/teams`.
pub async fn list_teams(State(state): State<AppState>, p: Principal) -> ApiResult<Json<Value>> {
    let ids: Vec<(Uuid,)> =
        sqlx::query_as("SELECT id FROM teams WHERE tenant_id = $1 ORDER BY name")
            .bind(p.tenant.0)
            .fetch_all(&state.db)
            .await
            .map_err(AppError::from)?;
    let mut teams = Vec::with_capacity(ids.len());
    for (id,) in ids {
        teams.push(team_json(&state, p.tenant, id).await?);
    }
    Ok(Json(json!({ "teams": teams })))
}

/// `POST /v1/teams`.
pub async fn create_team(
    State(state): State<AppState>,
    p: Principal,
    body: Bytes,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let t: TeamBody = parse(&body)?;
    check_team(&state, p.tenant, &t, p.is_platform(), None).await?;
    let id = Uuid::now_v7();
    save_team(&state, p.tenant, id, &t, true).await?;
    Ok((
        StatusCode::CREATED,
        Json(team_json(&state, p.tenant, id).await?),
    ))
}

/// `PUT /v1/teams/{id}`: replaces the team and its members.
pub async fn update_team(
    State(state): State<AppState>,
    p: Principal,
    Path(id): Path<Uuid>,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    let t: TeamBody = parse(&body)?;
    check_team(&state, p.tenant, &t, p.is_platform(), Some(id)).await?;
    save_team(&state, p.tenant, id, &t, false).await?;
    Ok(Json(team_json(&state, p.tenant, id).await?))
}

/// `DELETE /v1/teams/{id}`: refused while a number or menu sends callers to it.
pub async fn delete_team(
    State(state): State<AppState>,
    p: Principal,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    let target = json!({ "type": "team", "id": id });
    let used: Option<(String,)> = sqlx::query_as(
        "SELECT 'number ' || number FROM phone_numbers WHERE tenant_id = $1 AND route @> $2 \
         UNION ALL SELECT 'menu ' || name FROM ivr_menus WHERE tenant_id = $1 \
           AND (no_input @> $2 OR options @> jsonb_build_array(jsonb_build_object('action', $2))) \
         LIMIT 1",
    )
    .bind(p.tenant.0)
    .bind(&target)
    .fetch_optional(&state.db)
    .await
    .map_err(AppError::from)?;
    if let Some((what,)) = used {
        return Err(AppError::new(
            ErrorCode::Conflict,
            format!("{what} still sends callers to this team"),
        )
        .into());
    }
    let done = sqlx::query("DELETE FROM teams WHERE id = $1 AND tenant_id = $2")
        .bind(id)
        .bind(p.tenant.0)
        .execute(&state.db)
        .await
        .map_err(AppError::from)?;
    if done.rows_affected() == 0 {
        return Err(AppError::not_found("team not found").into());
    }
    Ok(StatusCode::NO_CONTENT)
}

// --- hold sound ---------------------------------------------------------------

/// `GET /v1/hold-sound`: what callers and staff hear while a call connects.
pub async fn get_hold_sound(State(state): State<AppState>, p: Principal) -> ApiResult<Json<Value>> {
    let sound = hold_sound::for_tenant(&state, p.tenant).await;
    Ok(Json(json!({ "hold_sound": sound.as_str() })))
}

#[derive(Deserialize)]
struct SetHoldSound {
    hold_sound: String,
}

/// `PUT /v1/hold-sound` `{hold_sound: "music" | "ringing"}`.
pub async fn set_hold_sound(
    State(state): State<AppState>,
    p: Principal,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    let req: SetHoldSound = parse(&body)?;
    let Some(sound) = HoldSound::parse(&req.hold_sound) else {
        return Err(AppError::bad_request("`hold_sound` must be music or ringing").into());
    };
    sqlx::query("UPDATE tenants SET hold_sound = $2, updated_at = now() WHERE id = $1")
        .bind(p.tenant.0)
        .bind(sound.as_str())
        .execute(&state.db)
        .await
        .map_err(AppError::from)?;
    Ok(Json(json!({ "hold_sound": sound.as_str() })))
}

/// `GET /v1/hold-sound/preview/{sound}`: one loop as a WAV, to listen to.
pub async fn preview_hold_sound(Path(sound): Path<String>) -> ApiResult<Response> {
    let Some(sound) = HoldSound::parse(&sound) else {
        return Err(AppError::new(ErrorCode::NotFound, "no such hold sound").into());
    };
    let wav = audio::wav::mulaw_wav(&sound.clip());
    Ok((
        [
            (header::CONTENT_TYPE, "audio/wav"),
            (header::CACHE_CONTROL, "private, max-age=3600"),
        ],
        wav,
    )
        .into_response())
}
