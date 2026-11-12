//! A caller waiting for a team: hold music or ringing, screen offers (least-called
//! first, `offer_secs` each, or everyone at once), then the accepting staff
//! member's mobile is rung and the two are connected.

use std::{
    collections::HashSet,
    sync::Arc,
    time::{Duration, Instant},
};

use common::{
    ids::{CallId, TenantId},
    AppError,
};
use serde_json::{json, Value};
use tokio::sync::oneshot;
use uuid::Uuid;

use super::{
    billing::{self, Kind},
    bridge::{self, Ended, Hold, Tracks},
    desk::{Busy, Reply},
    ivr::{Action, Media},
    registry::{CallSlot, Stage},
};
use crate::state::AppState;

/// Longest a caller and a staff member stay connected.
const MAX_TALK_SECS: u32 = 3600;

/// A team as the queue needs it.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct Team {
    /// ID.
    pub id: Uuid,
    /// Name.
    pub name: String,
    /// `least_calls` or `ring_all`.
    pub strategy: String,
    /// Seconds a call stays on one person's screen.
    pub offer_secs: i32,
    /// Seconds the accepting person's mobile rings.
    pub phone_ring_secs: i32,
    /// Longest wait before the fallback.
    pub max_wait_secs: i32,
    /// Ring mobiles without the screen offer.
    pub direct_ring: bool,
    /// When nobody takes the call.
    pub fallback: sqlx::types::Json<Action>,
}

/// A team member who can take calls.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct Member {
    /// User ID.
    pub id: Uuid,
    /// Display name.
    pub name: String,
    /// Mobile that rings.
    pub phone: Option<String>,
}

/// Loads a team of the organisation with its active members.
pub async fn load_team(
    state: &AppState,
    tenant: TenantId,
    id: Uuid,
) -> Result<(Team, Vec<Member>), AppError> {
    let team: Team = sqlx::query_as(
        "SELECT id, name, strategy, offer_secs, phone_ring_secs, max_wait_secs, direct_ring, fallback \
         FROM teams WHERE id = $1 AND tenant_id = $2",
    )
    .bind(id)
    .bind(tenant.0)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| AppError::not_found("team not found"))?;
    let members: Vec<Member> = sqlx::query_as(
        "SELECT u.id, u.display_name AS name, u.phone FROM team_members m JOIN users u ON u.id = m.user_id \
         WHERE m.team_id = $1 AND u.active ORDER BY u.display_name",
    )
    .bind(id)
    .fetch_all(&state.db)
    .await?;
    Ok((team, members))
}

/// Connected calls a staff member took today (India time).
pub async fn calls_today(state: &AppState, user: Uuid) -> u32 {
    let n: Result<(i64,), _> = sqlx::query_as(
        "SELECT count(*) FROM calls WHERE user_id = $1 AND connected_at >= \
           (date_trunc('day', now() AT TIME ZONE 'Asia/Kolkata') AT TIME ZONE 'Asia/Kolkata')",
    )
    .bind(user)
    .fetch_one(&state.db)
    .await;
    n.map_or(0, |(n,)| n as u32)
}

/// How the wait ended.
pub enum Outcome {
    /// A staff member talked to the caller; the call is over.
    Talked {
        /// Who.
        user: Uuid,
        /// When they were connected.
        connected: chrono::DateTime<chrono::Utc>,
        /// Both sides' speech.
        tracks: Box<Tracks>,
    },
    /// The caller hung up.
    Gone,
    /// Nobody took the call: do the team's fallback.
    Fallback(Action),
}

/// What the waiting call looks like on staff screens.
pub struct CallInfo {
    /// Caller's number.
    pub caller: String,
    /// The organisation's number that was called.
    pub business_number: String,
    /// The last menu option pressed.
    pub label: Option<String>,
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

async fn record_offer(
    state: &AppState,
    tenant: TenantId,
    call: CallId,
    user: Uuid,
    offered: chrono::DateTime<chrono::Utc>,
    outcome: &str,
    response_ms: Option<i64>,
) {
    let r = sqlx::query(
        "INSERT INTO call_offers (id, tenant_id, call_id, user_id, offered_at, outcome, response_ms) \
         VALUES ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(Uuid::now_v7())
    .bind(tenant.0)
    .bind(call.0)
    .bind(user)
    .bind(offered)
    .bind(outcome)
    .bind(response_ms.map(|v| v as i32))
    .execute(&state.db)
    .await;
    if let Err(e) = r {
        tracing::warn!(%call, error = %e, "could not record an offer");
    }
}

/// Waits for a member of `team` to take the call.
pub async fn run(
    state: &AppState,
    slot: &Arc<CallSlot>,
    team_id: Uuid,
    info: &CallInfo,
    media: &mut Media,
) -> Outcome {
    let tenant = slot.tenant;
    let (team, members) = match load_team(state, tenant, team_id).await {
        Ok(t) => t,
        Err(e) => {
            tracing::warn!(call = %slot.id, team = %team_id, error = %e, "team missing");
            return Outcome::Fallback(Action::Voicemail { prompt: None });
        }
    };
    let fallback = team.fallback.0.clone();
    let allowed = super::auth::org_info(state, tenant)
        .await
        .is_ok_and(|o| o.has("staff_calling"));
    // What the organisation can still pay for, as seconds with staff.
    if !allowed {
        return Outcome::Fallback(fallback);
    }
    // From here the call is held at the staff rate (it replaces the hold
    // taken when the call came in).
    let ceiling = slot.max_duration_secs.clamp(60, MAX_TALK_SECS);
    let Ok(cap) = billing::can_start_call(state, tenant, Kind::Staff, slot.id, ceiling).await
    else {
        return Outcome::Fallback(fallback);
    };
    let talk_limit = Duration::from_secs(u64::from(cap.map_or(ceiling, |c| c.clamp(60, ceiling))));
    let _ = sqlx::query("UPDATE calls SET team_id = $2, queued_at = now() WHERE id = $1")
        .bind(slot.id.0)
        .bind(team.id)
        .execute(&state.db)
        .await;
    slot.set_stage(Stage::now("queue"));
    let mut hold = Hold::start(state, slot.tenant, media).await;
    let deadline = Instant::now() + Duration::from_secs(team.max_wait_secs.max(15) as u64);
    let with_phone: Vec<&Member> = members.iter().filter(|m| m.phone.is_some()).collect();
    let mut tried: HashSet<Uuid> = HashSet::new();
    let details = json!({
        "caller": info.caller,
        "business_number": info.business_number,
        "label": info.label,
        "team": team.name,
        "queued_ms": now_ms(),
    });

    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            tracing::info!(call = %slot.id, team = %team.name, "nobody took the call");
            hold.stop(media).await;
            return Outcome::Fallback(fallback);
        }
        // Who can take it now, best first.
        let ids: Vec<Uuid> = with_phone.iter().map(|m| m.id).collect();
        let free: Vec<(Uuid, String)> = if team.direct_ring {
            let mut list = Vec::new();
            for m in &with_phone {
                if state.desk.is_free(m.id) {
                    let n = match state.desk.calls_today(m.id) {
                        Some(n) => n,
                        None => calls_today(state, m.id).await,
                    };
                    list.push((n, m.id, m.name.clone()));
                }
            }
            list.sort_by_key(|x| x.0);
            list.into_iter().map(|(_, id, name)| (id, name)).collect()
        } else {
            state
                .desk
                .available(&ids)
                .into_iter()
                .map(|c| (c.user, c.name))
                .collect()
        };
        let mut fresh: Vec<(Uuid, String)> = free
            .iter()
            .filter(|(id, _)| !tried.contains(id))
            .cloned()
            .collect();
        if fresh.is_empty() && !free.is_empty() {
            // Everyone had a turn: start another round.
            tried.clear();
            fresh = free;
        }
        if fresh.is_empty() {
            if hold
                .wait(media, tokio::time::sleep(left.min(Duration::from_secs(1))))
                .await
                .is_none()
            {
                return Outcome::Gone;
            }
            continue;
        }

        let chosen: Option<(Uuid, String)> = if team.direct_ring {
            let pick = fresh.swap_remove(0);
            tried.insert(pick.0);
            Some(pick)
        } else {
            let targets: Vec<(Uuid, String)> = if team.strategy == "ring_all" {
                fresh
            } else {
                vec![fresh.swap_remove(0)]
            };
            let secs = (team.offer_secs.max(3) as u64).min(left.as_secs().max(1));
            match offer(
                state,
                slot,
                &targets,
                &details,
                secs as u32,
                &mut hold,
                media,
            )
            .await
            {
                OfferResult::Accepted(u) => Some(u),
                OfferResult::Nobody(asked) => {
                    tried.extend(asked);
                    None
                }
                OfferResult::Gone => return Outcome::Gone,
            }
        };
        let Some((user, name)) = chosen else { continue };
        let phone = with_phone
            .iter()
            .find(|m| m.id == user)
            .and_then(|m| m.phone.clone())
            .unwrap_or_default();
        match connect(
            state, slot, &team, user, &name, &phone, info, talk_limit, &mut hold, media,
        )
        .await
        {
            Connect::Talked { connected, tracks } => {
                return Outcome::Talked {
                    user,
                    connected,
                    tracks,
                };
            }
            Connect::Missed => {
                tried.insert(user);
                slot.set_stage(Stage::now("queue"));
            }
            Connect::Gone => return Outcome::Gone,
        }
    }
}

enum OfferResult {
    Accepted((Uuid, String)),
    /// Nobody accepted; these were asked.
    Nobody(Vec<Uuid>),
    Gone,
}

/// Shows the call on `targets`' screens for `secs`; the first Accept wins.
async fn offer(
    state: &AppState,
    slot: &CallSlot,
    targets: &[(Uuid, String)],
    details: &Value,
    secs: u32,
    hold: &mut Hold,
    media: &mut Media,
) -> OfferResult {
    let offered_at = chrono::Utc::now();
    let started = Instant::now();
    let mut pending: Vec<(Uuid, String, Uuid, oneshot::Receiver<Reply>)> = Vec::new();
    for (user, name) in targets {
        let id = Uuid::now_v7();
        if let Some(rx) = state.desk.offer(*user, slot.id, id, details, secs) {
            pending.push((*user, name.clone(), id, rx));
        }
    }
    if pending.is_empty() {
        return OfferResult::Nobody(targets.iter().map(|t| t.0).collect());
    }
    let mut stage = Stage::now("offered");
    if let [(user, name, _, _)] = pending.as_slice() {
        stage = stage.with_user(*user, name);
    }
    stage.until_ms = Some(now_ms() + i64::from(secs) * 1000);
    slot.set_stage(stage);
    let asked: Vec<Uuid> = pending.iter().map(|p| p.0).collect();

    // Wait for the first Accept, or everyone to decline, or time.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(u64::from(secs));
    let mut accepted: Option<usize> = None;
    let mut declined: Vec<usize> = Vec::new();
    let mut gone = false;
    loop {
        let open: Vec<usize> = (0..pending.len())
            .filter(|i| !declined.contains(i))
            .collect();
        if open.is_empty() {
            break;
        }
        let waiting = futures_util::future::select_all(
            pending
                .iter_mut()
                .enumerate()
                .filter(|(i, _)| open.contains(i))
                .map(|(i, p)| Box::pin(async move { (i, (&mut p.3).await) })),
        );
        match hold
            .wait(media, tokio::time::timeout_at(deadline, waiting))
            .await
        {
            None => {
                gone = true;
                break;
            }
            Some(Err(_)) => break, // time up
            Some(Ok(((i, Ok(Reply::Accept)), _, _))) => {
                accepted = Some(i);
                break;
            }
            Some(Ok(((i, _), _, _))) => declined.push(i),
        }
    }
    let response_ms = Some(started.elapsed().as_millis() as i64);
    for (i, (user, _, offer_id, _)) in pending.iter().enumerate() {
        let (outcome, reason, ms) = if gone {
            ("caller_left", "caller_left", None)
        } else if accepted == Some(i) {
            ("accepted", "accepted", response_ms)
        } else if accepted.is_some() {
            ("taken", "taken", None)
        } else if declined.contains(&i) {
            ("declined", "declined", response_ms)
        } else {
            ("missed", "timeout", None)
        };
        // The winner's screen moves on to the call state instead.
        if accepted != Some(i) {
            state.desk.close_offer(*user, *offer_id, reason);
        }
        record_offer(state, slot.tenant, slot.id, *user, offered_at, outcome, ms).await;
    }
    if gone {
        return OfferResult::Gone;
    }
    match accepted {
        Some(i) => OfferResult::Accepted((pending[i].0, pending[i].1.clone())),
        None => OfferResult::Nobody(asked),
    }
}

enum Connect {
    Talked {
        connected: chrono::DateTime<chrono::Utc>,
        tracks: Box<Tracks>,
    },
    Missed,
    Gone,
}

/// Rings the accepting person's mobile and, once answered, connects them.
#[allow(clippy::too_many_arguments)]
async fn connect(
    state: &AppState,
    slot: &Arc<CallSlot>,
    team: &Team,
    user: Uuid,
    name: &str,
    phone: &str,
    info: &CallInfo,
    talk_limit: Duration,
    hold: &mut Hold,
    media: &mut Media,
) -> Connect {
    let call = slot.id;
    let tenant = slot.tenant;
    // Direct ring reaches people with no screen open: give them a desk
    // entry so they show as busy and are not rung for a second call.
    if state.desk.get(user).is_none() {
        let today = calls_today(state, user).await;
        state.desk.staff(user, tenant, name, today);
    }
    // Another call may have taken them a moment ago (two callers, one
    // team): this call moves on without touching their state.
    if !state.desk.set_busy(
        user,
        Busy::Ringing(call),
        Some(json!({ "call_id": call, "state": "ringing_you", "caller": info.caller })),
    ) {
        return Connect::Missed;
    }
    slot.set_stage(Stage::now("ringing_staff").with_user(user, name));
    let missed = |why: &'static str| {
        let state = state.clone();
        async move {
            state.desk.release(
                user,
                call,
                Some(json!({ "call_id": call, "state": "missed", "reason": why })),
            );
        }
    };
    let leg = match bridge::dial_staff(
        state,
        tenant,
        call,
        user,
        phone,
        &info.business_number,
        team.phone_ring_secs as u32,
    )
    .await
    {
        Ok(l) => l,
        Err(_) => {
            missed("dial_failed").await;
            return Connect::Missed;
        }
    };
    let wait = Duration::from_secs(team.phone_ring_secs.max(10) as u64 + 15);
    let leg_id = leg.id;
    let answered = hold.wait(media, tokio::time::timeout(wait, leg.rx)).await;
    let (mut staff, guard) = match answered {
        Some(Ok(Ok(m))) => m,
        None => {
            bridge::hangup_any(state, leg_id, true).await;
            missed("caller_left").await;
            return Connect::Gone;
        }
        Some(_) => {
            bridge::hangup_any(state, leg_id, true).await;
            record_offer(
                state,
                tenant,
                call,
                user,
                chrono::Utc::now(),
                "phone_missed",
                None,
            )
            .await;
            missed("phone_not_answered").await;
            return Connect::Missed;
        }
    };

    // Connected.
    let connected = chrono::Utc::now();
    state.desk.set_busy(
        user,
        Busy::OnCall(call),
        Some(json!({ "call_id": call, "state": "connected", "caller": info.caller })),
    );
    let _ = sqlx::query(
        "UPDATE calls SET handled_by = 'staff', user_id = $2, connected_at = now(), \
           ivr_secs = EXTRACT(EPOCH FROM (now() - answered_at))::int WHERE id = $1",
    )
    .bind(call.0)
    .bind(user)
    .execute(&state.db)
    .await;
    let whisper = match &info.label {
        Some(l) => format!("{l} call. Connecting."),
        None => "Incoming call. Connecting.".to_owned(),
    };
    if hold
        .wait(
            media,
            bridge::tell(state, tenant, "en-IN", &whisper, &mut staff),
        )
        .await
        .is_none()
    {
        bridge::hangup_any(state, leg_id, true).await;
        drop(guard);
        return Connect::Talked {
            connected,
            tracks: Box::default(),
        };
    }
    hold.stop(media).await;
    slot.set_stage(Stage::now("talking").with_user(user, name));
    let mut tracks = Tracks::live(state, call, connected);
    let (ended, stats) = bridge::relay(media, &mut staff, &mut tracks, talk_limit).await;
    stats.record(state, slot.id).await;
    match ended {
        Ended::Customer => bridge::hangup_any(state, leg_id, true).await,
        Ended::Staff => {
            super::calls::hangup_line(state, slot).await;
            state.calls.remove(leg_id);
        }
        Ended::TimeUp => {
            super::calls::hangup_line(state, slot).await;
            bridge::hangup_any(state, leg_id, true).await;
        }
    }
    drop(guard);
    tracing::info!(%call, staff = %user, ?ended, "staff call ended");
    Connect::Talked {
        connected,
        tracks: Box::new(tracks),
    }
}
