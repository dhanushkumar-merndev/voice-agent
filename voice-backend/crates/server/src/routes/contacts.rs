//! `/v1/contacts`: the people an organisation calls, once per phone, with
//! every call to or from that phone.

use axum::{
    body::Bytes,
    extract::{Path, Query, State},
    http::StatusCode,
    Json,
};
use chrono::{DateTime, Utc};
use common::{mask::mask_phone, AppError, ErrorCode};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::{
    error::{ApiError, ApiResult},
    services::{
        auth::{Perm, Principal},
        contacts::{self, ContactInput, MAX_IMPORT},
    },
    state::AppState,
};

#[derive(sqlx::FromRow)]
struct Row {
    id: Uuid,
    phone: String,
    name: String,
    location: Option<String>,
    email: Option<String>,
    tags: Vec<String>,
    notes: Option<String>,
    details: Value,
    source: String,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    calls: i64,
    last_call_at: Option<DateTime<Utc>>,
    last_interest: Option<String>,
    campaigns: i64,
}

const SELECT: &str =
    "SELECT k.id, k.phone, k.name, k.location, k.email, k.tags, k.notes, k.details, k.source, \
       k.created_at, k.updated_at, COALESCE(s.calls, 0) AS calls, s.last_call_at, s.last_interest, \
       (SELECT count(*) FROM campaign_leads cl WHERE cl.tenant_id = k.tenant_id AND cl.phone = k.phone) AS campaigns \
     FROM contacts k LEFT JOIN LATERAL ( \
       SELECT count(*) AS calls, max(c.created_at) AS last_call_at, \
         (array_agg(c.extracted_fields->>'interest_level' ORDER BY c.created_at DESC) \
            FILTER (WHERE c.extracted_fields ? 'interest_level'))[1] AS last_interest \
       FROM calls c WHERE c.tenant_id = k.tenant_id AND c.to_number = k.phone) s ON true";

/// Staff who may place calls see numbers; read-only keys see the last 4 digits.
fn show_phone(p: &Principal, phone: &str) -> String {
    if p.can(Perm::Call) {
        phone.to_owned()
    } else {
        mask_phone(phone)
    }
}

fn row_json(p: &Principal, r: Row) -> Value {
    json!({
        "id": r.id,
        "phone": show_phone(p, &r.phone),
        "name": r.name,
        "location": r.location,
        "email": r.email,
        "tags": r.tags,
        "notes": r.notes,
        "details": r.details,
        "source": r.source,
        "created_at": r.created_at,
        "updated_at": r.updated_at,
        "calls": r.calls,
        "last_call_at": r.last_call_at,
        "last_interest": r.last_interest,
        "campaigns": r.campaigns,
    })
}

/// Query for [`list_contacts`].
#[derive(Debug, Deserialize)]
pub struct ListQuery {
    q: Option<String>,
    tag: Option<String>,
    limit: Option<i64>,
    offset: Option<i64>,
}

/// `GET /v1/contacts?q=&tag=&limit=&offset=`: newest-changed first, each
/// with how many calls it had and the last one's interest. `q` matches
/// name, location or phone digits.
pub async fn list_contacts(
    State(state): State<AppState>,
    p: Principal,
    Query(q): Query<ListQuery>,
) -> ApiResult<Json<Value>> {
    let limit = q.limit.unwrap_or(50).clamp(1, 500);
    let offset = q.offset.unwrap_or(0).max(0);
    let search = q.q.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let like = search.map(|s| {
        format!(
            "%{}%",
            s.replace('\\', "\\\\")
                .replace('%', "\\%")
                .replace('_', "\\_")
        )
    });
    // Read-only keys see masked numbers, so they cannot search by digits either.
    let digits = search
        .filter(|_| p.can(Perm::Call))
        .map(|s| s.chars().filter(char::is_ascii_digit).collect::<String>())
        .filter(|d| d.len() >= 3)
        .map(|d| format!("%{d}%"));
    let tag = q
        .tag
        .as_deref()
        .map(|t| t.trim().to_lowercase())
        .filter(|t| !t.is_empty());
    let filter = "k.tenant_id = $1 \
         AND ($2::text IS NULL OR k.name ILIKE $2 OR k.location ILIKE $2 OR ($3::text IS NOT NULL AND k.phone LIKE $3)) \
         AND ($4::text IS NULL OR $4 = ANY(k.tags))";
    let rows: Vec<Row> = sqlx::query_as(&format!(
        "{SELECT} WHERE {filter} ORDER BY k.updated_at DESC, k.id LIMIT $5 OFFSET $6"
    ))
    .bind(p.tenant.0)
    .bind(&like)
    .bind(&digits)
    .bind(&tag)
    .bind(limit)
    .bind(offset)
    .fetch_all(&state.db)
    .await
    .map_err(AppError::from)?;
    let (total,): (i64,) =
        sqlx::query_as(&format!("SELECT count(*) FROM contacts k WHERE {filter}"))
            .bind(p.tenant.0)
            .bind(&like)
            .bind(&digits)
            .bind(&tag)
            .fetch_one(&state.db)
            .await
            .map_err(AppError::from)?;
    let tags: Vec<(String, i64)> = sqlx::query_as(
        "SELECT t, count(*) FROM contacts, unnest(tags) t WHERE tenant_id = $1 GROUP BY t ORDER BY count(*) DESC, t LIMIT 100",
    )
    .bind(p.tenant.0)
    .fetch_all(&state.db)
    .await
    .map_err(AppError::from)?;
    Ok(Json(json!({
        "total": total,
        "limit": limit,
        "offset": offset,
        "tags": tags.into_iter().map(|(t, n)| json!({ "tag": t, "contacts": n })).collect::<Vec<_>>(),
        "contacts": rows.into_iter().map(|r| row_json(&p, r)).collect::<Vec<_>>(),
    })))
}

async fn fetch(state: &AppState, p: &Principal, id: Uuid) -> Result<Row, ApiError> {
    sqlx::query_as(&format!("{SELECT} WHERE k.id = $1 AND k.tenant_id = $2"))
        .bind(id)
        .bind(p.tenant.0)
        .fetch_optional(&state.db)
        .await
        .map_err(AppError::from)?
        .ok_or_else(|| ApiError(AppError::not_found("contact not found")))
}

fn parse<T: serde::de::DeserializeOwned>(body: &Bytes) -> Result<T, ApiError> {
    serde_json::from_slice(body)
        .map_err(|e| ApiError(AppError::bad_request(format!("invalid JSON body: {e}"))))
}

fn duplicate(e: sqlx::Error) -> ApiError {
    if let sqlx::Error::Database(d) = &e {
        if d.is_unique_violation() {
            return ApiError(AppError::new(
                ErrorCode::Conflict,
                "a contact with this phone number already exists",
            ));
        }
    }
    ApiError(AppError::from(e))
}

/// `POST /v1/contacts`: adds one contact; 409 when the phone is taken.
pub async fn create_contact(
    State(state): State<AppState>,
    p: Principal,
    body: Bytes,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let c = parse::<ContactInput>(&body)?
        .clean()
        .map_err(AppError::bad_request)?;
    let id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO contacts (id, tenant_id, phone, name, location, email, tags, notes, details, source) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, 'manual')",
    )
    .bind(id)
    .bind(p.tenant.0)
    .bind(&c.phone)
    .bind(&c.name)
    .bind(&c.location)
    .bind(&c.email)
    .bind(&c.tags)
    .bind(&c.notes)
    .bind(Value::Object(c.details))
    .execute(&state.db)
    .await
    .map_err(duplicate)?;
    Ok((
        StatusCode::CREATED,
        Json(row_json(&p, fetch(&state, &p, id).await?)),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ImportReq {
    contacts: Vec<Value>,
}

/// `POST /v1/contacts/import` `{contacts: [...]}` (up to 5,000): adds new
/// numbers and fills the gaps of known ones. Bad rows are skipped and
/// listed by row number (1 = first row).
pub async fn import_contacts(
    State(state): State<AppState>,
    p: Principal,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    let req: ImportReq = parse(&body)?;
    if req.contacts.is_empty() {
        return Err(ApiError(AppError::bad_request("`contacts` is empty")));
    }
    if req.contacts.len() > MAX_IMPORT {
        return Err(ApiError(AppError::bad_request(format!(
            "at most {MAX_IMPORT} contacts per import; split the file"
        ))));
    }
    let mut errors = Vec::new();
    let mut clean = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for (i, raw) in req.contacts.into_iter().enumerate() {
        let row = i + 1;
        let phone = raw
            .get("phone")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        match serde_json::from_value::<ContactInput>(raw)
            .map_err(|e| e.to_string())
            .and_then(ContactInput::clean)
        {
            Ok(c) if !seen.insert(c.phone.clone()) => errors.push(
                json!({ "row": row, "phone": phone, "error": "same phone as an earlier row" }),
            ),
            Ok(c) => clean.push(c),
            Err(e) => errors.push(json!({ "row": row, "phone": phone, "error": e })),
        }
    }
    let mut tx = state.db.begin().await.map_err(AppError::from)?;
    let (mut created, mut merged) = (0usize, 0usize);
    for c in &clean {
        let (_, new) = contacts::upsert(&mut tx, p.tenant, c, "import").await?;
        if new {
            created += 1;
        } else {
            merged += 1;
        }
    }
    tx.commit().await.map_err(AppError::from)?;
    Ok(Json(
        json!({ "created": created, "merged": merged, "errors": errors }),
    ))
}

/// `GET /v1/contacts/{id}`: the contact, every call to or from its phone
/// (newest first, with what each call found out) and its campaign entries.
pub async fn get_contact(
    State(state): State<AppState>,
    p: Principal,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let r = fetch(&state, &p, id).await?;
    type CallRow = (
        Uuid,
        DateTime<Utc>,
        String,
        String,
        Option<i32>,
        Option<String>,
        Option<Value>,
        Option<String>,
        Option<String>,
    );
    let calls: Vec<CallRow> = sqlx::query_as(
        "SELECT c.id, c.created_at, c.direction, c.status, c.duration_secs, g.name, c.extracted_fields, \
           c.end_reason, c.handled_by \
         FROM calls c LEFT JOIN agents g ON g.id = c.agent_id \
         WHERE c.tenant_id = $1 AND c.to_number = $2 ORDER BY c.created_at DESC LIMIT 200",
    )
    .bind(p.tenant.0)
    .bind(&r.phone)
    .fetch_all(&state.db)
    .await
    .map_err(AppError::from)?;
    let history: Vec<Value> = calls
        .into_iter()
        .map(|c| {
            let x = c.6.unwrap_or(Value::Null);
            let custom = x
                .get("custom")
                .cloned()
                .unwrap_or(Value::Object(Map::new()));
            json!({
                "call_id": c.0,
                "created_at": c.1,
                "direction": c.2,
                "status": c.3,
                "duration_secs": c.4,
                "agent_name": c.5,
                "interest_level": x.get("interest_level"),
                "summary": x.get("summary"),
                "name": x.get("name"),
                "outcome": custom.get(crate::services::crm::OUTCOME_FIELD),
                "fields": custom,
                "end_reason": c.7,
                "handled_by": c.8.as_deref().unwrap_or("ai"),
            })
        })
        .collect();
    type LeadRow = (
        Uuid,
        Uuid,
        String,
        String,
        i32,
        Option<String>,
        Option<String>,
        Option<Value>,
        DateTime<Utc>,
    );
    let leads: Vec<LeadRow> = sqlx::query_as(
        "SELECT l.id, l.campaign_id, cp.name, l.status, l.attempts, l.quality, l.outcome, l.result, l.updated_at \
         FROM campaign_leads l JOIN campaigns cp ON cp.id = l.campaign_id \
         WHERE l.tenant_id = $1 AND l.phone = $2 ORDER BY l.created_at DESC LIMIT 100",
    )
    .bind(p.tenant.0)
    .bind(&r.phone)
    .fetch_all(&state.db)
    .await
    .map_err(AppError::from)?;
    let campaigns: Vec<Value> = leads
        .into_iter()
        .map(|l| {
            json!({
                "lead_id": l.0,
                "campaign_id": l.1,
                "campaign_name": l.2,
                "status": l.3,
                "attempts": l.4,
                "quality": l.5,
                "outcome": l.6,
                "result": l.7,
                "updated_at": l.8,
            })
        })
        .collect();
    let mut out = row_json(&p, r);
    out["history"] = json!(history);
    out["campaigns"] = json!(campaigns);
    Ok(Json(out))
}

/// `PUT /v1/contacts/{id}`: replaces the contact's fields (the same body as
/// creating one).
pub async fn update_contact(
    State(state): State<AppState>,
    p: Principal,
    Path(id): Path<Uuid>,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    let c = parse::<ContactInput>(&body)?
        .clean()
        .map_err(AppError::bad_request)?;
    let done = sqlx::query(
        "UPDATE contacts SET phone = $3, name = $4, location = $5, email = $6, tags = $7, notes = $8, \
           details = $9, updated_at = now() WHERE id = $1 AND tenant_id = $2",
    )
    .bind(id)
    .bind(p.tenant.0)
    .bind(&c.phone)
    .bind(&c.name)
    .bind(&c.location)
    .bind(&c.email)
    .bind(&c.tags)
    .bind(&c.notes)
    .bind(Value::Object(c.details))
    .execute(&state.db)
    .await
    .map_err(duplicate)?;
    if done.rows_affected() == 0 {
        return Err(ApiError(AppError::not_found("contact not found")));
    }
    Ok(Json(row_json(&p, fetch(&state, &p, id).await?)))
}

/// `DELETE /v1/contacts/{id}`: removes the contact; its calls stay.
pub async fn delete_contact(
    State(state): State<AppState>,
    p: Principal,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    let done = sqlx::query("DELETE FROM contacts WHERE id = $1 AND tenant_id = $2")
        .bind(id)
        .bind(p.tenant.0)
        .execute(&state.db)
        .await
        .map_err(AppError::from)?;
    if done.rows_affected() == 0 {
        return Err(ApiError(AppError::not_found("contact not found")));
    }
    Ok(StatusCode::NO_CONTENT)
}
