//! Router assembly.

use std::time::Duration;

use axum::{
    extract::{DefaultBodyLimit, Request},
    http::StatusCode,
    middleware::{from_fn, from_fn_with_state},
    routing::{delete, get, post, put},
    Json, Router,
};
use common::AppError;
use serde_json::{json, Value};
use tower::ServiceBuilder;
use tower_http::{
    request_id::{MakeRequestUuid, PropagateRequestIdLayer, SetRequestIdLayer},
    timeout::TimeoutLayer,
    trace::TraceLayer,
};

/// Longest a `/v1` request may take. The slowest legitimate ones (an AI
/// prompt edit, a manual call review) finish in well under this; the
/// dashboard proxy gives up at 60 s.
const API_TIMEOUT: Duration = Duration::from_secs(45);

use crate::{
    error::ApiError,
    middleware::{authenticate, track_http},
    routes::{
        admin, agents, api_keys, auth, billing, calls, campaigns, contacts, desk, health, ivr, kb,
        mcp, metrics, plivo, providers, recordings, share, stats, users, voices,
    },
    state::AppState,
};

/// Builds the full application router.
///
/// - `/healthz`, `/readyz`, `/metrics`: unauthenticated operations endpoints.
/// - `/v1/auth/login`: sign-in, no credentials.
/// - `/v1/*`: REST API, needs a sign-in token or API key (`services::auth`).
/// - `/plivo/*`: Plivo webhooks (signature-checked) and the media WebSocket (token-checked).
pub fn build_router(state: AppState) -> Router {
    let mut api = Router::new()
        .route("/v1/ping", get(ping))
        .route("/v1/me", get(auth::me))
        .route("/v1/me/password", put(auth::change_password))
        .route("/v1/me/phone", put(auth::set_phone))
        .route("/v1/auth/logout", post(auth::logout))
        .route("/v1/users", get(users::list_users).post(users::create_user))
        .route(
            "/v1/users/{id}",
            put(users::update_user).delete(users::delete_user),
        )
        .route(
            "/v1/api-keys",
            get(api_keys::list_keys).post(api_keys::create_key),
        )
        .route("/v1/api-keys/{id}", delete(api_keys::revoke_key))
        .route(
            "/v1/contacts",
            get(contacts::list_contacts).post(contacts::create_contact),
        )
        .route("/v1/contacts/import", post(contacts::import_contacts))
        .route(
            "/v1/campaigns",
            get(campaigns::list_campaigns).post(campaigns::create_campaign),
        )
        .route(
            "/v1/campaigns/{id}",
            get(campaigns::get_campaign)
                .put(campaigns::update_campaign)
                .delete(campaigns::delete_campaign),
        )
        .route(
            "/v1/campaigns/{id}/leads",
            get(campaigns::list_leads).post(campaigns::add_leads),
        )
        .route(
            "/v1/campaigns/{id}/leads/{lead}",
            delete(campaigns::delete_lead),
        )
        .route("/v1/campaigns/{id}/estimate", get(campaigns::estimate))
        .route("/v1/campaigns/{id}/start", post(campaigns::start))
        .route("/v1/campaigns/{id}/pause", post(campaigns::pause))
        .route("/v1/campaigns/{id}/cancel", post(campaigns::cancel))
        .route(
            "/v1/contacts/{id}",
            get(contacts::get_contact)
                .put(contacts::update_contact)
                .delete(contacts::delete_contact),
        )
        .route(
            "/v1/admin/orgs",
            get(admin::list_orgs).post(admin::create_org),
        )
        .route(
            "/v1/admin/orgs/{id}",
            get(admin::get_org).put(admin::update_org),
        )
        .route(
            "/v1/admin/orgs/{id}/billing",
            get(billing::get_org_billing).put(billing::update_org_billing),
        )
        .route("/v1/admin/orgs/{id}/credits", post(billing::add_credit))
        .route(
            "/v1/admin/billing/rates",
            get(billing::get_rates).put(billing::put_rates),
        )
        .route("/v1/admin/billing/overview", get(billing::overview))
        .route("/v1/admin/providers", get(providers::get))
        .route("/v1/admin/providers/keys", put(providers::put_keys))
        .route(
            "/v1/admin/providers/keys/from-env",
            post(providers::keys_from_env),
        )
        .route(
            "/v1/admin/providers/keys/{name}",
            delete(providers::delete_key),
        )
        .route("/v1/admin/providers/test", post(providers::test))
        .route("/v1/admin/providers/settings", put(providers::put_settings))
        .route("/v1/admin/providers/estimate", get(providers::estimate))
        .route("/v1/estimate", get(providers::org_estimate))
        .route(
            "/v1/admin/numbers",
            get(ivr::admin_list_numbers).post(ivr::admin_add_number),
        )
        .route(
            "/v1/admin/numbers/{id}",
            put(ivr::admin_update_number).delete(ivr::admin_delete_number),
        )
        .route(
            "/v1/admin/numbers/{id}/connect",
            post(ivr::admin_connect_number),
        )
        .route("/v1/numbers", get(ivr::list_numbers))
        .route("/v1/numbers/{id}", put(ivr::update_number))
        .route("/v1/ivr-menus", get(ivr::list_menus).post(ivr::create_menu))
        .route("/v1/ivr-menus/preview", post(ivr::preview))
        .route("/v1/voices/preview", post(voices::preview))
        .route(
            "/v1/admin/voices",
            get(voices::sync_status).post(voices::sync_now),
        )
        .route(
            "/v1/ivr-menus/{id}",
            get(ivr::get_menu)
                .put(ivr::update_menu)
                .delete(ivr::delete_menu),
        )
        .route("/v1/desk/ticket", post(desk::ticket))
        .route("/v1/desk/calls", post(desk::click_to_call))
        .route(
            "/v1/recordings",
            get(recordings::list)
                .post(recordings::upload)
                .layer(DefaultBodyLimit::max(4 * 1024 * 1024)),
        )
        .route(
            "/v1/recordings/{id}",
            axum::routing::delete(recordings::remove),
        )
        .route("/v1/recordings/{id}/audio", get(recordings::audio))
        .route("/v1/calls/{id}/recording-link", post(share::create))
        .route(
            "/v1/settings/sharing",
            get(share::get_settings).put(share::put_settings),
        )
        .route("/v1/live", get(desk::live))
        .route(
            "/v1/hold-sound",
            get(desk::get_hold_sound).put(desk::set_hold_sound),
        )
        .route(
            "/v1/hold-sound/preview/{sound}",
            get(desk::preview_hold_sound),
        )
        .route("/v1/metrics", get(metrics::metrics))
        .route("/v1/teams", get(desk::list_teams).post(desk::create_team))
        .route(
            "/v1/teams/{id}",
            put(desk::update_team).delete(desk::delete_team),
        )
        .route("/v1/billing", get(billing::summary))
        .route("/v1/billing/ledger", get(billing::ledger))
        .route("/v1/billing/statement.csv", get(billing::statement))
        .route("/v1/calls", post(calls::create_call).get(calls::list_calls))
        .route("/v1/calls/{id}", get(calls::get_call))
        .route("/v1/calls/{id}/hangup", post(calls::hangup_call))
        .route("/v1/calls/{id}/feedback", post(calls::call_feedback))
        .route("/v1/calls/{id}/review", post(calls::review_call))
        .route("/v1/costs", get(calls::cost_summary))
        .route("/v1/stats", get(stats::stats))
        .route(
            "/v1/agents",
            get(agents::list_agents).post(agents::create_agent),
        )
        .route(
            "/v1/agents/{id}",
            get(agents::get_agent)
                .put(agents::update_agent)
                .delete(agents::delete_agent),
        )
        .route("/v1/agents/prompt-edit", post(agents::edit_prompt))
        .route(
            "/v1/agents/{id}/training",
            get(agents::get_training).put(agents::put_training),
        )
        .route("/v1/agents/{id}/train.md", get(agents::download_training))
        .route("/v1/agents/{id}/lessons", get(agents::list_lessons))
        .route(
            "/v1/agents/{id}/lessons/{lesson}/apply",
            post(agents::apply_lesson),
        )
        .route(
            "/v1/agents/{id}/lessons/{lesson}/reject",
            post(agents::reject_lesson),
        )
        .route("/v1/options", get(stats::options))
        .route("/v1/knowledge-bases", post(kb::create_kb).get(kb::list_kbs))
        .route("/v1/knowledge-bases/{id}", delete(kb::delete_kb))
        .route(
            "/v1/knowledge-bases/{id}/documents/{doc}",
            get(kb::get_document).delete(kb::delete_document),
        )
        .route(
            "/v1/knowledge-bases/{id}/documents",
            post(kb::upload_document)
                .get(kb::list_documents)
                .layer(DefaultBodyLimit::max(kb::MAX_UPLOAD_BYTES + 64 * 1024)),
        )
        .route("/v1/knowledge-bases/{id}/search", post(kb::search))
        .route("/v1/knowledge-bases/{id}/crawl", post(kb::start_crawl))
        .route("/v1/knowledge-bases/{id}/crawls", get(kb::list_crawls))
        .route(
            "/v1/knowledge-bases/{id}/documents/{doc}/optimise",
            post(kb::optimise_document),
        )
        .route(
            "/v1/knowledge-bases/{id}/details",
            get(kb::get_details).put(kb::put_details),
        )
        // MCP for assistants: same keys, same permissions, per tool.
        .route(
            "/mcp",
            post(mcp::post)
                .get(mcp::not_allowed)
                .delete(mcp::not_allowed),
        );
    if state.config.is_local() {
        api = api.route("/v1/dev/sim-calls", post(calls::create_sim_call));
    }
    // Timeout first (innermost), so a request that waits on a stuck
    // provider or database is cut off after auth has passed.
    let api = api
        .route_layer(TimeoutLayer::with_status_code(
            StatusCode::GATEWAY_TIMEOUT,
            API_TIMEOUT,
        ))
        .route_layer(from_fn_with_state(state.clone(), authenticate));

    // No credentials: sign-in is rate-limited per username instead.
    let public = Router::new()
        .route("/v1/auth/login", post(auth::login))
        // Authenticated by a one-time ticket from /v1/desk/ticket.
        .route("/desk/ws", get(desk::ws))
        // The signed, expiring link is the permission.
        .route("/share/recordings/{token}", get(share::download));

    let plivo = Router::new()
        .route("/plivo/answer/{id}", post(plivo::answer))
        .route("/plivo/ring/{id}", post(plivo::ring))
        .route("/plivo/hangup/{id}", post(plivo::hangup))
        .route("/plivo/inbound", post(plivo::inbound))
        .route("/plivo/leg/answer/{id}", post(plivo::leg_answer))
        .route("/plivo/leg/ring/{id}", post(plivo::leg_ring))
        .route("/plivo/leg/hangup/{id}", post(plivo::leg_hangup))
        .route("/plivo/inbound-hangup", post(plivo::inbound_hangup))
        .route("/plivo/recording/{id}", post(plivo::recording))
        .route("/plivo/stream-status/{id}", post(plivo::stream_status))
        .route("/plivo/stream/{id}", get(plivo::stream));

    let ops = Router::new()
        .route("/healthz", get(health::healthz))
        .route("/readyz", get(health::readyz))
        .route("/metrics", get(health::metrics));

    Router::new()
        .merge(ops)
        .merge(api)
        .merge(public)
        .merge(plivo)
        .route_layer(from_fn(track_http))
        .fallback(not_found)
        .layer(
            ServiceBuilder::new()
                .layer(SetRequestIdLayer::x_request_id(MakeRequestUuid))
                .layer(TraceLayer::new_for_http().make_span_with(|req: &Request| {
                    let request_id = req
                        .headers()
                        .get("x-request-id")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("-");
                    tracing::info_span!(
                        "http",
                        method = %req.method(),
                        path = %req.uri().path(),
                        request_id = %request_id,
                    )
                }))
                .layer(PropagateRequestIdLayer::x_request_id()),
        )
        .with_state(state)
}

/// Authenticated no-op, handy for checking an API key.
async fn ping() -> Json<Value> {
    Json(json!({ "ok": true }))
}

async fn not_found() -> ApiError {
    ApiError(AppError::not_found("no such route"))
}
