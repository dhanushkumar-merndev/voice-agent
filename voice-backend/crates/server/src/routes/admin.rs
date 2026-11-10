//! Platform owner: organisations.

use axum::{
    body::Bytes,
    extract::{Path, State},
    http::StatusCode,
    Json,
};
use common::{ids::TenantId, AppError, ErrorCode};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::{
    error::ApiResult,
    routes::users,
    services::auth::{self, Principal},
    services::billing,
    state::AppState,
};

/// Products an organisation can be given.
const FEATURES: [&str; 4] = ["ai", "ivr", "staff_calling", "api"];

fn parse<T: serde::de::DeserializeOwned>(body: &[u8]) -> Result<T, AppError> {
    serde_json::from_slice(body)
        .map_err(|e| AppError::bad_request(format!("invalid JSON body: {e}")))
}

fn clean_slug(raw: &str) -> Result<String, AppError> {
    let s = raw.trim().to_ascii_lowercase();
    let ok = (2..=63).contains(&s.len())
        && s.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
        && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    if ok {
        Ok(s)
    } else {
        Err(AppError::bad_request(
            "`slug` must be 2-63 characters: lowercase letters, digits and dashes",
        ))
    }
}

fn clean_features(raw: &Map<String, Value>) -> Result<Value, AppError> {
    let mut out = Map::new();
    for f in FEATURES {
        out.insert(
            f.to_owned(),
            json!(raw.get(f).and_then(Value::as_bool).unwrap_or(false)),
        );
    }
    if let Some(unknown) = raw.keys().find(|k| !FEATURES.contains(&k.as_str())) {
        return Err(AppError::bad_request(format!(
            "unknown feature `{unknown}`; known: {}",
            FEATURES.join(", ")
        )));
    }
    Ok(Value::Object(out))
}

/// `GET /v1/admin/orgs`: every organisation with people and recent calls.
pub async fn list_orgs(State(state): State<AppState>, _p: Principal) -> ApiResult<Json<Value>> {
    #[allow(clippy::type_complexity)]
    let rows: Vec<(Uuid, String, String, String, Value, i32, chrono::DateTime<chrono::Utc>, i64, i64, String, i64, Option<i64>, i64, Option<Value>)> =
        sqlx::query_as(
            "SELECT t.id, t.name, t.slug, t.status, t.features, t.max_concurrent_calls, t.created_at, \
               (SELECT count(*) FROM users u WHERE u.tenant_id = t.id), \
               (SELECT count(*) FROM calls c WHERE c.tenant_id = t.id AND c.created_at > now() - interval '30 days'), \
               t.billing_mode, t.balance_paise, t.credit_limit_paise, t.low_balance_paise, t.rates \
             FROM tenants t ORDER BY t.created_at",
        )
        .fetch_all(&state.db)
        .await
        .map_err(AppError::from)?;
    let default = billing::default_rates(&state.db).await?;
    let orgs: Vec<Value> = rows
        .into_iter()
        .map(|r| {
            let acct =
                billing::Account::from_row((r.9, r.3.clone(), r.10, r.11, r.12, r.13), &default);
            json!({
                "id": r.0, "name": r.1, "slug": r.2, "status": r.3, "features": r.4,
                "max_concurrent_calls": r.5, "created_at": r.6, "users": r.7, "calls_30d": r.8,
                "billing": acct.json(),
            })
        })
        .collect();
    Ok(Json(json!({ "orgs": orgs })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateOrg {
    name: String,
    slug: String,
    #[serde(default)]
    features: Option<Map<String, Value>>,
    #[serde(default)]
    max_concurrent_calls: Option<i32>,
    /// `{username, display_name, password, phone?}` for the first admin.
    #[serde(default)]
    admin: Option<Value>,
    /// `prepaid` (default: calls need a balance) or `postpaid`.
    #[serde(default)]
    billing_mode: Option<String>,
}

/// `POST /v1/admin/orgs`: a new organisation, optionally with its first admin.
pub async fn create_org(
    State(state): State<AppState>,
    _p: Principal,
    body: Bytes,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let req: CreateOrg = parse(&body)?;
    let name = req.name.trim();
    if name.is_empty() || name.chars().count() > 200 {
        return Err(AppError::bad_request("`name` must be 1-200 characters").into());
    }
    let slug = clean_slug(&req.slug)?;
    let features = match &req.features {
        Some(f) => clean_features(f)?,
        None => json!({ "ai": true, "ivr": true, "staff_calling": true, "api": true }),
    };
    let max = req.max_concurrent_calls.unwrap_or(10);
    if !(0..=1000).contains(&max) {
        return Err(AppError::bad_request("`max_concurrent_calls` must be 0-1000").into());
    }
    let mode = req.billing_mode.as_deref().unwrap_or("prepaid");
    if mode != "prepaid" && mode != "postpaid" {
        return Err(AppError::bad_request("`billing_mode` must be prepaid or postpaid").into());
    }
    let id = TenantId::new();
    sqlx::query(
        "INSERT INTO tenants (id, name, slug, features, max_concurrent_calls, billing_mode) \
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(id.0)
    .bind(name)
    .bind(&slug)
    .bind(&features)
    .bind(max)
    .bind(mode)
    .execute(&state.db)
    .await
    .map_err(|e| match &e {
        sqlx::Error::Database(d) if d.constraint() == Some("tenants_slug_idx") => {
            AppError::new(ErrorCode::Conflict, "that slug is taken")
        }
        _ => e.into(),
    })?;
    let admin = match req.admin {
        Some(a) => match users::create_first_admin(&state, id.0, a).await {
            Ok(u) => Some(u),
            Err(e) => {
                // Nothing references the new organisation yet.
                let _ = sqlx::query("DELETE FROM tenants WHERE id = $1")
                    .bind(id.0)
                    .execute(&state.db)
                    .await;
                return Err(e.into());
            }
        },
        None => None,
    };
    tracing::info!(org = %id, %slug, "organisation created");
    let mut org = auth::org_json(&state.db, id).await?;
    org["admin"] = json!(admin);
    Ok((StatusCode::CREATED, Json(org)))
}

/// `GET /v1/admin/orgs/{id}`.
pub async fn get_org(
    State(state): State<AppState>,
    _p: Principal,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    Ok(Json(auth::org_json(&state.db, TenantId(id)).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UpdateOrg {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    features: Option<Map<String, Value>>,
    #[serde(default)]
    max_concurrent_calls: Option<i32>,
}

/// `PUT /v1/admin/orgs/{id}`: rename, suspend or resume, products, call cap.
pub async fn update_org(
    State(state): State<AppState>,
    _p: Principal,
    Path(id): Path<Uuid>,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    let req: UpdateOrg = parse(&body)?;
    let name = req.name.as_deref().map(str::trim);
    if name.is_some_and(|n| n.is_empty() || n.chars().count() > 200) {
        return Err(AppError::bad_request("`name` must be 1-200 characters").into());
    }
    if req
        .status
        .as_deref()
        .is_some_and(|s| s != "active" && s != "suspended")
    {
        return Err(AppError::bad_request("`status` must be active or suspended").into());
    }
    let features = req.features.as_ref().map(clean_features).transpose()?;
    if req
        .max_concurrent_calls
        .is_some_and(|m| !(0..=1000).contains(&m))
    {
        return Err(AppError::bad_request("`max_concurrent_calls` must be 0-1000").into());
    }
    let done = sqlx::query(
        "UPDATE tenants SET name = COALESCE($2, name), status = COALESCE($3, status), \
           features = COALESCE($4, features), max_concurrent_calls = COALESCE($5, max_concurrent_calls), \
           updated_at = now() WHERE id = $1",
    )
    .bind(id)
    .bind(name)
    .bind(&req.status)
    .bind(features)
    .bind(req.max_concurrent_calls)
    .execute(&state.db)
    .await
    .map_err(AppError::from)?;
    if done.rows_affected() == 0 {
        return Err(AppError::not_found("organisation not found").into());
    }
    state.auth.forget_org(TenantId(id));
    tracing::info!(org = %id, status = ?req.status, "organisation updated");
    Ok(Json(auth::org_json(&state.db, TenantId(id)).await?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs_and_features() {
        assert_eq!(clean_slug(" Acme-Homes ").unwrap(), "acme-homes");
        assert!(clean_slug("a").is_err());
        assert!(clean_slug("acme homes").is_err());
        let f = clean_features(&serde_json::from_str(r#"{"ai": true}"#).unwrap()).unwrap();
        assert_eq!(f["ai"], true);
        assert_eq!(f["ivr"], false);
        assert!(clean_features(&serde_json::from_str(r#"{"sms": true}"#).unwrap()).is_err());
    }
}
