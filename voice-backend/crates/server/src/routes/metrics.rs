//! `GET /v1/metrics`: the dashboard's Metrics page.

use axum::{
    extract::{Query, State},
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::{error::ApiResult, services::auth::Principal, services::sysmon, state::AppState};

/// Query.
#[derive(Debug, Deserialize)]
pub struct MetricsQuery {
    /// Only samples after this time (Unix ms), so the page can poll for
    /// just the new ones. Omit for the whole 30 minutes.
    #[serde(default)]
    since: i64,
}

/// Live figures and their last 30 minutes, sampled every 2 s. An
/// organisation's admins see their organisation; the platform owner also
/// sees the whole server (CPU, memory, database, requests) and every
/// organisation's live figures.
pub async fn metrics(
    State(state): State<AppState>,
    p: Principal,
    Query(q): Query<MetricsQuery>,
) -> ApiResult<Json<Value>> {
    let org = json!({
        "id": p.tenant,
        "samples": sysmon::org_history(p.tenant, q.since),
    });
    if !p.is_platform() {
        return Ok(Json(
            json!({ "interval_secs": sysmon::INTERVAL.as_secs(), "org": org, "server": null }),
        ));
    }

    let (samples, latest) = sysmon::server_history(q.since);
    let ids: Vec<uuid::Uuid> = latest.iter().map(|(t, _)| t.0).collect();
    let names: Vec<(uuid::Uuid, String)> = if ids.is_empty() {
        Vec::new()
    } else {
        sqlx::query_as("SELECT id, name FROM tenants WHERE id = ANY($1)")
            .bind(&ids)
            .fetch_all(&state.db)
            .await?
    };
    let mut orgs: Vec<Value> = latest
        .into_iter()
        .filter(|(_, o)| o.calls > 0 || o.staff_connected > 0 || o.held_rupees > 0.0)
        .map(|(t, o)| {
            let name = names
                .iter()
                .find(|(id, _)| *id == t.0)
                .map(|(_, n)| n.clone());
            json!({
                "id": t, "name": name, "calls": o.calls, "stages": o.stages,
                "staff_connected": o.staff_connected, "staff_online": o.staff_online,
                "staff_busy": o.staff_busy, "held_rupees": o.held_rupees,
            })
        })
        .collect();
    orgs.sort_by(|a, b| b["calls"].as_u64().cmp(&a["calls"].as_u64()));

    Ok(Json(json!({
        "interval_secs": sysmon::INTERVAL.as_secs(),
        "org": org,
        "server": {
            "limits": sysmon::limits(&state),
            "samples": samples,
            "orgs": orgs,
        },
    })))
}
