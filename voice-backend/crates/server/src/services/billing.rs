//! What organisations are charged: rate cards, the wallet and its ledger.
//!
//! Amounts are integer paise. A call is priced from its billed seconds per
//! kind of handling (AI agent, staff, IVR menu) at the organisation's rates,
//! rounded up to the pulse, plus GST. Charging is idempotent: one ledger row
//! per call, written in the same transaction as the balance change.

use chrono::{DateTime, Utc};
use common::{
    ids::{CallId, TenantId},
    AppError, ErrorCode,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::state::AppState;

/// ₹ from paise.
pub fn inr(paise: i64) -> f64 {
    paise as f64 / 100.0
}

/// Paise from ₹, rounded to the nearest paisa.
pub fn paise(inr: f64) -> i64 {
    (inr * 100.0).round() as i64
}

/// Formats paise as `₹1,234.50` for notes and errors.
pub fn rupees(paise: i64) -> String {
    let sign = if paise < 0 { "-" } else { "" };
    let p = paise.unsigned_abs();
    let whole = (p / 100).to_string();
    // Indian grouping: last three digits, then pairs.
    let mut grouped = String::new();
    let (head, tail) = whole.split_at(whole.len().saturating_sub(3));
    let head: Vec<char> = head.chars().collect();
    for (i, c) in head.iter().enumerate() {
        if i > 0 && (head.len() - i) % 2 == 0 {
            grouped.push(',');
        }
        grouped.push(*c);
    }
    if !grouped.is_empty() {
        grouped.push(',');
    }
    grouped.push_str(tail);
    format!("{sign}₹{grouped}.{:02}", p % 100)
}

/// A rate card, ₹ before GST.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rates {
    /// A minute with the AI agent talking.
    pub ai_per_min: f64,
    /// A minute connected to a staff member.
    pub staff_per_min: f64,
    /// A minute in an IVR menu or waiting for staff.
    pub ivr_per_min: f64,
    /// Billing step in seconds: 60 = per started minute, 1 = per second.
    pub pulse_secs: u32,
    /// Monthly rent of each phone number.
    pub number_rental_per_month: f64,
    /// GST added to every charge, in percent.
    pub gst_percent: f64,
}

impl Default for Rates {
    fn default() -> Self {
        Self {
            ai_per_min: 6.0,
            staff_per_min: 2.5,
            ivr_per_min: 1.0,
            pulse_secs: 60,
            number_rental_per_month: 500.0,
            gst_percent: 18.0,
        }
    }
}

impl Rates {
    /// Rejects negative, absurd or non-finite values.
    pub fn validate(&self) -> Result<(), AppError> {
        let per_min = [
            ("ai_per_min", self.ai_per_min),
            ("staff_per_min", self.staff_per_min),
            ("ivr_per_min", self.ivr_per_min),
        ];
        for (name, v) in per_min {
            if !v.is_finite() || !(0.0..=1000.0).contains(&v) {
                return Err(AppError::bad_request(format!(
                    "`{name}` must be between 0 and 1000"
                )));
            }
        }
        if !(1..=300).contains(&self.pulse_secs) {
            return Err(AppError::bad_request(
                "`pulse_secs` must be between 1 and 300",
            ));
        }
        if !self.number_rental_per_month.is_finite()
            || !(0.0..=100_000.0).contains(&self.number_rental_per_month)
        {
            return Err(AppError::bad_request(
                "`number_rental_per_month` must be between 0 and 100000",
            ));
        }
        if !self.gst_percent.is_finite() || !(0.0..=50.0).contains(&self.gst_percent) {
            return Err(AppError::bad_request(
                "`gst_percent` must be between 0 and 50",
            ));
        }
        Ok(())
    }

    /// The per-minute rate for a kind of handling.
    pub fn per_min(&self, kind: Kind) -> f64 {
        match kind {
            Kind::Ai => self.ai_per_min,
            Kind::Staff => self.staff_per_min,
            Kind::Ivr => self.ivr_per_min,
        }
    }

    /// Applies an organisation's overrides (a partial rate card).
    pub fn with(&self, overrides: Option<&Value>) -> Rates {
        let Some(Value::Object(o)) = overrides else {
            return self.clone();
        };
        let mut merged = serde_json::to_value(self).unwrap_or(Value::Null);
        if let Value::Object(m) = &mut merged {
            for (k, v) in o {
                if m.contains_key(k) && !v.is_null() {
                    m.insert(k.clone(), v.clone());
                }
            }
        }
        serde_json::from_value(merged).unwrap_or_else(|e| {
            tracing::warn!(error = %e, "ignoring invalid rate overrides");
            self.clone()
        })
    }
}

/// Checks a partial rate card (organisation overrides) and returns it
/// without null entries; `None` when nothing is overridden.
pub fn clean_overrides(base: &Rates, raw: &Value) -> Result<Option<Value>, AppError> {
    let Value::Object(o) = raw else {
        if raw.is_null() {
            return Ok(None);
        }
        return Err(AppError::bad_request("`rates` must be an object or null"));
    };
    let known = serde_json::to_value(base).unwrap_or(Value::Null);
    let mut kept = serde_json::Map::new();
    for (k, v) in o {
        if known.get(k).is_none() {
            return Err(AppError::bad_request(format!("unknown rate `{k}`")));
        }
        if !v.is_null() {
            kept.insert(k.clone(), v.clone());
        }
    }
    if kept.is_empty() {
        return Ok(None);
    }
    let kept = Value::Object(kept);
    let mut merged = serde_json::to_value(base).unwrap_or(Value::Null);
    if let (Value::Object(m), Value::Object(k)) = (&mut merged, &kept) {
        m.extend(k.clone());
    }
    let rates: Rates = serde_json::from_value(merged)
        .map_err(|e| AppError::bad_request(format!("invalid rate: {e}")))?;
    rates.validate()?;
    Ok(Some(kept))
}

/// How a stretch of a call was handled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// The AI agent.
    Ai,
    /// A staff member.
    Staff,
    /// IVR menu or the queue.
    Ivr,
}

impl Kind {
    /// What the customer reads on a statement.
    pub fn label(self) -> &'static str {
        match self {
            Kind::Ai => "AI agent",
            Kind::Staff => "Staff call",
            Kind::Ivr => "IVR and queue",
        }
    }
}

/// A charged stretch of a call.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Line {
    /// How it was handled.
    pub kind: Kind,
    /// Label for statements.
    pub label: &'static str,
    /// Seconds it lasted.
    pub secs: i64,
    /// Seconds charged (rounded up to the pulse).
    pub billed_secs: i64,
    /// ₹ per minute before GST.
    pub rate_per_min: f64,
    /// ₹ before GST.
    pub amount: f64,
    /// Paise before GST.
    pub amount_paise: i64,
}

/// A priced call.
#[derive(Debug, Clone, PartialEq)]
pub struct Charge {
    /// One per kind of handling, in order.
    pub lines: Vec<Line>,
    /// Before GST.
    pub subtotal_paise: i64,
    /// GST.
    pub gst_paise: i64,
    /// What the organisation pays.
    pub total_paise: i64,
    /// GST rate used.
    pub gst_percent: f64,
    /// Pulse used.
    pub pulse_secs: u32,
}

impl Charge {
    /// As stored in `calls.charge_breakdown` and shown to the organisation.
    pub fn json(&self) -> Value {
        json!({
            "lines": self.lines,
            "pulse_secs": self.pulse_secs,
            "subtotal": inr(self.subtotal_paise),
            "subtotal_paise": self.subtotal_paise,
            "gst_percent": self.gst_percent,
            "gst": inr(self.gst_paise),
            "gst_paise": self.gst_paise,
            "total": inr(self.total_paise),
        })
    }
}

/// Prices stretches of a call. Zero-length stretches are left out.
pub fn price(rates: &Rates, stretches: &[(Kind, i64)]) -> Charge {
    let pulse = i64::from(rates.pulse_secs.max(1));
    let lines: Vec<Line> = stretches
        .iter()
        .filter(|(_, secs)| *secs > 0)
        .map(|&(kind, secs)| {
            let billed_secs = (secs + pulse - 1) / pulse * pulse;
            let rate = rates.per_min(kind);
            let amount_paise = (billed_secs as f64 * rate * 100.0 / 60.0).round() as i64;
            Line {
                kind,
                label: kind.label(),
                secs,
                billed_secs,
                rate_per_min: rate,
                amount: inr(amount_paise),
                amount_paise,
            }
        })
        .collect();
    let subtotal_paise: i64 = lines.iter().map(|l| l.amount_paise).sum();
    let gst_paise = (subtotal_paise as f64 * rates.gst_percent / 100.0).round() as i64;
    Charge {
        lines,
        subtotal_paise,
        gst_paise,
        total_paise: subtotal_paise + gst_paise,
        gst_percent: rates.gst_percent,
        pulse_secs: rates.pulse_secs,
    }
}

/// The platform's default rate card.
pub async fn default_rates<'e, E>(db: E) -> Result<Rates, AppError>
where
    E: sqlx::PgExecutor<'e>,
{
    let row: Option<(Value,)> =
        sqlx::query_as("SELECT value FROM platform_settings WHERE key = 'rates'")
            .fetch_optional(db)
            .await?;
    Ok(row
        .and_then(|(v,)| serde_json::from_value(v).ok())
        .unwrap_or_default())
}

/// Saves the platform's default rate card.
pub async fn set_default_rates(db: &PgPool, rates: &Rates) -> Result<(), AppError> {
    rates.validate()?;
    sqlx::query(
        "INSERT INTO platform_settings (key, value) VALUES ('rates', $1) \
         ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value, updated_at = now()",
    )
    .bind(serde_json::to_value(rates).unwrap_or(Value::Null))
    .execute(db)
    .await?;
    Ok(())
}

/// An organisation's billing settings and balance.
#[derive(Debug, Clone)]
pub struct Account {
    /// `prepaid` or `postpaid`.
    pub mode: String,
    /// `active` or `suspended`.
    pub status: String,
    /// Prepaid: money left. Postpaid: negative = owed.
    pub balance_paise: i64,
    /// Postpaid: how far below zero the balance may go (`None` = no limit).
    pub credit_limit_paise: Option<i64>,
    /// Warning threshold for what can still be spent.
    pub low_balance_paise: i64,
    /// The organisation's own rate overrides.
    pub overrides: Option<Value>,
    /// Effective rates (platform default + overrides).
    pub rates: Rates,
}

pub(crate) type AccountRow = (String, String, i64, Option<i64>, i64, Option<Value>);

impl Account {
    pub(crate) fn from_row(row: AccountRow, default: &Rates) -> Self {
        let (mode, status, balance_paise, credit_limit_paise, low_balance_paise, overrides) = row;
        Self {
            rates: default.with(overrides.as_ref()),
            mode,
            status,
            balance_paise,
            credit_limit_paise,
            low_balance_paise,
            overrides,
        }
    }

    /// Whether the organisation pays in advance.
    pub fn prepaid(&self) -> bool {
        self.mode == "prepaid"
    }

    /// What can still be spent; `None` = no limit (postpaid without one).
    pub fn available_paise(&self) -> Option<i64> {
        if self.prepaid() {
            Some(self.balance_paise)
        } else {
            self.credit_limit_paise.map(|l| l + self.balance_paise)
        }
    }

    /// The smallest amount a call needs to start: one minute (or one pulse,
    /// if longer) of `kind`, with GST.
    pub fn start_cost_paise(&self, kind: Kind) -> i64 {
        let secs = i64::from(self.rates.pulse_secs.max(60));
        price(&self.rates, &[(kind, secs)]).total_paise
    }

    /// Whether a new call of `kind` would be refused for money.
    pub fn blocked(&self, kind: Kind) -> bool {
        self.available_paise()
            .is_some_and(|a| a < self.start_cost_paise(kind).max(1))
    }

    /// Whether what is left is below the warning threshold.
    pub fn low(&self) -> bool {
        self.available_paise()
            .is_some_and(|a| a < self.low_balance_paise)
    }

    /// As shown to the organisation's admins.
    pub fn json(&self) -> Value {
        json!({
            "mode": self.mode,
            "balance": inr(self.balance_paise),
            "credit_limit": self.credit_limit_paise.map(inr),
            "available": self.available_paise().map(inr),
            "low_balance": inr(self.low_balance_paise),
            "low": self.low(),
            "blocked": self.blocked(Kind::Ai),
            "rates": self.rates,
            "custom_rates": self.overrides,
        })
    }
}

/// Reads an organisation's account.
pub async fn account(db: &PgPool, tenant: TenantId) -> Result<Account, AppError> {
    let default = default_rates(db).await?;
    let row: Option<AccountRow> = sqlx::query_as(
        "SELECT billing_mode, status, balance_paise, credit_limit_paise, low_balance_paise, rates \
         FROM tenants WHERE id = $1",
    )
    .bind(tenant.0)
    .fetch_optional(db)
    .await?;
    let row = row.ok_or_else(|| AppError::not_found("organisation not found"))?;
    Ok(Account::from_row(row, &default))
}

/// Refuses a call the organisation cannot pay for, and sets aside what it
/// may cost (`want_secs` of `kind`, or as much as is left) so calls running
/// at the same time cannot each count on the same money. The hold lasts
/// until the call's slot is removed; asking again for the same call
/// replaces it. Returns the longest the call may last, in seconds, when the
/// balance or credit limit caps it.
pub async fn can_start_call(
    state: &AppState,
    tenant: TenantId,
    kind: Kind,
    call: CallId,
    want_secs: u32,
) -> Result<Option<u32>, AppError> {
    let acct = account(&state.db, tenant).await?;
    if acct.status != "active" {
        return Err(AppError::new(
            ErrorCode::Forbidden,
            "this organisation is suspended",
        ));
    }
    let Some(available) = acct.available_paise() else {
        state.calls.release_hold(call);
        return Ok(None);
    };
    let pulse = i64::from(acct.rates.pulse_secs.max(1));
    let per_pulse = price(&acct.rates, &[(kind, pulse)]).total_paise;
    let start_cost = acct.start_cost_paise(kind).max(1);
    let mut cap = None;
    state.calls.reserve(tenant, call, |held| {
        let left = available - held;
        if left < start_cost {
            return Err(AppError::new(
                ErrorCode::InsufficientBalance,
                refusal(&acct, kind, held),
            ));
        }
        if per_pulse <= 0 {
            return Ok(0);
        }
        let affordable = (left / per_pulse) * pulse;
        cap = Some(u32::try_from(affordable).unwrap_or(u32::MAX));
        let planned = affordable.min(i64::from(want_secs.max(1)));
        Ok(price(&acct.rates, &[(kind, planned)]).total_paise.min(left))
    })?;
    Ok(cap)
}

/// Why a call cannot start for money.
fn refusal(acct: &Account, kind: Kind, held: i64) -> String {
    let in_use = if held > 0 {
        format!(
            " ({} of it is set aside for calls in progress)",
            rupees(held)
        )
    } else {
        String::new()
    };
    if acct.prepaid() {
        format!(
            "the balance is {}{in_use}; a call needs at least {}. Top up to place calls",
            rupees(acct.balance_paise),
            rupees(acct.start_cost_paise(kind))
        )
    } else {
        format!(
            "the credit limit of {} is used up ({} owed{}). Settle the bill to place calls",
            rupees(acct.credit_limit_paise.unwrap_or(0)),
            rupees(-acct.balance_paise),
            if held > 0 {
                format!(", {} set aside for calls in progress", rupees(held))
            } else {
                String::new()
            }
        )
    }
}

/// What a finished call was handled by, and for how long. Until IVR and
/// staff calls exist every call is the AI agent for its whole talk time.
fn stretches(
    answered: bool,
    duration_secs: Option<i32>,
    handled_by: Option<&str>,
    ivr_secs: Option<i32>,
) -> Vec<(Kind, i64)> {
    if !answered {
        return vec![(Kind::Ai, 0)];
    }
    let total = i64::from(duration_secs.unwrap_or(0).max(0));
    let menu = i64::from(ivr_secs.unwrap_or(0).max(0)).min(total);
    match handled_by {
        // Menus, messages and voicemail only.
        Some("ivr") => vec![(Kind::Ivr, total)],
        Some("staff") => with_menu(menu, Kind::Staff, total - menu),
        // AI (NULL = calls placed before inbound calls existed).
        _ => with_menu(menu, Kind::Ai, total - menu),
    }
}

/// The menu part (if any) and the rest of the call.
fn with_menu(menu: i64, kind: Kind, rest: i64) -> Vec<(Kind, i64)> {
    if menu > 0 {
        vec![(Kind::Ivr, menu), (kind, rest)]
    } else {
        vec![(kind, rest)]
    }
}

/// Charges a finished call once. Safe to call from every place a call can
/// end; later calls do nothing. Errors are logged, and the housekeeping
/// sweep retries calls left uncharged.
pub async fn charge_call(db: &PgPool, call: CallId) {
    match try_charge_call(db, call).await {
        Ok(Some(paise)) if paise > 0 => {
            tracing::info!(%call, charge = %rupees(paise), "call charged");
        }
        Ok(_) => {}
        Err(e) => tracing::error!(%call, error = %e, "could not charge call"),
    }
}

type ChargeRow = (
    Uuid,
    Option<DateTime<Utc>>,
    Option<DateTime<Utc>>,
    Option<i32>,
    Option<i64>,
    Option<String>,
    Option<i32>,
);

/// Charges the call if it has ended and is not charged yet; returns the
/// amount charged.
pub async fn try_charge_call(db: &PgPool, call: CallId) -> Result<Option<i64>, AppError> {
    let mut tx = db.begin().await?;
    let row: Option<ChargeRow> = sqlx::query_as(
        "SELECT tenant_id, answered_at, ended_at, duration_secs, charge_paise, handled_by, ivr_secs \
         FROM calls WHERE id = $1 FOR UPDATE",
    )
    .bind(call.0)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((tenant, answered_at, ended_at, duration, charged, handled_by, ivr_secs)) = row else {
        return Ok(None);
    };
    if charged.is_some() || ended_at.is_none() {
        return Ok(None);
    }
    let default = default_rates(&mut *tx).await?;
    let acct: AccountRow = sqlx::query_as(
        "SELECT billing_mode, status, balance_paise, credit_limit_paise, low_balance_paise, rates \
         FROM tenants WHERE id = $1 FOR UPDATE",
    )
    .bind(tenant)
    .fetch_one(&mut *tx)
    .await?;
    let acct = Account::from_row(acct, &default);
    let charge = price(
        &acct.rates,
        &stretches(
            answered_at.is_some(),
            duration,
            handled_by.as_deref(),
            ivr_secs,
        ),
    );
    sqlx::query("UPDATE calls SET charge_paise = $2, charge_breakdown = $3 WHERE id = $1")
        .bind(call.0)
        .bind(charge.total_paise)
        .bind(charge.json())
        .execute(&mut *tx)
        .await?;
    if charge.total_paise > 0 {
        let note = charge
            .lines
            .iter()
            .map(|l| format!("{} {}", l.label, duration_label(l.secs)))
            .collect::<Vec<_>>()
            .join(", ");
        post(
            &mut tx,
            TenantId(tenant),
            "call",
            -charge.total_paise,
            Some(call.0),
            &note,
            None,
            None,
        )
        .await?;
    }
    tx.commit().await?;
    Ok(Some(charge.total_paise))
}

/// `2m 05s`.
fn duration_label(secs: i64) -> String {
    format!("{}m {:02}s", secs / 60, secs % 60)
}

/// Moves the balance and writes the ledger row, inside `tx`. Returns the
/// balance after.
#[allow(clippy::too_many_arguments)]
async fn post(
    tx: &mut Transaction<'_, Postgres>,
    tenant: TenantId,
    kind: &str,
    amount_paise: i64,
    call: Option<Uuid>,
    note: &str,
    period: Option<&str>,
    by: Option<Uuid>,
) -> Result<i64, AppError> {
    let (balance,): (i64,) = sqlx::query_as(
        "UPDATE tenants SET balance_paise = balance_paise + $2 WHERE id = $1 RETURNING balance_paise",
    )
    .bind(tenant.0)
    .bind(amount_paise)
    .fetch_one(&mut **tx)
    .await?;
    sqlx::query(
        "INSERT INTO billing_ledger (id, tenant_id, kind, call_id, amount_paise, balance_after_paise, note, period, created_by) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
    )
    .bind(Uuid::now_v7())
    .bind(tenant.0)
    .bind(kind)
    .bind(call)
    .bind(amount_paise)
    .bind(balance)
    .bind(note)
    .bind(period)
    .bind(by)
    .execute(&mut **tx)
    .await?;
    Ok(balance)
}

/// A top-up (or payment received) or a manual adjustment by the platform
/// owner. Returns the balance after.
pub async fn credit(
    db: &PgPool,
    tenant: TenantId,
    kind: &str,
    amount_paise: i64,
    note: &str,
    by: Option<Uuid>,
) -> Result<i64, AppError> {
    let mut tx = db.begin().await?;
    let exists: Option<(Uuid,)> = sqlx::query_as("SELECT id FROM tenants WHERE id = $1 FOR UPDATE")
        .bind(tenant.0)
        .fetch_optional(&mut *tx)
        .await?;
    if exists.is_none() {
        return Err(AppError::not_found("organisation not found"));
    }
    let balance = post(&mut tx, tenant, kind, amount_paise, None, note, None, by).await?;
    tx.commit().await?;
    Ok(balance)
}

/// The current month in India time, `YYYY-MM`.
pub fn this_month() -> String {
    Utc::now()
        .with_timezone(&chrono_tz::Asia::Kolkata)
        .format("%Y-%m")
        .to_string()
}

/// Charges this month's rent for one number of an organisation, once
/// (the ledger's period key makes repeats no-ops). Returns the amount
/// charged, or `None` if already charged. The platform's own (default)
/// organisation pays no rent.
pub async fn charge_rental(
    db: &PgPool,
    tenant: TenantId,
    number: &str,
) -> Result<Option<i64>, AppError> {
    if tenant == common::ids::DEFAULT_TENANT {
        return Ok(None);
    }
    let month = this_month();
    let period = format!("{month}:{number}");
    let mut tx = db.begin().await?;
    let default = default_rates(&mut *tx).await?;
    let acct: AccountRow = sqlx::query_as(
        "SELECT billing_mode, status, balance_paise, credit_limit_paise, low_balance_paise, rates \
         FROM tenants WHERE id = $1 FOR UPDATE",
    )
    .bind(tenant.0)
    .fetch_one(&mut *tx)
    .await?;
    let done: Option<(Uuid,)> = sqlx::query_as(
        "SELECT id FROM billing_ledger WHERE tenant_id = $1 AND kind = 'number_rental' AND period = $2",
    )
    .bind(tenant.0)
    .bind(&period)
    .fetch_optional(&mut *tx)
    .await?;
    if done.is_some() {
        return Ok(None);
    }
    let rates = Account::from_row(acct, &default).rates;
    let rent = (rates.number_rental_per_month * 100.0).round() as i64;
    let amount = rent + (rent as f64 * rates.gst_percent / 100.0).round() as i64;
    if amount <= 0 {
        return Ok(None);
    }
    let note = format!(
        "Number {number}, {month} (incl. {}% GST)",
        rates.gst_percent
    );
    post(
        &mut tx,
        tenant,
        "number_rental",
        -amount,
        None,
        &note,
        Some(&period),
        None,
    )
    .await?;
    tx.commit().await?;
    tracing::info!(%tenant, %number, charge = %rupees(amount), "number rent charged");
    Ok(Some(amount))
}

/// Charges this month's rent for every assigned number not charged yet.
/// Run by housekeeping, so rent starts on the 1st (India time).
pub async fn charge_rentals(state: &AppState) {
    let rows: Result<Vec<(Uuid, String)>, _> =
        sqlx::query_as("SELECT tenant_id, number FROM phone_numbers WHERE tenant_id IS NOT NULL")
            .fetch_all(&state.db)
            .await;
    match rows {
        Ok(rows) => {
            for (tenant, number) in rows {
                if let Err(e) = charge_rental(&state.db, TenantId(tenant), &number).await {
                    tracing::warn!(%number, error = %e, "could not charge number rent");
                }
            }
        }
        Err(e) => tracing::warn!(error = %e, "could not list numbers for rent"),
    }
}

/// Charges ended calls that were never charged (a lost webhook, a restart
/// mid-call). Run by housekeeping.
pub async fn charge_missed(state: &AppState) {
    let ids: Result<Vec<(Uuid,)>, _> = sqlx::query_as(
        "SELECT id FROM calls WHERE charge_paise IS NULL AND ended_at IS NOT NULL \
           AND ended_at < now() - interval '2 minutes' ORDER BY ended_at LIMIT 200",
    )
    .fetch_all(&state.db)
    .await;
    match ids {
        Ok(ids) => {
            for (id,) in ids {
                charge_call(&state.db, CallId(id)).await;
            }
        }
        Err(e) => tracing::warn!(error = %e, "could not look for uncharged calls"),
    }
}

/// The first day of `month` (`YYYY-MM`, India time; default this month)
/// and of the month after.
pub fn month_bounds(
    month: Option<&str>,
) -> Result<(chrono::NaiveDate, chrono::NaiveDate), AppError> {
    use chrono::{Datelike, NaiveDate};
    let month = month.map(str::to_owned).unwrap_or_else(this_month);
    let first = NaiveDate::parse_from_str(&format!("{month}-01"), "%Y-%m-%d")
        .map_err(|_| AppError::bad_request("month must be YYYY-MM"))?;
    let next = if first.month() == 12 {
        NaiveDate::from_ymd_opt(first.year() + 1, 1, 1)
    } else {
        NaiveDate::from_ymd_opt(first.year(), first.month() + 1, 1)
    }
    .ok_or_else(|| AppError::bad_request("month out of range"))?;
    Ok((first, next))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prices_by_pulse_with_gst() {
        let rates = Rates::default(); // ₹6/min, per started minute, 18% GST
        let c = price(&rates, &[(Kind::Ai, 61)]);
        assert_eq!(c.lines[0].billed_secs, 120);
        assert_eq!(c.subtotal_paise, 1200);
        assert_eq!(c.gst_paise, 216);
        assert_eq!(c.total_paise, 1416);
        // Exactly a minute is one minute; nothing for zero seconds.
        assert_eq!(price(&rates, &[(Kind::Ai, 60)]).subtotal_paise, 600);
        let none = price(&rates, &[(Kind::Ai, 0)]);
        assert!(none.lines.is_empty());
        assert_eq!(none.total_paise, 0);
        // Per second.
        let per_sec = Rates {
            pulse_secs: 1,
            ..Rates::default()
        };
        assert_eq!(price(&per_sec, &[(Kind::Ai, 61)]).subtotal_paise, 610);
        // Several stretches add up.
        let mixed = price(&rates, &[(Kind::Ivr, 20), (Kind::Staff, 90)]);
        assert_eq!(mixed.subtotal_paise, 100 + 500);
    }

    #[test]
    fn overrides_merge_and_validate() {
        let base = Rates::default();
        let r = base.with(Some(&json!({"ai_per_min": 4.5})));
        assert!((r.ai_per_min - 4.5).abs() < f64::EPSILON);
        assert_eq!(r.pulse_secs, 60);
        assert_eq!(base.with(None), base);
        assert_eq!(
            clean_overrides(&base, &json!({"ai_per_min": 4.5, "ivr_per_min": null})).unwrap(),
            Some(json!({"ai_per_min": 4.5}))
        );
        assert_eq!(clean_overrides(&base, &json!({})).unwrap(), None);
        assert!(clean_overrides(&base, &json!({"sms": 1})).is_err());
        assert!(clean_overrides(&base, &json!({"ai_per_min": -1})).is_err());
        assert!(clean_overrides(&base, &json!({"pulse_secs": 0})).is_err());
    }

    #[test]
    fn availability_by_mode() {
        let acct = |mode: &str, balance: i64, limit: Option<i64>| Account {
            mode: mode.into(),
            status: "active".into(),
            balance_paise: balance,
            credit_limit_paise: limit,
            low_balance_paise: 10_000,
            overrides: None,
            rates: Rates::default(),
        };
        // One minute of AI is ₹7.08 with GST.
        assert!(acct("prepaid", 700, None).blocked(Kind::Ai));
        assert!(!acct("prepaid", 708, None).blocked(Kind::Ai));
        assert!(acct("prepaid", 708, None).low());
        assert!(!acct("postpaid", -1_000_000, None).blocked(Kind::Ai));
        assert!(acct("postpaid", -50_000, Some(50_000)).blocked(Kind::Ai));
        assert_eq!(
            acct("postpaid", -10_000, Some(50_000)).available_paise(),
            Some(40_000)
        );
    }

    #[test]
    fn formats_rupees() {
        assert_eq!(rupees(0), "₹0.00");
        assert_eq!(rupees(708), "₹7.08");
        assert_eq!(rupees(1_234_567_890), "₹1,23,45,678.90");
        assert_eq!(rupees(-150_000), "-₹1,500.00");
    }
}
