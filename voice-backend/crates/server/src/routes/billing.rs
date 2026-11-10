//! Billing: the organisation's wallet, usage and statement, and the
//! platform owner's rates, top-ups and margins.

use axum::{
    body::Bytes,
    extract::{Path, Query, State},
    http::header,
    response::{IntoResponse, Response},
    Json,
};
use chrono::{DateTime, NaiveDate, Utc};
use common::{ids::TenantId, AppError};
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::{
    error::ApiResult,
    services::{
        auth::Principal,
        billing::{self, inr, paise, Account, AccountRow, Rates},
    },
    state::AppState,
};

fn parse<T: serde::de::DeserializeOwned>(body: &[u8]) -> Result<T, AppError> {
    serde_json::from_slice(body)
        .map_err(|e| AppError::bad_request(format!("invalid JSON body: {e}")))
}

/// `created_at` within `[$2, $3)` India dates.
const MONTH: &str = "b.created_at >= ($2::date)::timestamp AT TIME ZONE 'Asia/Kolkata' \
                     AND b.created_at < ($3::date)::timestamp AT TIME ZONE 'Asia/Kolkata'";

/// Query with an optional `month=YYYY-MM`.
#[derive(Debug, Deserialize)]
pub struct MonthQuery {
    month: Option<String>,
}

/// Charges in a month by kind of handling, with GST.
async fn month_usage(
    state: &AppState,
    tenant: TenantId,
    first: NaiveDate,
    next: NaiveDate,
) -> Result<Value, AppError> {
    let kinds: Vec<(String, i64, i64, i64, i64)> = sqlx::query_as(&format!(
        "SELECT l->>'kind', count(*), COALESCE(sum((l->>'secs')::int8), 0)::int8, \
           COALESCE(sum((l->>'billed_secs')::int8), 0)::int8, COALESCE(sum((l->>'amount_paise')::int8), 0)::int8 \
         FROM billing_ledger b JOIN calls c ON c.id = b.call_id, \
           jsonb_array_elements(COALESCE(c.charge_breakdown->'lines', '[]'::jsonb)) l \
         WHERE b.tenant_id = $1 AND b.kind = 'call' AND {MONTH} GROUP BY 1 ORDER BY 1"
    ))
    .bind(tenant.0)
    .bind(first)
    .bind(next)
    .fetch_all(&state.db)
    .await?;
    let (calls, gst, charged, credited, rent_n, rent): (i64, i64, i64, i64, i64, i64) = sqlx::query_as(&format!(
        "SELECT count(*) FILTER (WHERE b.kind = 'call'), \
           COALESCE(sum((c.charge_breakdown->>'gst_paise')::int8), 0)::int8, \
           COALESCE(sum(-b.amount_paise) FILTER (WHERE b.kind IN ('call', 'number_rental')), 0)::int8, \
           COALESCE(sum(b.amount_paise) FILTER (WHERE b.kind IN ('topup', 'adjustment')), 0)::int8, \
           count(*) FILTER (WHERE b.kind = 'number_rental'), \
           COALESCE(sum(-b.amount_paise) FILTER (WHERE b.kind = 'number_rental'), 0)::int8 \
         FROM billing_ledger b LEFT JOIN calls c ON c.id = b.call_id WHERE b.tenant_id = $1 AND {MONTH}"
    ))
    .bind(tenant.0)
    .bind(first)
    .bind(next)
    .fetch_one(&state.db)
    .await?;
    Ok(json!({
        "month": first.format("%Y-%m").to_string(),
        "charged_calls": calls,
        "by_kind": kinds.iter().map(|(kind, n, secs, billed, amount)| json!({
            "kind": kind,
            "label": match kind.as_str() { "ai" => "AI agent", "staff" => "Staff calls", "ivr" => "IVR and queue", _ => "Other" },
            "calls": n,
            "minutes": (*secs as f64 / 60.0 * 10.0).round() / 10.0,
            "billed_minutes": (*billed as f64 / 60.0 * 10.0).round() / 10.0,
            "amount": inr(*amount),
        })).collect::<Vec<_>>(),
        "numbers": rent_n,
        "number_rental": inr(rent),
        "gst": inr(gst),
        "total": inr(charged),
        "credited": inr(credited),
    }))
}

/// `GET /v1/billing`: balance, rates and this month's charges.
pub async fn summary(State(state): State<AppState>, p: Principal) -> ApiResult<Json<Value>> {
    let acct = billing::account(&state.db, p.tenant).await?;
    let (first, next) = billing::month_bounds(None)?;
    let mut out = acct.json();
    out["currency"] = json!("INR");
    // Set aside for calls in progress; not yet charged.
    out["held"] = json!(billing::inr(state.calls.held(p.tenant)));
    out["this_month"] = month_usage(&state, p.tenant, first, next).await?;
    Ok(Json(out))
}

/// Query for [`ledger`].
#[derive(Debug, Deserialize)]
pub struct LedgerQuery {
    limit: Option<i64>,
    offset: Option<i64>,
    /// Only `call`, `number_rental`, `topup` or `adjustment` rows.
    kind: Option<String>,
}

type LedgerRow = (
    Uuid,
    String,
    i64,
    i64,
    String,
    DateTime<Utc>,
    Option<Uuid>,
    Option<String>,
    Option<String>,
    Option<i32>,
    i64,
);

/// `GET /v1/billing/ledger`: every charge and credit, newest first.
pub async fn ledger(
    State(state): State<AppState>,
    p: Principal,
    Query(q): Query<LedgerQuery>,
) -> ApiResult<Json<Value>> {
    let limit = q.limit.unwrap_or(50).clamp(1, 500);
    let offset = q.offset.unwrap_or(0).max(0);
    let rows: Vec<LedgerRow> = sqlx::query_as(
        "SELECT b.id, b.kind, b.amount_paise, b.balance_after_paise, b.note, b.created_at, b.call_id, \
           c.to_number, c.lead_name, c.duration_secs, count(*) OVER () \
         FROM billing_ledger b LEFT JOIN calls c ON c.id = b.call_id \
         WHERE b.tenant_id = $1 AND ($4::text IS NULL OR b.kind = $4) \
         ORDER BY b.created_at DESC, b.id DESC LIMIT $2 OFFSET $3",
    )
    .bind(p.tenant.0)
    .bind(limit)
    .bind(offset)
    .bind(q.kind.as_deref())
    .fetch_all(&state.db)
    .await
    .map_err(AppError::from)?;
    let total = rows.first().map_or(0, |r| r.10);
    Ok(Json(json!({
        "total": total,
        "limit": limit,
        "offset": offset,
        "entries": rows.iter().map(|r| json!({
            "id": r.0,
            "kind": r.1,
            "amount": inr(r.2),
            "balance_after": inr(r.3),
            "note": r.4,
            "at": r.5,
            "call_id": r.6,
            "to": r.7.as_deref().map(common::mask::mask_phone),
            "lead_name": r.8,
            "duration_secs": r.9,
        })).collect::<Vec<_>>(),
    })))
}

/// One CSV field, quoted when needed. Leading formula characters are
/// neutralised so spreadsheets do not execute them.
fn csv_field(raw: &str) -> String {
    let mut s = raw.to_owned();
    if s.starts_with(['=', '+', '-', '@']) && s.parse::<f64>().is_err() {
        s.insert(0, '\'');
    }
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s
    }
}

/// `GET /v1/billing/statement.csv?month=YYYY-MM`: the month's ledger with
/// opening and closing balances.
pub async fn statement(
    State(state): State<AppState>,
    p: Principal,
    Query(q): Query<MonthQuery>,
) -> ApiResult<Response> {
    let (first, next) = billing::month_bounds(q.month.as_deref())?;
    let (slug,): (String,) = sqlx::query_as("SELECT slug FROM tenants WHERE id = $1")
        .bind(p.tenant.0)
        .fetch_one(&state.db)
        .await
        .map_err(AppError::from)?;
    let opening: Option<(i64,)> = sqlx::query_as(
        "SELECT b.balance_after_paise FROM billing_ledger b WHERE b.tenant_id = $1 \
           AND b.created_at < ($2::date)::timestamp AT TIME ZONE 'Asia/Kolkata' \
         ORDER BY b.created_at DESC, b.id DESC LIMIT 1",
    )
    .bind(p.tenant.0)
    .bind(first)
    .fetch_optional(&state.db)
    .await
    .map_err(AppError::from)?;
    #[allow(clippy::type_complexity)]
    let rows: Vec<(
        DateTime<Utc>,
        String,
        i64,
        i64,
        String,
        Option<Uuid>,
        Option<String>,
        Option<Value>,
    )> = sqlx::query_as(&format!(
        "SELECT b.created_at, b.kind, b.amount_paise, b.balance_after_paise, b.note, b.call_id, \
               c.to_number, c.charge_breakdown \
             FROM billing_ledger b LEFT JOIN calls c ON c.id = b.call_id \
             WHERE b.tenant_id = $1 AND {MONTH} ORDER BY b.created_at, b.id"
    ))
    .bind(p.tenant.0)
    .bind(first)
    .bind(next)
    .fetch_all(&state.db)
    .await
    .map_err(AppError::from)?;
    let opening = opening.map_or(0, |(b,)| b);
    let money = |p: i64| format!("{:.2}", inr(p));
    let mut csv = String::from(
        "date (IST),type,description,call id,number,before GST (INR),GST (INR),amount (INR),balance (INR)\n",
    );
    csv.push_str(&format!(",opening balance,,,,,,,{}\n", money(opening)));
    let mut closing = opening;
    for (at, kind, amount, balance, note, call, to, breakdown) in &rows {
        let gst = breakdown
            .as_ref()
            .and_then(|b| b.get("gst_paise"))
            .and_then(Value::as_i64);
        let (before, gst) = match gst {
            Some(g) => (money(-amount - g), money(g)),
            None => (String::new(), String::new()),
        };
        let date = at
            .with_timezone(&chrono_tz::Asia::Kolkata)
            .format("%Y-%m-%d %H:%M");
        csv.push_str(&format!(
            "{date},{kind},{},{},{},{before},{gst},{},{}\n",
            csv_field(note),
            call.map(|c| c.to_string()).unwrap_or_default(),
            to.as_deref()
                .map(common::mask::mask_phone)
                .unwrap_or_default(),
            money(*amount),
            money(*balance),
        ));
        closing = *balance;
    }
    csv.push_str(&format!(",closing balance,,,,,,,{}\n", money(closing)));
    let name = format!(
        "attachment; filename=\"statement-{slug}-{}.csv\"",
        first.format("%Y-%m")
    );
    Ok((
        [
            (header::CONTENT_TYPE, "text/csv; charset=utf-8".to_owned()),
            (header::CONTENT_DISPOSITION, name),
        ],
        csv,
    )
        .into_response())
}

/// `GET /v1/admin/billing/rates`: the platform's default rate card.
pub async fn get_rates(State(state): State<AppState>, _p: Principal) -> ApiResult<Json<Value>> {
    let rates = billing::default_rates(&state.db).await?;
    Ok(Json(json!({ "rates": rates })))
}

/// `PUT /v1/admin/billing/rates`: replace the default rate card.
pub async fn put_rates(
    State(state): State<AppState>,
    _p: Principal,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Body {
        rates: Rates,
    }
    let req: Body = parse(&body)?;
    billing::set_default_rates(&state.db, &req.rates).await?;
    tracing::info!(rates = ?req.rates, "default rates changed");
    Ok(Json(json!({ "rates": req.rates })))
}

/// Distinguishes a missing key (keep) from `null` (clear).
mod double_option {
    use serde::{Deserialize, Deserializer};

    pub fn deserialize<'de, D, T>(d: D) -> Result<Option<Option<T>>, D::Error>
    where
        D: Deserializer<'de>,
        T: Deserialize<'de>,
    {
        Ok(Some(Option::<T>::deserialize(d)?))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UpdateBilling {
    #[serde(default)]
    billing_mode: Option<String>,
    /// Postpaid limit; `null` = no limit.
    #[serde(default, with = "double_option")]
    credit_limit_inr: Option<Option<f64>>,
    #[serde(default)]
    low_balance_inr: Option<f64>,
    /// Overrides of the default rate card; `null` = use the default.
    #[serde(default, with = "double_option")]
    rates: Option<Option<Value>>,
}

fn amount(name: &str, v: f64) -> Result<i64, AppError> {
    if !v.is_finite() || !(0.0..=10_000_000.0).contains(&v) {
        return Err(AppError::bad_request(format!(
            "`{name}` must be between 0 and 10000000"
        )));
    }
    Ok(paise(v))
}

/// `GET /v1/admin/orgs/{id}/billing`: an organisation's account.
pub async fn get_org_billing(
    State(state): State<AppState>,
    _p: Principal,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let acct = billing::account(&state.db, TenantId(id)).await?;
    let (first, next) = billing::month_bounds(None)?;
    let mut out = acct.json();
    out["this_month"] = month_usage(&state, TenantId(id), first, next).await?;
    Ok(Json(out))
}

/// `PUT /v1/admin/orgs/{id}/billing`: prepaid or postpaid, credit limit,
/// warning level and the organisation's own rates.
pub async fn update_org_billing(
    State(state): State<AppState>,
    _p: Principal,
    Path(id): Path<Uuid>,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    let req: UpdateBilling = parse(&body)?;
    if req
        .billing_mode
        .as_deref()
        .is_some_and(|m| m != "prepaid" && m != "postpaid")
    {
        return Err(AppError::bad_request("`billing_mode` must be prepaid or postpaid").into());
    }
    let credit_limit = match req.credit_limit_inr {
        Some(Some(v)) => Some(Some(amount("credit_limit_inr", v)?)),
        Some(None) => Some(None),
        None => None,
    };
    let low = req
        .low_balance_inr
        .map(|v| amount("low_balance_inr", v))
        .transpose()?;
    let rates = match &req.rates {
        Some(raw) => {
            let base = billing::default_rates(&state.db).await?;
            Some(billing::clean_overrides(
                &base,
                raw.as_ref().unwrap_or(&Value::Null),
            )?)
        }
        None => None,
    };
    let done = sqlx::query(
        "UPDATE tenants SET billing_mode = COALESCE($2, billing_mode), \
           credit_limit_paise = CASE WHEN $3 THEN $4 ELSE credit_limit_paise END, \
           low_balance_paise = COALESCE($5, low_balance_paise), \
           rates = CASE WHEN $6 THEN $7 ELSE rates END, updated_at = now() \
         WHERE id = $1",
    )
    .bind(id)
    .bind(&req.billing_mode)
    .bind(credit_limit.is_some())
    .bind(credit_limit.flatten())
    .bind(low)
    .bind(rates.is_some())
    .bind(rates.flatten())
    .execute(&state.db)
    .await
    .map_err(AppError::from)?;
    if done.rows_affected() == 0 {
        return Err(AppError::not_found("organisation not found").into());
    }
    tracing::info!(org = %id, "billing settings changed");
    Ok(Json(
        billing::account(&state.db, TenantId(id)).await?.json(),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Credit {
    /// `topup` (money received) or `adjustment` (correction, either sign).
    kind: String,
    amount_inr: f64,
    #[serde(default)]
    note: String,
}

/// `POST /v1/admin/orgs/{id}/credits`: add money or correct the balance.
pub async fn add_credit(
    State(state): State<AppState>,
    p: Principal,
    Path(id): Path<Uuid>,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    let req: Credit = parse(&body)?;
    let note = req.note.trim();
    if note.chars().count() > 200 {
        return Err(AppError::bad_request("`note` must be at most 200 characters").into());
    }
    let amount_paise = match req.kind.as_str() {
        "topup" => {
            let a = amount("amount_inr", req.amount_inr)?;
            if a == 0 {
                return Err(AppError::bad_request("a top-up must be more than ₹0").into());
            }
            a
        }
        "adjustment" => {
            let a = amount("amount_inr", req.amount_inr.abs())? * req.amount_inr.signum() as i64;
            if a == 0 {
                return Err(AppError::bad_request("an adjustment cannot be ₹0").into());
            }
            if note.is_empty() {
                return Err(AppError::bad_request("say why in `note`").into());
            }
            a
        }
        _ => return Err(AppError::bad_request("`kind` must be topup or adjustment").into()),
    };
    let note = if note.is_empty() { "Top-up" } else { note };
    let balance = billing::credit(
        &state.db,
        TenantId(id),
        &req.kind,
        amount_paise,
        note,
        p.user_id(),
    )
    .await?;
    tracing::info!(org = %id, kind = %req.kind, amount = %billing::rupees(amount_paise), balance = %billing::rupees(balance), "balance credited");
    Ok(Json(
        billing::account(&state.db, TenantId(id)).await?.json(),
    ))
}

type OverviewRow = (
    Uuid,
    String,
    String,
    String,
    String,
    i64,
    Option<i64>,
    i64,
    Option<Value>,
    i64,
    i64,
    i64,
    f64,
    f64,
);

/// `GET /v1/admin/billing/overview?month=`: per organisation, what was
/// charged against what the calls really cost, and the margin (before GST).
pub async fn overview(
    State(state): State<AppState>,
    _p: Principal,
    Query(q): Query<MonthQuery>,
) -> ApiResult<Json<Value>> {
    let (first, next) = billing::month_bounds(q.month.as_deref())?;
    let window = |col: &str| {
        format!(
            "{col} >= ($1::date)::timestamp AT TIME ZONE 'Asia/Kolkata' \
             AND {col} < ($2::date)::timestamp AT TIME ZONE 'Asia/Kolkata'"
        )
    };
    let rows: Vec<OverviewRow> = sqlx::query_as(&format!(
        "SELECT t.id, t.name, t.slug, t.billing_mode, t.status, t.balance_paise, t.credit_limit_paise, \
           t.low_balance_paise, t.rates, \
           (SELECT count(*) FROM calls c WHERE c.tenant_id = t.id AND {calls}), \
           COALESCE((SELECT sum(-b.amount_paise) FROM billing_ledger b \
             WHERE b.tenant_id = t.id AND b.kind IN ('call', 'number_rental') AND {ledger}), 0)::int8, \
           COALESCE((SELECT sum((c.charge_breakdown->>'subtotal_paise')::int8) FROM billing_ledger b \
             JOIN calls c ON c.id = b.call_id WHERE b.tenant_id = t.id AND b.kind = 'call' AND {ledger}), 0)::int8, \
           COALESCE((SELECT sum(c.cost_inr + COALESCE(c.telephony_cost_inr, 0)) FROM calls c \
             WHERE c.tenant_id = t.id AND {calls}), 0)::float8, \
           COALESCE((SELECT sum(s.cost_inr) FROM spend_ledger s WHERE s.tenant_id = t.id AND {spend}), 0)::float8 \
         FROM tenants t ORDER BY t.name",
        calls = window("c.created_at"),
        ledger = window("b.created_at"),
        spend = window("s.created_at"),
    ))
    .bind(first)
    .bind(next)
    .fetch_all(&state.db)
    .await
    .map_err(AppError::from)?;
    let default = billing::default_rates(&state.db).await?;
    let mut totals = (0i64, 0i64, 0.0f64);
    let orgs: Vec<Value> = rows
        .into_iter()
        .map(|r| {
            let acct_row: AccountRow = (r.3.clone(), r.4.clone(), r.5, r.6, r.7, r.8.clone());
            let acct = Account::from_row(acct_row, &default);
            let cost = r.12 + r.13;
            totals.0 += r.10;
            totals.1 += r.11;
            totals.2 += cost;
            json!({
                "id": r.0,
                "name": r.1,
                "slug": r.2,
                "status": r.4,
                "account": acct.json(),
                "calls": r.9,
                "charged": inr(r.10),
                "charged_excl_gst": inr(r.11),
                "real_cost_excl_gst": (cost * 100.0).round() / 100.0,
                "margin_excl_gst": ((inr(r.11) - cost) * 100.0).round() / 100.0,
            })
        })
        .collect();
    Ok(Json(json!({
        "month": first.format("%Y-%m").to_string(),
        "default_rates": default,
        "orgs": orgs,
        "totals": {
            "charged": inr(totals.0),
            "charged_excl_gst": inr(totals.1),
            "real_cost_excl_gst": (totals.2 * 100.0).round() / 100.0,
            "margin_excl_gst": ((inr(totals.1) - totals.2) * 100.0).round() / 100.0,
        },
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csv_fields_are_safe() {
        assert_eq!(csv_field("AI agent 2m 05s"), "AI agent 2m 05s");
        assert_eq!(csv_field("a, b"), "\"a, b\"");
        assert_eq!(csv_field("say \"hi\""), "\"say \"\"hi\"\"\"");
        assert_eq!(csv_field("=HYPERLINK(1)"), "'=HYPERLINK(1)");
        assert_eq!(csv_field("-12.50"), "-12.50");
    }
}
