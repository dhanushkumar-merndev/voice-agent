//! Campaigns: an agent calls a list of leads.
//!
//! Every 5 seconds the dialer:
//! 1. settles leads whose call has ended: a lead who talked is `done` with
//!    what the call found out; one who did not pick up is tried again
//!    `retry_gap_mins` later, until `max_attempts`;
//! 2. inside call hours, places new calls for running campaigns, up to the
//!    campaign's `concurrency` and the organisation's free call slots;
//! 3. marks campaigns with nothing left to do as `done`.
//!
//! Leads are claimed with `FOR UPDATE SKIP LOCKED`, so a restart or a
//! second server never dials anyone twice. Calls are placed through
//! [`calls::create`], so balance holds, limits and caller ID all apply. A
//! campaign pauses itself when the balance runs out or its agent is gone.

use std::time::Duration;

use chrono::{DateTime, NaiveDate, Utc};
use common::{ids::TenantId, AppError, ErrorCode};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::{
    billing::{self, Kind, Rates},
    calls::{self, CreateCall},
    phone,
    util::{check_call_hours, check_destination},
};
use crate::state::AppState;

/// How often the dialer runs.
const TICK: Duration = Duration::from_secs(5);
/// Most leads one campaign may hold.
pub const MAX_LEADS: i64 = 20_000;
/// Most leads added in one request.
pub const MAX_ADD: usize = 5_000;
/// Talk time assumed when the agent has too few calls to go by.
const DEFAULT_TALK_SECS: f64 = 60.0;
/// Calls an agent needs before its own averages are used.
const HISTORY_MIN_CALLS: i64 = 10;

/// A lead as imported.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LeadInput {
    /// Any common way of writing it; stored as E.164.
    pub phone: String,
    /// Name (required: the agent greets them by it).
    #[serde(default)]
    pub name: Option<String>,
    /// City or area.
    #[serde(default)]
    pub location: Option<String>,
    /// `YYYY-MM-DD`, `DD/MM/YYYY` or `DD-MM-YYYY`.
    #[serde(default)]
    pub event_date: Option<String>,
    /// Birthday Party, Wedding…
    #[serde(default)]
    pub occasion: Option<String>,
    /// "11-20"…
    #[serde(default)]
    pub guests: Option<String>,
    /// Free text.
    #[serde(default)]
    pub notes: Option<String>,
    /// Other columns.
    #[serde(default)]
    pub details: Map<String, Value>,
}

/// A checked lead.
#[derive(Debug, Clone, PartialEq)]
pub struct Lead {
    /// E.164.
    pub phone: String,
    /// Name.
    pub name: String,
    /// Location, event date, occasion, guests, notes and other columns.
    pub context: Map<String, Value>,
}

/// `2026-11-27` from `2026-11-27`, `27/11/2026`, `27-11-26` or `27.11.2026`.
pub fn parse_date(raw: &str) -> Option<NaiveDate> {
    let s = raw.trim();
    if let Ok(d) = NaiveDate::parse_from_str(s, "%Y-%m-%d") {
        return Some(d);
    }
    let parts: Vec<&str> = s.split(['/', '-', '.']).collect();
    if let [d, m, y] = parts[..] {
        let (d, m, mut y): (u32, u32, i32) = (d.parse().ok()?, m.parse().ok()?, y.parse().ok()?);
        if y < 100 {
            y += 2000;
        }
        return NaiveDate::from_ymd_opt(y, m, d);
    }
    None
}

fn text(v: Option<String>, max: usize, what: &str) -> Result<Option<String>, String> {
    let Some(v) = v.map(|v| v.trim().to_owned()).filter(|v| !v.is_empty()) else {
        return Ok(None);
    };
    if v.chars().count() > max {
        return Err(format!("{what} is longer than {max} characters"));
    }
    if v.chars().any(|c| c.is_control() && c != '\n') {
        return Err(format!("{what} contains control characters"));
    }
    Ok(Some(v))
}

impl LeadInput {
    /// Checks the lead; the error says what to fix. Rows from a file need a
    /// name; contacts may have none (the agent then greets without one).
    pub fn clean(
        self,
        limits: &common::config::LimitsConfig,
        require_name: bool,
    ) -> Result<Lead, String> {
        let phone = phone::normalize(&self.phone).map_err(str::to_owned)?;
        check_destination(limits, &phone, "phone").map_err(|e| e.public_message())?;
        let name = match text(self.name, 100, "name")? {
            Some(n) => n,
            None if require_name => return Err("name is missing".to_owned()),
            None => String::new(),
        };
        let mut context = Map::new();
        for (key, value, max) in [
            ("location", self.location, 200),
            ("occasion", self.occasion, 100),
            ("guests", self.guests, 50),
            ("notes", self.notes, 2000),
        ] {
            if let Some(v) = text(value, max, key)? {
                context.insert(key.to_owned(), Value::String(v));
            }
        }
        if let Some(d) = text(self.event_date, 40, "event date")? {
            let date = parse_date(&d)
                .ok_or_else(|| format!("event date \"{d}\" is not a date (use dd/mm/yyyy)"))?;
            context.insert("event_date".to_owned(), Value::String(date.to_string()));
        }
        let mut extra = 0;
        for (k, v) in self.details {
            let key = k.trim().to_lowercase().replace([' ', '-'], "_");
            if key.is_empty()
                || key.len() > 60
                || !key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                || context.contains_key(&key)
            {
                continue;
            }
            let value = match v {
                Value::String(s) => s.trim().chars().take(500).collect::<String>(),
                Value::Number(n) => n.to_string(),
                _ => continue,
            };
            if value.is_empty() {
                continue;
            }
            extra += 1;
            if extra > 20 {
                return Err("at most 20 extra columns".to_owned());
            }
            context.insert(key, Value::String(value));
        }
        Ok(Lead {
            phone,
            name,
            context,
        })
    }
}

/// "27 Nov 2026" from "2026-11-27".
fn spoken_date(iso: &str) -> String {
    NaiveDate::parse_from_str(iso, "%Y-%m-%d")
        .map_or_else(|_| iso.to_owned(), |d| d.format("%-d %b %Y").to_string())
}

/// What the agent is told about the lead before the call.
pub fn facts(name: &str, context: &Map<String, Value>) -> String {
    let mut lines = Vec::new();
    if !name.trim().is_empty() {
        lines.push(format!("- Name: {name}"));
    }
    let label = |k: &str| match k {
        "event_date" => "Event date".to_owned(),
        k => {
            let s = k.replace('_', " ");
            let mut c = s.chars();
            c.next()
                .map_or_else(String::new, |f| f.to_uppercase().chain(c).collect())
        }
    };
    for (k, v) in context {
        let Some(v) = v.as_str() else { continue };
        let v = if k == "event_date" {
            spoken_date(v)
        } else {
            v.to_owned()
        };
        lines.push(format!("- {}: {v}", label(k)));
    }
    format!(
        "What our records already say about this lead (from the enquiry they made). Confirm these \
         details instead of asking from scratch, and correct anything that has changed:\n{}",
        lines.join("\n")
    )
}

/// Hot, warm or cold from the call's interest level; a "do not call" or
/// wrong number is cold whatever was said.
pub fn quality(interest: Option<&str>, outcome: Option<&str>) -> Option<&'static str> {
    let o = outcome.unwrap_or("").to_lowercase();
    if o.contains("not call") || o.contains("wrong") || o.contains("not interested") {
        return Some("cold");
    }
    match interest? {
        "high" => Some("hot"),
        "medium" => Some("warm"),
        "low" | "none" => Some("cold"),
        _ => None,
    }
}

/// The call a lead is waiting on, as the database has it.
#[derive(Debug, Clone, Default)]
pub struct CallState {
    /// Final status once ended.
    pub status: String,
    /// When it ended.
    pub ended_at: Option<DateTime<Utc>>,
    /// Extraction still running.
    pub postcall_pending: bool,
    /// The lead spoke.
    pub talked: bool,
}

/// What to do with a `calling` lead.
#[derive(Debug, Clone, PartialEq)]
pub enum Settle {
    /// The call is still on, or its results are still being read.
    Wait,
    /// They talked: keep the results.
    Reached,
    /// Not reached; try again later.
    Retry,
    /// Not reached, and no tries left.
    GiveUp {
        /// `no_answer` or `failed`.
        status: &'static str,
    },
}

/// Why a lead was not reached, in words.
pub fn missed_outcome(call_status: &str) -> &'static str {
    match call_status {
        "busy" => "Busy",
        "no_answer" => "No answer",
        "completed" => "No response",
        _ => "Call failed",
    }
}

/// Decides a `calling` lead's next step.
pub fn decide(call: &CallState, attempts: i32, max_attempts: i32, now: DateTime<Utc>) -> Settle {
    let Some(ended) = call.ended_at else {
        return Settle::Wait;
    };
    // Results are read in the minute after hang-up; never wait forever.
    if call.postcall_pending && now - ended < chrono::Duration::minutes(30) {
        return Settle::Wait;
    }
    if call.talked {
        return Settle::Reached;
    }
    if attempts < max_attempts {
        Settle::Retry
    } else if call.status == "failed" {
        Settle::GiveUp { status: "failed" }
    } else {
        Settle::GiveUp {
            status: "no_answer",
        }
    }
}

/// The low-high cost range shown before a campaign starts.
#[derive(Debug, Clone, PartialEq)]
pub struct Estimate {
    /// Leads still to call.
    pub leads: i64,
    /// Share of leads expected to answer, low and high.
    pub answer_low: f64,
    /// See `answer_low`.
    pub answer_high: f64,
    /// Talk time per answered call, low and high (seconds).
    pub talk_low_secs: i64,
    /// See `talk_low_secs`.
    pub talk_high_secs: i64,
    /// Total, with GST (paise).
    pub low_paise: i64,
    /// See `low_paise`.
    pub high_paise: i64,
    /// One answered call of average length, with GST (paise).
    pub per_answered_paise: i64,
    /// Dialing time for the first round of calls (seconds).
    pub first_round_secs: i64,
    /// Whether the talk time and answer rate come from this agent's calls.
    pub from_history: bool,
}

/// The range for `leads` leads. `history` is this agent's (calls, answered,
/// average talk seconds) when it has enough calls; unanswered calls cost
/// nothing.
pub fn estimate(
    rates: &Rates,
    leads: i64,
    history: Option<(i64, i64, f64)>,
    max_secs: i64,
    concurrency: i64,
) -> Estimate {
    let (rate, talk, from_history) = match history {
        Some((calls, answered, talk)) if calls >= HISTORY_MIN_CALLS && answered > 0 => (
            (answered as f64 / calls as f64).clamp(0.05, 1.0),
            talk.max(15.0),
            true,
        ),
        _ => (0.55, DEFAULT_TALK_SECS, false),
    };
    // Low: fewer answer and talk less. High: most answer within the
    // retries and talk longer, up to the agent's limit.
    let answer_low = (rate * 0.75).clamp(0.05, 0.4);
    let answer_high = (rate + 0.3).min(0.85).max(answer_low);
    let max_secs = max_secs.max(30);
    let talk_low = ((talk * 0.7).round() as i64).clamp(15, max_secs);
    let talk_high = ((talk * 1.6).round() as i64).clamp(talk_low, max_secs);
    let per = |secs| billing::estimate(rates, Kind::Ai, secs);
    let low = (leads as f64 * answer_low * per(talk_low) as f64).round() as i64;
    let high = (leads as f64 * answer_high * per(talk_high) as f64).round() as i64;
    // Each lead: about 30 s of ringing, plus talk for those who answer.
    let per_lead_secs = 30.0 + rate * talk;
    let first_round = (leads as f64 * per_lead_secs / concurrency.max(1) as f64).round() as i64;
    Estimate {
        leads,
        answer_low,
        answer_high,
        talk_low_secs: talk_low,
        talk_high_secs: talk_high,
        low_paise: low,
        high_paise: high,
        per_answered_paise: per(talk.round() as i64),
        first_round_secs: first_round,
        from_history,
    }
}

/// This agent's (calls, answered, average talk seconds) over the last 90 days.
pub async fn agent_history(
    state: &AppState,
    tenant: TenantId,
    agent: Uuid,
) -> Result<(i64, i64, f64), AppError> {
    let row: (i64, i64, Option<f64>) = sqlx::query_as(
        "SELECT count(*), count(*) FILTER (WHERE answered_at IS NOT NULL AND duration_secs > 0), \
           avg(duration_secs) FILTER (WHERE answered_at IS NOT NULL AND duration_secs > 0)::float8 \
         FROM calls WHERE tenant_id = $1 AND agent_id = $2 AND ended_at IS NOT NULL \
           AND created_at > now() - interval '90 days'",
    )
    .bind(tenant.0)
    .bind(agent)
    .fetch_one(&state.db)
    .await?;
    Ok((row.0, row.1, row.2.unwrap_or(DEFAULT_TALK_SECS)))
}

/// Starts the dialer loop.
pub fn spawn(state: &AppState) {
    let s = state.clone();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(TICK);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tick.tick().await;
            if s.lifecycle.is_draining() {
                continue;
            }
            if let Err(e) = run_once(&s).await {
                tracing::warn!(error = %e, "campaign dialer");
            }
        }
    });
}

/// One pass of the dialer (public for tests).
pub async fn run_once(state: &AppState) -> Result<(), AppError> {
    settle(state).await?;
    dial(state).await?;
    sqlx::query(
        "UPDATE campaigns SET status = 'done', finished_at = now(), updated_at = now() \
         WHERE status = 'running' AND NOT EXISTS (SELECT 1 FROM campaign_leads l \
           WHERE l.campaign_id = campaigns.id AND l.status IN ('pending', 'retry', 'calling'))",
    )
    .execute(&state.db)
    .await?;
    Ok(())
}

#[derive(sqlx::FromRow)]
struct Calling {
    id: Uuid,
    tenant_id: Uuid,
    contact_id: Option<Uuid>,
    attempts: i32,
    max_attempts: i32,
    retry_gap_mins: i32,
    campaign_status: String,
    last_attempt_at: Option<DateTime<Utc>>,
    call_id: Option<Uuid>,
    call_status: Option<String>,
    ended_at: Option<DateTime<Utc>>,
    postcall_pending: Option<bool>,
    talked: Option<bool>,
    extracted: Option<Value>,
    duration_secs: Option<i32>,
    end_reason: Option<String>,
}

/// Settles leads whose call is over.
async fn settle(state: &AppState) -> Result<(), AppError> {
    let rows: Vec<Calling> = sqlx::query_as(
        "SELECT l.id, l.tenant_id, l.contact_id, l.attempts, cp.max_attempts, cp.retry_gap_mins, cp.status AS campaign_status, l.last_attempt_at, \
           c.id AS call_id, c.status AS call_status, c.ended_at, c.postcall_pending, \
           EXISTS (SELECT 1 FROM call_turns t WHERE t.call_id = c.id AND t.role = 'user') AS talked, \
           c.extracted_fields AS extracted, c.duration_secs, c.end_reason \
         FROM campaign_leads l JOIN campaigns cp ON cp.id = l.campaign_id \
         LEFT JOIN calls c ON c.id = l.last_call_id \
         WHERE l.status = 'calling' ORDER BY l.last_attempt_at LIMIT 500",
    )
    .fetch_all(&state.db)
    .await?;
    let now = Utc::now();
    for r in rows {
        let Some(call_id) = r.call_id else {
            // Claimed but never dialed (the server stopped in between):
            // the try did not happen.
            if r.last_attempt_at
                .is_none_or(|t| now - t > chrono::Duration::minutes(5))
            {
                sqlx::query(
                    "UPDATE campaign_leads SET status = CASE WHEN attempts > 1 THEN 'retry' ELSE 'pending' END, \
                       attempts = greatest(attempts - 1, 0), updated_at = now() WHERE id = $1 AND status = 'calling'",
                )
                .bind(r.id)
                .execute(&state.db)
                .await?;
            }
            continue;
        };
        let call = CallState {
            status: r.call_status.clone().unwrap_or_default(),
            ended_at: r.ended_at,
            postcall_pending: r.postcall_pending.unwrap_or(false),
            talked: r.talked.unwrap_or(false),
        };
        match decide(&call, r.attempts, r.max_attempts, now) {
            Settle::Wait => {}
            Settle::Reached => reached(state, &r, call_id).await?,
            Settle::Retry => {
                // A cancelled campaign tries nobody again.
                let cancelled = r.campaign_status == "cancelled";
                sqlx::query(
                    "UPDATE campaign_leads SET status = CASE WHEN $4 THEN 'skipped' ELSE 'retry' END, outcome = $2, \
                       next_attempt_at = CASE WHEN $4 THEN NULL ELSE now() + make_interval(mins => $3) END, updated_at = now() \
                     WHERE id = $1 AND status = 'calling'",
                )
                .bind(r.id)
                .bind(missed_outcome(&call.status))
                .bind(r.retry_gap_mins)
                .bind(cancelled)
                .execute(&state.db)
                .await?;
            }
            Settle::GiveUp { status } => {
                sqlx::query(
                    "UPDATE campaign_leads SET status = $2, outcome = $3, quality = NULL, error = $4, \
                       next_attempt_at = NULL, updated_at = now() WHERE id = $1 AND status = 'calling'",
                )
                .bind(r.id)
                .bind(status)
                .bind(missed_outcome(&call.status))
                .bind(r.end_reason.as_deref().filter(|_| status == "failed"))
                .execute(&state.db)
                .await?;
            }
        }
    }
    Ok(())
}

/// A lead who talked: keep what the call found out, and fill the gaps of
/// their contact.
async fn reached(state: &AppState, r: &Calling, call_id: Uuid) -> Result<(), AppError> {
    let x = r.extracted.clone().unwrap_or(Value::Null);
    let custom = x
        .get("custom")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let get = |k: &str| custom.get(k).filter(|v| !v.is_null()).cloned();
    let interest = x.get("interest_level").and_then(Value::as_str);
    let outcome = get(super::crm::OUTCOME_FIELD)
        .and_then(|v| v.as_str().map(str::to_owned))
        .or_else(|| {
            interest.map(|i| match i {
                "high" | "medium" => "Interested".to_owned(),
                _ => "Not interested".to_owned(),
            })
        })
        .unwrap_or_else(|| "Talked".to_owned());
    let name = get("name").or_else(|| x.get("name").filter(|v| !v.is_null()).cloned());
    let location = get("location")
        .or_else(|| get("city"))
        .or_else(|| get("area"));
    let result = json!({
        "call_id": call_id,
        "name": name,
        "location": location,
        "event_date": get("event_date"),
        "occasion": get("occasion"),
        "guests": get("guests"),
        "summary": x.get("summary"),
        "interest_level": interest,
        "duration_secs": r.duration_secs,
        "fields": custom,
    });
    let quality = quality(interest, Some(&outcome));
    sqlx::query(
        "UPDATE campaign_leads SET status = 'done', outcome = $2, quality = $3, result = $4, \
           next_attempt_at = NULL, error = NULL, updated_at = now() WHERE id = $1 AND status = 'calling'",
    )
    .bind(r.id)
    .bind(&outcome)
    .bind(quality)
    .bind(&result)
    .execute(&state.db)
    .await?;
    if let Some(contact) = r.contact_id {
        // Only empty fields are filled; what people typed is kept.
        let mut details = Map::new();
        for k in ["event_date", "occasion", "guests"] {
            if let Some(Value::String(v)) = result.get(k) {
                details.insert(k.to_owned(), Value::String(v.clone()));
            }
        }
        sqlx::query(
            "UPDATE contacts SET name = CASE WHEN name = '' THEN COALESCE($3, '') ELSE name END, \
               location = COALESCE(location, $4), details = $5 || details, updated_at = now() \
             WHERE id = $1 AND tenant_id = $2",
        )
        .bind(contact)
        .bind(r.tenant_id)
        .bind(result.get("name").and_then(Value::as_str))
        .bind(result.get("location").and_then(Value::as_str))
        .bind(Value::Object(details))
        .execute(&state.db)
        .await?;
    }
    Ok(())
}

#[derive(sqlx::FromRow)]
struct Running {
    id: Uuid,
    tenant_id: Uuid,
    agent_id: Option<Uuid>,
    concurrency: i32,
    simulated: bool,
    created_by: Option<Uuid>,
    calling: i64,
    max_concurrent_calls: i32,
}

#[derive(sqlx::FromRow)]
struct Claimed {
    id: Uuid,
    phone: String,
    name: String,
    context: Value,
    attempts: i32,
}

async fn pause(state: &AppState, campaign: Uuid, reason: &str) -> Result<(), AppError> {
    sqlx::query("UPDATE campaigns SET status = 'paused', pause_reason = $2, updated_at = now() WHERE id = $1 AND status = 'running'")
        .bind(campaign)
        .bind(reason)
        .execute(&state.db)
        .await?;
    tracing::warn!(%campaign, reason, "campaign paused");
    Ok(())
}

/// Puts a claimed lead back as it was: the try did not happen.
async fn put_back(state: &AppState, lead: Uuid) -> Result<(), AppError> {
    sqlx::query(
        "UPDATE campaign_leads SET status = CASE WHEN attempts > 1 THEN 'retry' ELSE 'pending' END, \
           attempts = greatest(attempts - 1, 0), updated_at = now() WHERE id = $1 AND status = 'calling'",
    )
    .bind(lead)
    .execute(&state.db)
    .await?;
    Ok(())
}

/// Places calls for running campaigns.
async fn dial(state: &AppState) -> Result<(), AppError> {
    let campaigns: Vec<Running> = sqlx::query_as(
        "SELECT cp.id, cp.tenant_id, cp.agent_id, cp.concurrency, cp.simulated, cp.created_by, \
           (SELECT count(*) FROM campaign_leads l WHERE l.campaign_id = cp.id AND l.status = 'calling') AS calling, \
           t.max_concurrent_calls \
         FROM campaigns cp JOIN tenants t ON t.id = cp.tenant_id \
         WHERE cp.status = 'running' ORDER BY cp.started_at",
    )
    .fetch_all(&state.db)
    .await?;
    let in_hours = check_call_hours(&state.config.call_hours).is_ok();
    for c in campaigns {
        if !c.simulated && !in_hours {
            continue;
        }
        let Some(agent) = c.agent_id else {
            pause(
                state,
                c.id,
                "The campaign's agent was deleted. Pick another agent, then resume.",
            )
            .await?;
            continue;
        };
        let tenant = TenantId(c.tenant_id);
        let org_free = if c.max_concurrent_calls > 0 {
            i64::from(c.max_concurrent_calls) - state.calls.count_for(tenant) as i64
        } else {
            i64::MAX
        };
        let slots = (i64::from(c.concurrency) - c.calling).min(org_free);
        if slots <= 0 {
            continue;
        }
        let mut tx = state.db.begin().await?;
        let claimed: Vec<Claimed> = sqlx::query_as(
            "UPDATE campaign_leads SET status = 'calling', attempts = attempts + 1, last_attempt_at = now(), \
               last_call_id = NULL, updated_at = now() \
             WHERE id IN (SELECT id FROM campaign_leads WHERE campaign_id = $1 AND status IN ('pending', 'retry') \
               AND (next_attempt_at IS NULL OR next_attempt_at <= now()) \
               ORDER BY COALESCE(next_attempt_at, created_at), id LIMIT $2 FOR UPDATE SKIP LOCKED) \
             RETURNING id, phone, name, context, attempts",
        )
        .bind(c.id)
        .bind(slots)
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;

        for (i, lead) in claimed.iter().enumerate() {
            match place(state, &c, agent, lead).await {
                Ok(()) => {}
                Err(e) => {
                    let code = e.code();
                    let stop = match code {
                        ErrorCode::InsufficientBalance => {
                            pause(
                                state,
                                c.id,
                                "The balance ran out. Add money, then resume the campaign.",
                            )
                            .await?;
                            true
                        }
                        ErrorCode::ProviderNotConfigured | ErrorCode::Forbidden => {
                            pause(state, c.id, &e.public_message()).await?;
                            true
                        }
                        ErrorCode::NotFound => {
                            pause(state, c.id, "The campaign's agent was not found. Pick another agent, then resume.").await?;
                            true
                        }
                        // Full for now, outside hours, or shutting down: try again next tick.
                        ErrorCode::RateLimited
                        | ErrorCode::OutsideCallHours
                        | ErrorCode::Unavailable => true,
                        _ => false,
                    };
                    if stop {
                        for l in &claimed[i..] {
                            put_back(state, l.id).await?;
                        }
                        break;
                    }
                    // This lead's own problem (a number that cannot be
                    // dialled, Plivo refusing it): counts as a try.
                    let max: (i32, i32) = sqlx::query_as(
                        "SELECT max_attempts, retry_gap_mins FROM campaigns WHERE id = $1",
                    )
                    .bind(c.id)
                    .fetch_one(&state.db)
                    .await?;
                    let bad_request = code == ErrorCode::BadRequest;
                    sqlx::query(
                        "UPDATE campaign_leads SET status = CASE WHEN $3 OR attempts >= $4 THEN 'failed' ELSE 'retry' END, \
                           next_attempt_at = CASE WHEN $3 OR attempts >= $4 THEN NULL ELSE now() + make_interval(mins => $5) END, \
                           outcome = 'Call failed', error = $2, updated_at = now() WHERE id = $1 AND status = 'calling'",
                    )
                    .bind(lead.id)
                    .bind(e.public_message())
                    .bind(bad_request)
                    .bind(max.0)
                    .bind(max.1)
                    .execute(&state.db)
                    .await?;
                }
            }
        }
    }
    Ok(())
}

/// Places one lead's call and links it to the lead.
async fn place(state: &AppState, c: &Running, agent: Uuid, lead: &Claimed) -> Result<(), AppError> {
    let context = lead.context.as_object().cloned().unwrap_or_default();
    let req: CreateCall = serde_json::from_value(json!({
        "to": lead.phone,
        "lead_name": if lead.name.trim().is_empty() { "there" } else { lead.name.trim() },
        "agent_id": agent,
        "system_prompt": facts(&lead.name, &context),
    }))
    .map_err(|e| AppError::Internal(format!("campaign call request: {e}")))?;
    let slot = calls::create(state, TenantId(c.tenant_id), c.created_by, req, c.simulated).await?;
    sqlx::query("UPDATE campaign_leads SET last_call_id = $2, updated_at = now() WHERE id = $1")
        .bind(lead.id)
        .bind(slot.id.0)
        .execute(&state.db)
        .await?;
    sqlx::query("UPDATE calls SET campaign_lead_id = $2 WHERE id = $1")
        .bind(slot.id.0)
        .bind(lead.id)
        .execute(&state.db)
        .await?;
    tracing::info!(campaign = %c.id, lead = %lead.id, call = %slot.id, attempt = lead.attempts, "campaign call placed");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_people_write() {
        for raw in [
            "2026-11-27",
            "27/11/2026",
            "27-11-2026",
            "27.11.26",
            " 27/11/26 ",
        ] {
            assert_eq!(
                parse_date(raw),
                NaiveDate::from_ymd_opt(2026, 11, 27),
                "{raw}"
            );
        }
        for raw in ["31/02/2026", "Nov 27", "", "27/11"] {
            assert_eq!(parse_date(raw), None, "{raw}");
        }
    }

    #[test]
    fn quality_from_interest_and_outcome() {
        assert_eq!(quality(Some("high"), Some("Qualified")), Some("hot"));
        assert_eq!(quality(Some("medium"), None), Some("warm"));
        assert_eq!(quality(Some("none"), None), Some("cold"));
        assert_eq!(quality(Some("high"), Some("Do not call")), Some("cold"));
        assert_eq!(quality(None, Some("Wrong number")), Some("cold"));
        assert_eq!(quality(None, None), None);
    }

    #[test]
    fn what_happens_after_a_call() {
        let now = Utc::now();
        let ended = |status: &str, talked: bool| CallState {
            status: status.into(),
            ended_at: Some(now - chrono::Duration::seconds(30)),
            postcall_pending: false,
            talked,
        };
        assert_eq!(decide(&CallState::default(), 1, 3, now), Settle::Wait);
        assert_eq!(
            decide(&ended("completed", true), 1, 3, now),
            Settle::Reached
        );
        assert_eq!(decide(&ended("no_answer", false), 1, 3, now), Settle::Retry);
        assert_eq!(
            decide(&ended("busy", false), 3, 3, now),
            Settle::GiveUp {
                status: "no_answer"
            }
        );
        assert_eq!(
            decide(&ended("failed", false), 3, 3, now),
            Settle::GiveUp { status: "failed" }
        );
        // Silence after answering (voicemail) is not a reach.
        assert_eq!(decide(&ended("completed", false), 2, 3, now), Settle::Retry);
        // Results still being read: wait, but not forever.
        let mut reading = ended("completed", true);
        reading.postcall_pending = true;
        assert_eq!(decide(&reading, 1, 3, now), Settle::Wait);
        reading.ended_at = Some(now - chrono::Duration::hours(1));
        assert_eq!(decide(&reading, 1, 3, now), Settle::Reached);
    }

    #[test]
    fn estimate_is_a_range() {
        let rates = Rates::default();
        let e = estimate(&rates, 100, None, 300, 5);
        assert!(!e.from_history);
        assert!(e.low_paise > 0 && e.low_paise < e.high_paise, "{e:?}");
        assert_eq!((e.answer_low, e.answer_high), (0.4, 0.85));
        // 60 s average: 42 s low, 96 s high.
        assert_eq!((e.talk_low_secs, e.talk_high_secs), (42, 96));
        // The high end never assumes calls longer than the agent allows.
        let short = estimate(&rates, 100, None, 60, 5);
        assert_eq!(short.talk_high_secs, 60);
        // With this agent's own history.
        let h = estimate(&rates, 100, Some((40, 30, 120.0)), 600, 5);
        assert!(h.from_history);
        assert!(h.high_paise > e.high_paise);
        // No leads, nothing to pay.
        assert_eq!(estimate(&rates, 0, None, 300, 5).high_paise, 0);
    }

    #[test]
    fn the_agent_hears_the_imported_facts() {
        let mut ctx = Map::new();
        ctx.insert("event_date".into(), json!("2026-11-27"));
        ctx.insert("occasion".into(), json!("Birthday Party"));
        ctx.insert("guest_count".into(), json!("15"));
        let f = facts("Priya", &ctx);
        assert!(f.contains("- Name: Priya"));
        assert!(f.contains("- Event date: 27 Nov 2026"), "{f}");
        assert!(f.contains("- Occasion: Birthday Party"));
        assert!(f.contains("- Guest count: 15"));
    }
}
