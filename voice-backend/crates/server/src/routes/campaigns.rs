//! `/v1/campaigns`: an agent calls a list of leads (see
//! `services::campaign` for the dialer).

use axum::{
    body::Bytes,
    extract::{Path, Query, State},
    http::StatusCode,
    Json,
};
use chrono::{DateTime, Utc};
use common::{mask::mask_phone, AppError, ErrorCode};
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::{
    error::{ApiError, ApiResult},
    services::{
        auth::{Perm, Principal},
        billing,
        campaign::{self, LeadInput, MAX_ADD, MAX_LEADS},
        contacts::{self, Contact},
    },
    state::AppState,
};

fn parse<T: serde::de::DeserializeOwned>(body: &Bytes) -> Result<T, ApiError> {
    serde_json::from_slice(body)
        .map_err(|e| ApiError(AppError::bad_request(format!("invalid JSON body: {e}"))))
}

fn bad(msg: impl Into<String>) -> ApiError {
    ApiError(AppError::bad_request(msg))
}

#[derive(sqlx::FromRow)]
struct Row {
    id: Uuid,
    name: String,
    agent_id: Option<Uuid>,
    agent_name: Option<String>,
    status: String,
    pause_reason: Option<String>,
    max_attempts: i32,
    retry_gap_mins: i32,
    concurrency: i32,
    simulated: bool,
    created_at: DateTime<Utc>,
    started_at: Option<DateTime<Utc>>,
    finished_at: Option<DateTime<Utc>>,
    counts: Value,
}

const SELECT: &str = "SELECT cp.id, cp.name, cp.agent_id, a.name AS agent_name, cp.status, cp.pause_reason, \
       cp.max_attempts, cp.retry_gap_mins, cp.concurrency, cp.simulated, cp.created_at, cp.started_at, cp.finished_at, \
       (SELECT jsonb_build_object( \
          'total', count(*), \
          'pending', count(*) FILTER (WHERE l.status = 'pending'), \
          'calling', count(*) FILTER (WHERE l.status = 'calling'), \
          'retry', count(*) FILTER (WHERE l.status = 'retry'), \
          'done', count(*) FILTER (WHERE l.status = 'done'), \
          'no_answer', count(*) FILTER (WHERE l.status = 'no_answer'), \
          'failed', count(*) FILTER (WHERE l.status = 'failed'), \
          'skipped', count(*) FILTER (WHERE l.status = 'skipped'), \
          'hot', count(*) FILTER (WHERE l.quality = 'hot'), \
          'warm', count(*) FILTER (WHERE l.quality = 'warm'), \
          'cold', count(*) FILTER (WHERE l.quality = 'cold')) \
        FROM campaign_leads l WHERE l.campaign_id = cp.id) AS counts \
     FROM campaigns cp LEFT JOIN agents a ON a.id = cp.agent_id";

fn row_json(r: Row) -> Value {
    json!({
        "id": r.id,
        "name": r.name,
        "agent_id": r.agent_id,
        "agent_name": r.agent_name,
        "status": r.status,
        "pause_reason": r.pause_reason,
        "max_attempts": r.max_attempts,
        "retry_gap_mins": r.retry_gap_mins,
        "concurrency": r.concurrency,
        "simulated": r.simulated,
        "created_at": r.created_at,
        "started_at": r.started_at,
        "finished_at": r.finished_at,
        "counts": r.counts,
    })
}

async fn fetch(state: &AppState, p: &Principal, id: Uuid) -> Result<Row, ApiError> {
    sqlx::query_as(&format!("{SELECT} WHERE cp.id = $1 AND cp.tenant_id = $2"))
        .bind(id)
        .bind(p.tenant.0)
        .fetch_optional(&state.db)
        .await
        .map_err(AppError::from)?
        .ok_or_else(|| ApiError(AppError::not_found("campaign not found")))
}

/// `GET /v1/campaigns`: newest first, with lead counts by status and quality.
pub async fn list_campaigns(State(state): State<AppState>, p: Principal) -> ApiResult<Json<Value>> {
    let rows: Vec<Row> = sqlx::query_as(&format!(
        "{SELECT} WHERE cp.tenant_id = $1 ORDER BY cp.created_at DESC LIMIT 200"
    ))
    .bind(p.tenant.0)
    .fetch_all(&state.db)
    .await
    .map_err(AppError::from)?;
    Ok(Json(
        json!({ "campaigns": rows.into_iter().map(row_json).collect::<Vec<_>>() }),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CampaignInput {
    name: String,
    agent_id: Uuid,
    #[serde(default)]
    max_attempts: Option<i32>,
    #[serde(default)]
    retry_gap_mins: Option<i32>,
    #[serde(default)]
    concurrency: Option<i32>,
    #[serde(default)]
    simulated: Option<bool>,
}

struct Checked {
    name: String,
    agent_id: Uuid,
    max_attempts: i32,
    retry_gap_mins: i32,
    concurrency: i32,
    simulated: bool,
}

async fn check(state: &AppState, p: &Principal, req: CampaignInput) -> Result<Checked, ApiError> {
    let name = req.name.trim().to_owned();
    if name.is_empty() || name.chars().count() > 100 {
        return Err(bad("`name` must be 1-100 characters"));
    }
    let agent: Option<(Uuid,)> =
        sqlx::query_as("SELECT id FROM agents WHERE id = $1 AND tenant_id = $2")
            .bind(req.agent_id)
            .bind(p.tenant.0)
            .fetch_optional(&state.db)
            .await
            .map_err(AppError::from)?;
    if agent.is_none() {
        return Err(bad("`agent_id` is not one of this organisation's agents"));
    }
    let max_attempts = req.max_attempts.unwrap_or(3);
    if !(1..=5).contains(&max_attempts) {
        return Err(bad("`max_attempts` must be 1-5 (the first call included)"));
    }
    let retry_gap_mins = req.retry_gap_mins.unwrap_or(120);
    if !(10..=1440).contains(&retry_gap_mins) {
        return Err(bad("`retry_gap_mins` must be 10-1440"));
    }
    let concurrency = req.concurrency.unwrap_or(2);
    if !(1..=20).contains(&concurrency) {
        return Err(bad("`concurrency` must be 1-20"));
    }
    let simulated = req.simulated.unwrap_or(false);
    if simulated && !state.config.is_local() {
        return Err(bad("`simulated` campaigns are for local testing only"));
    }
    Ok(Checked {
        name,
        agent_id: req.agent_id,
        max_attempts,
        retry_gap_mins,
        concurrency,
        simulated,
    })
}

/// `POST /v1/campaigns` `{name, agent_id, max_attempts?, retry_gap_mins?,
/// concurrency?}`: a draft campaign; add leads, then start it.
pub async fn create_campaign(
    State(state): State<AppState>,
    p: Principal,
    body: Bytes,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let c = check(&state, &p, parse(&body)?).await?;
    let id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO campaigns (id, tenant_id, name, agent_id, max_attempts, retry_gap_mins, concurrency, simulated, created_by) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
    )
    .bind(id)
    .bind(p.tenant.0)
    .bind(&c.name)
    .bind(c.agent_id)
    .bind(c.max_attempts)
    .bind(c.retry_gap_mins)
    .bind(c.concurrency)
    .bind(c.simulated)
    .bind(p.user_id())
    .execute(&state.db)
    .await
    .map_err(AppError::from)?;
    Ok((
        StatusCode::CREATED,
        Json(row_json(fetch(&state, &p, id).await?)),
    ))
}

/// `GET /v1/campaigns/{id}`.
pub async fn get_campaign(
    State(state): State<AppState>,
    p: Principal,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    Ok(Json(row_json(fetch(&state, &p, id).await?)))
}

/// `PUT /v1/campaigns/{id}`: changes the settings. The agent and tries
/// change only while it is not running; calls at once can change any time.
pub async fn update_campaign(
    State(state): State<AppState>,
    p: Principal,
    Path(id): Path<Uuid>,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    let current = fetch(&state, &p, id).await?;
    let c = check(&state, &p, parse(&body)?).await?;
    if matches!(current.status.as_str(), "done" | "cancelled") {
        return Err(ApiError(AppError::new(
            ErrorCode::Conflict,
            "this campaign has finished",
        )));
    }
    if current.status == "running"
        && (Some(c.agent_id) != current.agent_id
            || c.max_attempts != current.max_attempts
            || c.retry_gap_mins != current.retry_gap_mins)
    {
        return Err(ApiError(AppError::new(
            ErrorCode::Conflict,
            "pause the campaign to change its agent or retries",
        )));
    }
    sqlx::query(
        "UPDATE campaigns SET name = $3, agent_id = $4, max_attempts = $5, retry_gap_mins = $6, concurrency = $7, \
           simulated = $8, updated_at = now() WHERE id = $1 AND tenant_id = $2",
    )
    .bind(id)
    .bind(p.tenant.0)
    .bind(&c.name)
    .bind(c.agent_id)
    .bind(c.max_attempts)
    .bind(c.retry_gap_mins)
    .bind(c.concurrency)
    .bind(c.simulated)
    .execute(&state.db)
    .await
    .map_err(AppError::from)?;
    Ok(Json(row_json(fetch(&state, &p, id).await?)))
}

/// `DELETE /v1/campaigns/{id}`: removes a campaign that is not running, with
/// its leads; the calls it made stay.
pub async fn delete_campaign(
    State(state): State<AppState>,
    p: Principal,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    let current = fetch(&state, &p, id).await?;
    if current.status == "running" {
        return Err(ApiError(AppError::new(
            ErrorCode::Conflict,
            "pause or cancel the campaign first",
        )));
    }
    sqlx::query("DELETE FROM campaigns WHERE id = $1 AND tenant_id = $2")
        .bind(id)
        .bind(p.tenant.0)
        .execute(&state.db)
        .await
        .map_err(AppError::from)?;
    Ok(StatusCode::NO_CONTENT)
}

/// A lead to add: the lead, the contact to link, the contact to save, and
/// its row in `leads`.
type Pending = (campaign::Lead, Option<Uuid>, Option<Contact>, Option<usize>);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AddLeads {
    /// Rows from a file (see `LeadInput`).
    #[serde(default)]
    leads: Vec<Value>,
    /// Also add or merge the file's rows into Contacts.
    #[serde(default)]
    save_to_contacts: bool,
    /// Existing contacts to call.
    #[serde(default)]
    contact_ids: Vec<Uuid>,
    /// Every contact with this tag.
    #[serde(default)]
    tag: Option<String>,
}

/// `POST /v1/campaigns/{id}/leads` `{leads?, save_to_contacts?,
/// contact_ids?, tag?}`: adds leads from a file and/or from Contacts. Each
/// row is checked; bad rows and numbers already in the campaign come back
/// by row number (1 = first of `leads`) and the rest are added.
pub async fn add_leads(
    State(state): State<AppState>,
    p: Principal,
    Path(id): Path<Uuid>,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    let req: AddLeads = parse(&body)?;
    let current = fetch(&state, &p, id).await?;
    if matches!(current.status.as_str(), "done" | "cancelled") {
        return Err(ApiError(AppError::new(
            ErrorCode::Conflict,
            "this campaign has finished; start a new one",
        )));
    }
    if req.leads.len() + req.contact_ids.len() > MAX_ADD {
        return Err(bad(format!(
            "at most {MAX_ADD} leads per request; split the file"
        )));
    }
    let limits = &state.config.limits;
    let mut errors = Vec::new();
    // (lead, contact to link, contact to save, row in `leads`)
    let mut rows: Vec<Pending> = Vec::new();
    for (i, raw) in req.leads.into_iter().enumerate() {
        let lead = serde_json::from_value::<LeadInput>(raw)
            .map_err(|e| e.to_string())
            .and_then(|l| l.clean(limits, true));
        match lead {
            Ok(l) => {
                let contact = req.save_to_contacts.then(|| Contact {
                    phone: l.phone.clone(),
                    name: l.name.clone(),
                    location: l
                        .context
                        .get("location")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    email: None,
                    tags: Vec::new(),
                    notes: l
                        .context
                        .get("notes")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    details: l
                        .context
                        .iter()
                        .filter(|(k, _)| !matches!(k.as_str(), "location" | "notes"))
                        .map(|(k, v)| (k.clone(), v.clone()))
                        .collect(),
                });
                rows.push((l, None, contact, Some(i + 1)));
            }
            Err(e) => errors.push(json!({ "row": i + 1, "error": e })),
        }
    }
    // Contacts picked by id or tag.
    let tag = req
        .tag
        .as_deref()
        .map(|t| t.trim().to_lowercase())
        .filter(|t| !t.is_empty());
    if !req.contact_ids.is_empty() || tag.is_some() {
        type C = (Uuid, String, String, Option<String>, Value);
        let picked: Vec<C> = sqlx::query_as(
            "SELECT id, phone, name, location, details FROM contacts WHERE tenant_id = $1 \
               AND (id = ANY($2) OR ($3::text IS NOT NULL AND $3 = ANY(tags))) LIMIT 20000",
        )
        .bind(p.tenant.0)
        .bind(&req.contact_ids)
        .bind(&tag)
        .fetch_all(&state.db)
        .await
        .map_err(AppError::from)?;
        for (cid, phone, name, location, details) in picked {
            let mut input = LeadInput {
                phone,
                name: Some(name),
                location,
                ..LeadInput::default()
            };
            if let Value::Object(d) = details {
                input.event_date = d
                    .get("event_date")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                input.occasion = d.get("occasion").and_then(Value::as_str).map(str::to_owned);
                input.guests = d.get("guests").and_then(Value::as_str).map(str::to_owned);
                input.details = d
                    .into_iter()
                    .filter(|(k, _)| !matches!(k.as_str(), "event_date" | "occasion" | "guests"))
                    .collect();
            }
            // A contact's stored date may be in any form; a bad one is dropped, not fatal.
            let fallback = LeadInput {
                event_date: None,
                ..input.clone()
            };
            match input
                .clean(limits, false)
                .or_else(|_| fallback.clean(limits, false))
            {
                Ok(l) => rows.push((l, Some(cid), None, None)),
                Err(e) => errors.push(json!({ "contact_id": cid, "error": e })),
            }
        }
    }
    let (count,): (i64,) =
        sqlx::query_as("SELECT count(*) FROM campaign_leads WHERE campaign_id = $1")
            .bind(id)
            .fetch_one(&state.db)
            .await
            .map_err(AppError::from)?;
    if count + rows.len() as i64 > MAX_LEADS {
        return Err(bad(format!("a campaign holds at most {MAX_LEADS} leads")));
    }

    let mut tx = state.db.begin().await.map_err(AppError::from)?;
    let mut added = 0usize;
    let mut saved = 0usize;
    for (lead, mut contact_id, contact, file_row) in rows {
        if let Some(c) = &contact {
            let (cid, _) = contacts::upsert(&mut tx, p.tenant, c, "campaign").await?;
            contact_id = Some(cid);
            saved += 1;
        } else if contact_id.is_none() {
            // Not saved, but linked when the number is already a contact.
            let known: Option<(Uuid,)> =
                sqlx::query_as("SELECT id FROM contacts WHERE tenant_id = $1 AND phone = $2")
                    .bind(p.tenant.0)
                    .bind(&lead.phone)
                    .fetch_optional(&mut *tx)
                    .await
                    .map_err(AppError::from)?;
            contact_id = known.map(|k| k.0);
        }
        let inserted = sqlx::query(
            "INSERT INTO campaign_leads (id, campaign_id, tenant_id, contact_id, phone, name, context) \
             VALUES ($1, $2, $3, $4, $5, $6, $7) ON CONFLICT (campaign_id, phone) DO NOTHING",
        )
        .bind(Uuid::now_v7())
        .bind(id)
        .bind(p.tenant.0)
        .bind(contact_id)
        .bind(&lead.phone)
        .bind(&lead.name)
        .bind(Value::Object(lead.context))
        .execute(&mut *tx)
        .await
        .map_err(AppError::from)?;
        if inserted.rows_affected() == 1 {
            added += 1;
        } else if let Some(row) = file_row {
            errors.push(json!({ "row": row, "error": "already in this campaign" }));
        }
    }
    tx.commit().await.map_err(AppError::from)?;
    sqlx::query("UPDATE campaigns SET updated_at = now() WHERE id = $1")
        .bind(id)
        .execute(&state.db)
        .await
        .map_err(AppError::from)?;
    Ok(Json(
        json!({ "added": added, "saved_to_contacts": saved, "errors": errors }),
    ))
}

/// Query for [`list_leads`].
#[derive(Debug, Deserialize)]
pub struct LeadQuery {
    status: Option<String>,
    quality: Option<String>,
    q: Option<String>,
    limit: Option<i64>,
    offset: Option<i64>,
}

/// `GET /v1/campaigns/{id}/leads?status=&quality=&q=&limit=&offset=`: the
/// leads with their results (up to 5,000 at once, for exports).
pub async fn list_leads(
    State(state): State<AppState>,
    p: Principal,
    Path(id): Path<Uuid>,
    Query(q): Query<LeadQuery>,
) -> ApiResult<Json<Value>> {
    fetch(&state, &p, id).await?;
    let limit = q.limit.unwrap_or(100).clamp(1, 5000);
    let offset = q.offset.unwrap_or(0).max(0);
    let like =
        q.q.as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| {
                format!(
                    "%{}%",
                    s.replace('\\', "\\\\")
                        .replace('%', "\\%")
                        .replace('_', "\\_")
                )
            });
    let filter = "l.campaign_id = $1 AND ($2::text IS NULL OR l.status = $2) AND ($3::text IS NULL OR l.quality = $3) \
                  AND ($4::text IS NULL OR l.name ILIKE $4 OR l.phone LIKE $4 OR l.context->>'location' ILIKE $4)";
    type LeadRow = (
        Uuid,
        Option<Uuid>,
        String,
        String,
        Value,
        String,
        i32,
        Option<DateTime<Utc>>,
        Option<DateTime<Utc>>,
        Option<Uuid>,
        Option<String>,
        Option<String>,
        Option<Value>,
        Option<String>,
        DateTime<Utc>,
    );
    let rows: Vec<LeadRow> = sqlx::query_as(&format!(
        "SELECT l.id, l.contact_id, l.phone, l.name, l.context, l.status, l.attempts, l.next_attempt_at, l.last_attempt_at, \
           l.last_call_id, l.outcome, l.quality, l.result, l.error, l.updated_at \
         FROM campaign_leads l WHERE {filter} \
         ORDER BY CASE l.quality WHEN 'hot' THEN 0 WHEN 'warm' THEN 1 WHEN 'cold' THEN 2 ELSE 3 END, l.updated_at DESC, l.id \
         LIMIT $5 OFFSET $6"
    ))
    .bind(id)
    .bind(&q.status)
    .bind(&q.quality)
    .bind(&like)
    .bind(limit)
    .bind(offset)
    .fetch_all(&state.db)
    .await
    .map_err(AppError::from)?;
    let (total,): (i64,) = sqlx::query_as(&format!(
        "SELECT count(*) FROM campaign_leads l WHERE {filter}"
    ))
    .bind(id)
    .bind(&q.status)
    .bind(&q.quality)
    .bind(&like)
    .fetch_one(&state.db)
    .await
    .map_err(AppError::from)?;
    let full = p.can(Perm::Call);
    Ok(Json(json!({
        "total": total,
        "limit": limit,
        "offset": offset,
        "leads": rows.into_iter().map(|r| json!({
            "id": r.0,
            "contact_id": r.1,
            "phone": if full { r.2 } else { mask_phone(&r.2) },
            "name": r.3,
            "context": r.4,
            "status": r.5,
            "attempts": r.6,
            "next_attempt_at": r.7,
            "last_attempt_at": r.8,
            "last_call_id": r.9,
            "outcome": r.10,
            "quality": r.11,
            "result": r.12,
            "error": r.13,
            "updated_at": r.14,
        })).collect::<Vec<_>>(),
    })))
}

/// `DELETE /v1/campaigns/{id}/leads/{lead}`: removes a lead not yet called.
pub async fn delete_lead(
    State(state): State<AppState>,
    p: Principal,
    Path((id, lead)): Path<(Uuid, Uuid)>,
) -> ApiResult<StatusCode> {
    fetch(&state, &p, id).await?;
    let done = sqlx::query("DELETE FROM campaign_leads WHERE id = $1 AND campaign_id = $2 AND status = 'pending' AND attempts = 0")
        .bind(lead)
        .bind(id)
        .execute(&state.db)
        .await
        .map_err(AppError::from)?;
    if done.rows_affected() == 0 {
        return Err(ApiError(AppError::new(
            ErrorCode::Conflict,
            "only leads not yet called can be removed",
        )));
    }
    Ok(StatusCode::NO_CONTENT)
}

/// The estimate for what is left to call, as JSON.
async fn estimate_json(state: &AppState, p: &Principal, c: &Row) -> Result<Value, ApiError> {
    let leads: (i64,) = sqlx::query_as("SELECT count(*) FROM campaign_leads WHERE campaign_id = $1 AND status IN ('pending', 'retry')")
        .bind(c.id)
        .fetch_one(&state.db)
        .await
        .map_err(AppError::from)?;
    let acct = billing::account(&state.db, p.tenant).await?;
    let (history, max_secs) = match c.agent_id {
        Some(agent) => {
            let h = campaign::agent_history(state, p.tenant, agent).await?;
            let max: Option<(Option<i32>,)> =
                sqlx::query_as("SELECT max_duration_secs FROM agents WHERE id = $1")
                    .bind(agent)
                    .fetch_optional(&state.db)
                    .await
                    .map_err(AppError::from)?;
            (
                Some(h),
                max.and_then(|m| m.0).map_or(
                    i64::from(state.config.pipeline.default_max_duration_secs),
                    i64::from,
                ),
            )
        }
        None => (
            None,
            i64::from(state.config.pipeline.default_max_duration_secs),
        ),
    };
    let e = campaign::estimate(
        &acct.rates,
        leads.0,
        history,
        max_secs,
        i64::from(c.concurrency),
    );
    let available = acct.available_paise();
    let wallet = match available {
        Some(a) if a < e.low_paise => "short",
        Some(a) if a < e.high_paise => "tight",
        _ => "ok",
    };
    let hours = &state.config.call_hours;
    Ok(json!({
        "leads": e.leads,
        "low": billing::inr(e.low_paise),
        "high": billing::inr(e.high_paise),
        "per_answered_call": billing::inr(e.per_answered_paise),
        "answer_rate": { "low": e.answer_low, "high": e.answer_high },
        "talk_secs": { "low": e.talk_low_secs, "high": e.talk_high_secs },
        "from_history": e.from_history,
        "first_round_secs": e.first_round_secs,
        "concurrency": c.concurrency,
        "max_attempts": c.max_attempts,
        "retry_gap_mins": c.retry_gap_mins,
        "rates": { "per_min": acct.rates.ai_per_min, "pulse_secs": acct.rates.pulse_secs, "gst_percent": acct.rates.gst_percent },
        "call_hours": hours.enforced.then(|| json!({ "start": hours.start_hour, "end": hours.end_hour, "timezone": hours.timezone.name() })),
        "available": available.map(billing::inr),
        "wallet": wallet,
    }))
}

/// `GET /v1/campaigns/{id}/estimate`: a low-high cost range for the leads
/// still to call. An estimate only: real calls can cost less or more.
pub async fn estimate(
    State(state): State<AppState>,
    p: Principal,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let c = fetch(&state, &p, id).await?;
    Ok(Json(estimate_json(&state, &p, &c).await?))
}

/// `POST /v1/campaigns/{id}/start`: starts (or resumes) calling. Refused
/// when the balance cannot cover even the low estimate.
pub async fn start(
    State(state): State<AppState>,
    p: Principal,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let c = fetch(&state, &p, id).await?;
    if !matches!(c.status.as_str(), "draft" | "paused") {
        return Err(ApiError(AppError::new(
            ErrorCode::Conflict,
            format!("a {} campaign cannot be started", c.status),
        )));
    }
    if c.agent_id.is_none() {
        return Err(bad("pick an agent for this campaign first"));
    }
    if !c.simulated && (state.plivo().is_none() || state.config.plivo.from_number.is_none()) {
        return Err(ApiError(AppError::new(
            ErrorCode::ProviderNotConfigured,
            "phone calls are not set up on this server (Plivo)",
        )));
    }
    let e = estimate_json(&state, &p, &c).await?;
    if e["leads"] == json!(0) {
        return Err(bad("add leads before starting"));
    }
    if e["wallet"] == "short" {
        return Err(ApiError(AppError::new(
            ErrorCode::InsufficientBalance,
            format!(
                "the balance (₹{:.2}) does not cover even the low estimate (₹{:.2}); add money first",
                e["available"].as_f64().unwrap_or(0.0),
                e["low"].as_f64().unwrap_or(0.0)
            ),
        )));
    }
    sqlx::query(
        "UPDATE campaigns SET status = 'running', pause_reason = NULL, started_at = COALESCE(started_at, now()), \
           updated_at = now() WHERE id = $1 AND tenant_id = $2",
    )
    .bind(id)
    .bind(p.tenant.0)
    .execute(&state.db)
    .await
    .map_err(AppError::from)?;
    Ok(Json(row_json(fetch(&state, &p, id).await?)))
}

/// `POST /v1/campaigns/{id}/pause`: no new calls; calls in progress finish.
pub async fn pause(
    State(state): State<AppState>,
    p: Principal,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let c = fetch(&state, &p, id).await?;
    if c.status != "running" {
        return Err(ApiError(AppError::new(
            ErrorCode::Conflict,
            "the campaign is not running",
        )));
    }
    sqlx::query("UPDATE campaigns SET status = 'paused', pause_reason = NULL, updated_at = now() WHERE id = $1")
        .bind(id)
        .execute(&state.db)
        .await
        .map_err(AppError::from)?;
    Ok(Json(row_json(fetch(&state, &p, id).await?)))
}

/// `POST /v1/campaigns/{id}/cancel`: stops for good; leads not reached yet
/// are skipped, calls in progress finish.
pub async fn cancel(
    State(state): State<AppState>,
    p: Principal,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let c = fetch(&state, &p, id).await?;
    if matches!(c.status.as_str(), "done" | "cancelled") {
        return Err(ApiError(AppError::new(
            ErrorCode::Conflict,
            "the campaign has already finished",
        )));
    }
    let mut tx = state.db.begin().await.map_err(AppError::from)?;
    sqlx::query("UPDATE campaign_leads SET status = 'skipped', next_attempt_at = NULL, updated_at = now() WHERE campaign_id = $1 AND status IN ('pending', 'retry')")
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(AppError::from)?;
    sqlx::query("UPDATE campaigns SET status = 'cancelled', finished_at = now(), updated_at = now() WHERE id = $1")
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(AppError::from)?;
    tx.commit().await.map_err(AppError::from)?;
    Ok(Json(row_json(fetch(&state, &p, id).await?)))
}
