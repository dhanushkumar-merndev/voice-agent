//! Phone numbers (platform pool, organisation routes) and IVR menus.

use axum::{
    body::Bytes,
    extract::{Path, State},
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use chrono::{DateTime, Utc};
use common::{ids::TenantId, AppError, ErrorCode};
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::{
    error::ApiResult,
    services::{
        auth::Principal,
        billing,
        ivr::{self, Action, MenuOption},
        util::{is_e164, is_language},
    },
    state::AppState,
};

fn parse<T: serde::de::DeserializeOwned>(body: &[u8]) -> Result<T, AppError> {
    serde_json::from_slice(body)
        .map_err(|e| AppError::bad_request(format!("invalid JSON body: {e}")))
}

/// `Some(None)` when the field is `null`, `None` when it is missing.
fn double_option<'de, T, D>(d: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: serde::Deserializer<'de>,
{
    Option::<T>::deserialize(d).map(Some)
}

fn check_label(label: &str) -> Result<(), AppError> {
    if label.chars().count() > 100 {
        return Err(AppError::bad_request(
            "`label` must be at most 100 characters",
        ));
    }
    Ok(())
}

// ---------------------------------------------------------------- numbers

type NumberRow = (
    Uuid,
    Option<Uuid>,
    Option<String>,
    String,
    String,
    Option<Value>,
    DateTime<Utc>,
);

const NUMBER_SELECT: &str =
    "SELECT n.id, n.tenant_id, t.name, n.number, n.label, n.route, n.updated_at \
                             FROM phone_numbers n LEFT JOIN tenants t ON t.id = n.tenant_id";

fn number_json(r: NumberRow) -> Value {
    json!({
        "id": r.0,
        "org_id": r.1,
        "org_name": r.2,
        "number": r.3,
        "label": r.4,
        "route": r.5,
        "updated_at": r.6,
    })
}

/// `GET /v1/admin/numbers`: every number, assigned or not.
pub async fn admin_list_numbers(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let rows: Vec<NumberRow> = sqlx::query_as(&format!("{NUMBER_SELECT} ORDER BY n.number"))
        .fetch_all(&state.db)
        .await
        .map_err(AppError::from)?;
    let app = state
        .config
        .public_base_url
        .trim_end_matches('/')
        .to_owned();
    Ok(Json(json!({
        "numbers": rows.into_iter().map(number_json).collect::<Vec<_>>(),
        "plivo_configured": state.plivo.is_some(),
        "answer_url": format!("{app}/plivo/inbound"),
        "hangup_url": format!("{app}/plivo/inbound-hangup"),
    })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewNumber {
    number: String,
    #[serde(default)]
    label: String,
    #[serde(default)]
    org_id: Option<Uuid>,
}

async fn check_org(state: &AppState, org: Uuid) -> Result<(), AppError> {
    let found: Option<(Uuid,)> = sqlx::query_as("SELECT id FROM tenants WHERE id = $1")
        .bind(org)
        .fetch_optional(&state.db)
        .await?;
    found
        .map(|_| ())
        .ok_or_else(|| AppError::bad_request("that organisation does not exist"))
}

async fn number_by_id(state: &AppState, id: Uuid) -> Result<Value, AppError> {
    let row: NumberRow = sqlx::query_as(&format!("{NUMBER_SELECT} WHERE n.id = $1"))
        .bind(id)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(|| AppError::not_found("number not found"))?;
    Ok(number_json(row))
}

/// Starts rent for a number just given to an organisation.
async fn start_rent(state: &AppState, org: Option<Uuid>, number: &str) {
    if let Some(org) = org {
        if let Err(e) = billing::charge_rental(&state.db, TenantId(org), number).await {
            tracing::warn!(%number, error = %e, "could not charge number rent");
        }
    }
}

/// `POST /v1/admin/numbers` `{number, label?, org_id?}`: adds a number
/// rented on the Plivo account.
pub async fn admin_add_number(
    State(state): State<AppState>,
    body: Bytes,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let req: NewNumber = parse(&body)?;
    let number: String = req.number.chars().filter(|c| !c.is_whitespace()).collect();
    if !is_e164(&number) {
        return Err(AppError::bad_request("`number` must be E.164, like +918012345678").into());
    }
    check_label(&req.label)?;
    if let Some(org) = req.org_id {
        check_org(&state, org).await?;
    }
    let id = Uuid::now_v7();
    let inserted = sqlx::query(
        "INSERT INTO phone_numbers (id, tenant_id, number, label) VALUES ($1, $2, $3, $4) \
         ON CONFLICT (number) DO NOTHING",
    )
    .bind(id)
    .bind(req.org_id)
    .bind(&number)
    .bind(req.label.trim())
    .execute(&state.db)
    .await
    .map_err(AppError::from)?;
    if inserted.rows_affected() == 0 {
        return Err(AppError::new(ErrorCode::Conflict, "that number is already added").into());
    }
    start_rent(&state, req.org_id, &number).await;
    Ok((StatusCode::CREATED, Json(number_by_id(&state, id).await?)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AdminNumberUpdate {
    #[serde(default)]
    label: Option<String>,
    /// `null` returns the number to the pool.
    #[serde(default, deserialize_with = "double_option")]
    org_id: Option<Option<Uuid>>,
}

/// `PUT /v1/admin/numbers/{id}` `{label?, org_id?}`: gives a number to an
/// organisation (or back to the pool). A move clears its route.
pub async fn admin_update_number(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    let req: AdminNumberUpdate = parse(&body)?;
    if let Some(l) = &req.label {
        check_label(l)?;
    }
    if let Some(Some(org)) = req.org_id {
        check_org(&state, org).await?;
    }
    let current: Option<(Option<Uuid>, String)> =
        sqlx::query_as("SELECT tenant_id, number FROM phone_numbers WHERE id = $1")
            .bind(id)
            .fetch_optional(&state.db)
            .await
            .map_err(AppError::from)?;
    let (old_org, number) = current.ok_or_else(|| AppError::not_found("number not found"))?;
    let moved = req.org_id.is_some_and(|o| o != old_org);
    sqlx::query(
        "UPDATE phone_numbers SET label = COALESCE($2, label), \
           tenant_id = CASE WHEN $3 THEN $4 ELSE tenant_id END, \
           route = CASE WHEN $3 THEN NULL ELSE route END, updated_at = now() \
         WHERE id = $1",
    )
    .bind(id)
    .bind(req.label.as_deref().map(str::trim))
    .bind(moved)
    .bind(req.org_id.flatten())
    .execute(&state.db)
    .await
    .map_err(AppError::from)?;
    if moved {
        start_rent(&state, req.org_id.flatten(), &number).await;
    }
    Ok(Json(number_by_id(&state, id).await?))
}

/// `DELETE /v1/admin/numbers/{id}`.
pub async fn admin_delete_number(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    let done = sqlx::query("DELETE FROM phone_numbers WHERE id = $1")
        .bind(id)
        .execute(&state.db)
        .await
        .map_err(AppError::from)?;
    if done.rows_affected() == 0 {
        return Err(AppError::not_found("number not found").into());
    }
    Ok(StatusCode::NO_CONTENT)
}

/// Name of the Plivo application that sends inbound calls here.
const PLIVO_APP_NAME: &str = "voice-agents-inbound";

/// `POST /v1/admin/numbers/{id}/connect`: points the number at this
/// server on Plivo (creates or updates one Plivo application and links the
/// number to it). Changes the Plivo account; no call is placed.
pub async fn admin_connect_number(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let Some(plivo) = state.plivo.clone() else {
        return Err(
            AppError::new(ErrorCode::ProviderNotConfigured, "Plivo is not configured").into(),
        );
    };
    let (number,): (String,) = sqlx::query_as("SELECT number FROM phone_numbers WHERE id = $1")
        .bind(id)
        .fetch_optional(&state.db)
        .await
        .map_err(AppError::from)?
        .ok_or_else(|| AppError::not_found("number not found"))?;
    let base = state.config.public_base_url.trim_end_matches('/');
    let answer = format!("{base}/plivo/inbound");
    let hangup = format!("{base}/plivo/inbound-hangup");
    let app_id = plivo
        .ensure_application(PLIVO_APP_NAME, &answer, &hangup)
        .await
        .map_err(|e| AppError::new(ErrorCode::ProviderError, e.to_string()))?;
    plivo
        .link_number(&number, &app_id)
        .await
        .map_err(|e| AppError::new(ErrorCode::ProviderError, e.to_string()))?;
    tracing::info!(%number, %app_id, "number linked to the inbound application");
    Ok(Json(
        json!({ "number": number, "app_id": app_id, "answer_url": answer, "hangup_url": hangup }),
    ))
}

/// `GET /v1/numbers`: the organisation's numbers and what each does.
pub async fn list_numbers(State(state): State<AppState>, p: Principal) -> ApiResult<Json<Value>> {
    let rows: Vec<NumberRow> = sqlx::query_as(&format!(
        "{NUMBER_SELECT} WHERE n.tenant_id = $1 ORDER BY n.number"
    ))
    .bind(p.tenant.0)
    .fetch_all(&state.db)
    .await
    .map_err(AppError::from)?;
    Ok(Json(
        json!({ "numbers": rows.into_iter().map(number_json).collect::<Vec<_>>() }),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NumberUpdate {
    #[serde(default)]
    label: Option<String>,
    /// `null` = calls are not answered.
    #[serde(default, deserialize_with = "double_option")]
    route: Option<Option<Action>>,
}

/// `PUT /v1/numbers/{id}` `{label?, route?}`: what the number does.
pub async fn update_number(
    State(state): State<AppState>,
    p: Principal,
    Path(id): Path<Uuid>,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    let req: NumberUpdate = parse(&body)?;
    if let Some(l) = &req.label {
        check_label(l)?;
    }
    if let Some(Some(a)) = &req.route {
        ivr::validate_action(&state, p.tenant, a).await?;
    }
    let route = req.route.as_ref().map(|r| {
        r.as_ref()
            .map(|a| serde_json::to_value(a).unwrap_or(Value::Null))
    });
    let done = sqlx::query(
        "UPDATE phone_numbers SET label = COALESCE($3, label), \
           route = CASE WHEN $4 THEN $5 ELSE route END, updated_at = now() \
         WHERE id = $1 AND tenant_id = $2",
    )
    .bind(id)
    .bind(p.tenant.0)
    .bind(req.label.as_deref().map(str::trim))
    .bind(route.is_some())
    .bind(route.flatten())
    .execute(&state.db)
    .await
    .map_err(AppError::from)?;
    if done.rows_affected() == 0 {
        return Err(AppError::not_found("number not found").into());
    }
    Ok(Json(number_by_id(&state, id).await?))
}

// ------------------------------------------------------------------ menus

type MenuRow = (
    Uuid,
    String,
    String,
    Option<String>,
    String,
    Value,
    Value,
    String,
    i32,
    i32,
    DateTime<Utc>,
);

const MENU_COLUMNS: &str =
    "id, name, language, voice, prompt, options, no_input, invalid_text, repeats, timeout_secs, updated_at";

fn menu_json(r: MenuRow) -> Value {
    json!({
        "id": r.0,
        "name": r.1,
        "language": r.2,
        "voice": r.3,
        "prompt": r.4,
        "options": r.5,
        "no_input": r.6,
        "invalid_text": r.7,
        "repeats": r.8,
        "timeout_secs": r.9,
        "updated_at": r.10,
    })
}

/// `GET /v1/ivr-menus`.
pub async fn list_menus(State(state): State<AppState>, p: Principal) -> ApiResult<Json<Value>> {
    let rows: Vec<MenuRow> = sqlx::query_as(&format!(
        "SELECT {MENU_COLUMNS} FROM ivr_menus WHERE tenant_id = $1 ORDER BY name"
    ))
    .bind(p.tenant.0)
    .fetch_all(&state.db)
    .await
    .map_err(AppError::from)?;
    Ok(Json(
        json!({ "menus": rows.into_iter().map(menu_json).collect::<Vec<_>>() }),
    ))
}

/// `GET /v1/ivr-menus/{id}`.
pub async fn get_menu(
    State(state): State<AppState>,
    p: Principal,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let row: MenuRow = sqlx::query_as(&format!(
        "SELECT {MENU_COLUMNS} FROM ivr_menus WHERE id = $1 AND tenant_id = $2"
    ))
    .bind(id)
    .bind(p.tenant.0)
    .fetch_optional(&state.db)
    .await
    .map_err(AppError::from)?
    .ok_or_else(|| AppError::not_found("IVR menu not found"))?;
    Ok(Json(menu_json(row)))
}

/// A menu as sent by the editor.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MenuBody {
    name: String,
    #[serde(default = "default_language")]
    language: String,
    #[serde(default)]
    voice: Option<String>,
    prompt: String,
    #[serde(default)]
    options: Vec<MenuOption>,
    #[serde(default = "hangup")]
    no_input: Action,
    #[serde(default)]
    invalid_text: String,
    #[serde(default = "two")]
    repeats: i32,
    #[serde(default = "six")]
    timeout_secs: i32,
}

fn default_language() -> String {
    "en-IN".into()
}
fn hangup() -> Action {
    Action::Hangup
}
fn two() -> i32 {
    2
}
fn six() -> i32 {
    6
}

async fn check_menu(state: &AppState, tenant: TenantId, m: &MenuBody) -> Result<(), AppError> {
    let n = m.name.trim().chars().count();
    if n == 0 || n > 100 {
        return Err(AppError::bad_request("`name` must be 1-100 characters"));
    }
    if !is_language(&m.language) || m.language == "auto" {
        return Err(AppError::bad_request(
            "`language` must be a BCP-47 code like hi-IN",
        ));
    }
    if m.voice.as_deref().is_some_and(|v| v.chars().count() > 50) {
        return Err(AppError::bad_request("`voice` is too long"));
    }
    let n = m.prompt.trim().chars().count();
    if n == 0 || n > 1000 {
        return Err(AppError::bad_request("`prompt` must be 1-1000 characters"));
    }
    if m.invalid_text.chars().count() > 300 {
        return Err(AppError::bad_request(
            "`invalid_text` must be at most 300 characters",
        ));
    }
    if !(1..=5).contains(&m.repeats) {
        return Err(AppError::bad_request("`repeats` must be 1-5"));
    }
    if !(2..=30).contains(&m.timeout_secs) {
        return Err(AppError::bad_request("`timeout_secs` must be 2-30"));
    }
    ivr::check_options(&m.options)?;
    for o in &m.options {
        ivr::validate_action(state, tenant, &o.action).await?;
    }
    ivr::validate_action(state, tenant, &m.no_input).await
}

async fn save_menu(
    state: &AppState,
    tenant: TenantId,
    id: Uuid,
    m: &MenuBody,
    new: bool,
) -> Result<(), AppError> {
    let sql = if new {
        "INSERT INTO ivr_menus (id, tenant_id, name, language, voice, prompt, options, no_input, invalid_text, repeats, timeout_secs) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)"
    } else {
        "UPDATE ivr_menus SET name = $3, language = $4, voice = $5, prompt = $6, options = $7, no_input = $8, \
           invalid_text = $9, repeats = $10, timeout_secs = $11, updated_at = now() \
         WHERE id = $1 AND tenant_id = $2"
    };
    let done = sqlx::query(sql)
        .bind(id)
        .bind(tenant.0)
        .bind(m.name.trim())
        .bind(&m.language)
        .bind(m.voice.as_deref().map(str::trim).filter(|v| !v.is_empty()))
        .bind(m.prompt.trim())
        .bind(sqlx::types::Json(&m.options))
        .bind(sqlx::types::Json(&m.no_input))
        .bind(m.invalid_text.trim())
        .bind(m.repeats)
        .bind(m.timeout_secs)
        .execute(&state.db)
        .await?;
    if done.rows_affected() == 0 {
        return Err(AppError::not_found("IVR menu not found"));
    }
    Ok(())
}

/// Warms the menu's prompt in the speech cache, so the first caller hears
/// it at once.
fn warm(state: &AppState, tenant: TenantId, m: &MenuBody) {
    let state = state.clone();
    let (language, voice, prompt) = (m.language.clone(), m.voice.clone(), m.prompt.clone());
    tokio::spawn(async move {
        ivr::say(&state, tenant, &language, voice.as_deref(), &prompt).await;
    });
}

/// `POST /v1/ivr-menus`.
pub async fn create_menu(
    State(state): State<AppState>,
    p: Principal,
    body: Bytes,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let m: MenuBody = parse(&body)?;
    check_menu(&state, p.tenant, &m).await?;
    let id = Uuid::now_v7();
    save_menu(&state, p.tenant, id, &m, true).await?;
    warm(&state, p.tenant, &m);
    let Json(out) = get_menu(State(state), p, Path(id)).await?;
    Ok((StatusCode::CREATED, Json(out)))
}

/// `PUT /v1/ivr-menus/{id}`: replaces the menu.
pub async fn update_menu(
    State(state): State<AppState>,
    p: Principal,
    Path(id): Path<Uuid>,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    let m: MenuBody = parse(&body)?;
    check_menu(&state, p.tenant, &m).await?;
    save_menu(&state, p.tenant, id, &m, false).await?;
    warm(&state, p.tenant, &m);
    get_menu(State(state), p, Path(id)).await
}

/// `DELETE /v1/ivr-menus/{id}`: refused while a number, menu or team
/// still sends callers to it.
pub async fn delete_menu(
    State(state): State<AppState>,
    p: Principal,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    let target = json!({ "type": "menu", "id": id });
    let used: Option<(String,)> = sqlx::query_as(
        "SELECT 'number ' || number FROM phone_numbers WHERE tenant_id = $1 AND route @> $2 \
         UNION ALL SELECT 'menu ' || name FROM ivr_menus WHERE tenant_id = $1 AND id <> $3 \
           AND (no_input @> $2 OR options @> jsonb_build_array(jsonb_build_object('action', $2))) \
         UNION ALL SELECT 'team ' || name FROM teams WHERE tenant_id = $1 AND fallback @> $2 \
         LIMIT 1",
    )
    .bind(p.tenant.0)
    .bind(&target)
    .bind(id)
    .fetch_optional(&state.db)
    .await
    .map_err(AppError::from)?;
    if let Some((what,)) = used {
        return Err(
            AppError::new(ErrorCode::Conflict, format!("{what} still uses this menu")).into(),
        );
    }
    let done = sqlx::query("DELETE FROM ivr_menus WHERE id = $1 AND tenant_id = $2")
        .bind(id)
        .bind(p.tenant.0)
        .execute(&state.db)
        .await
        .map_err(AppError::from)?;
    if done.rows_affected() == 0 {
        return Err(AppError::not_found("IVR menu not found").into());
    }
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PreviewBody {
    text: String,
    #[serde(default = "default_language")]
    language: String,
    #[serde(default)]
    voice: Option<String>,
}

/// `POST /v1/ivr-menus/preview` `{text, language?, voice?}`: the line as
/// callers will hear it (WAV). Cached, so playing it again is free.
pub async fn preview(
    State(state): State<AppState>,
    p: Principal,
    body: Bytes,
) -> ApiResult<Response> {
    crate::services::util::check_spend_rate(&state, p.tenant)?;
    let req: PreviewBody = parse(&body)?;
    let n = req.text.trim().chars().count();
    if n == 0 || n > 1000 {
        return Err(AppError::bad_request("`text` must be 1-1000 characters").into());
    }
    if !is_language(&req.language) || req.language == "auto" {
        return Err(AppError::bad_request("`language` must be a BCP-47 code like hi-IN").into());
    }
    let (clip, _) = ivr::say(
        &state,
        p.tenant,
        &req.language,
        req.voice.as_deref(),
        &req.text,
    )
    .await;
    if clip.is_empty() {
        return Err(AppError::new(ErrorCode::ProviderError, "speech could not be made").into());
    }
    let wav = audio::wav::mulaw_wav(&clip);
    Ok(([(header::CONTENT_TYPE, "audio/wav")], wav).into_response())
}
