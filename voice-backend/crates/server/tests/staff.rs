//! Staff calling end to end against a local fake Plivo: screen offers
//! (the first person ignores, the next is offered after `offer_secs`),
//! ringing the staff mobile, audio relayed both ways, the transcript and the
//! charge; then click-to-call and the live board. Nothing leaves the machine.

#![allow(clippy::unwrap_used, clippy::expect_used, missing_docs)]

mod support;

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{
    body::Body,
    extract::{Path, State},
    http::{Request, StatusCode},
    routing::{delete, get, post},
    Json, Router,
};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use support::{call, login, ROOT};
use telephony::signature;
use tokio_tungstenite::tungstenite::Message;
use tower::ServiceExt;

const TOKEN: &str = "plivo-test-token";
const NUMBER: &str = "+918012345678";
const PHONE_A: &str = "+919800000001";
const PHONE_B: &str = "+919800000002";

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// What the fake Plivo was asked to do.
#[derive(Default)]
struct FakePlivo {
    calls: Vec<Value>,
    hangups: Vec<String>,
}

type Shared = Arc<Mutex<FakePlivo>>;

async fn fake_plivo() -> (u16, Shared) {
    let shared: Shared = Arc::default();
    let app = Router::new()
        .route(
            "/v1/Account/{id}/Call/",
            post(
                |State(s): State<Shared>, Json(body): Json<Value>| async move {
                    let mut f = s.lock().unwrap();
                    f.calls.push(body);
                    let n = f.calls.len();
                    (
                        StatusCode::CREATED,
                        Json(
                            json!({ "request_uuid": format!("req-{n}"), "message": "call fired" }),
                        ),
                    )
                },
            ),
        )
        .route(
            "/v1/Account/{id}/Call/{uuid}/",
            delete(
                |State(s): State<Shared>, Path((_, uuid)): Path<(String, String)>| async move {
                    s.lock().unwrap().hangups.push(uuid);
                    StatusCode::NO_CONTENT
                },
            )
            .get(|| async { StatusCode::NOT_FOUND }),
        )
        .route(
            "/v1/Account/{id}/Call/{uuid}/Record/",
            post(|| async { Json(json!({ "recording_id": null, "url": null })) }),
        )
        .route(
            "/v1/Account/{id}/Request/{uuid}/",
            delete(|| async { StatusCode::NO_CONTENT }),
        )
        .route(
            "/v1/Account/{id}/Recording/",
            get(|| async { Json(json!({ "objects": [] })) }),
        )
        .with_state(shared.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (port, shared)
}

async fn webhook(app: &Router, path: &str, params: &[(&str, &str)]) -> (u16, String) {
    let params: Vec<(String, String)> = params
        .iter()
        .map(|(k, v)| ((*k).into(), (*v).into()))
        .collect();
    let body = form_urlencoded::Serializer::new(String::new())
        .extend_pairs(params.iter())
        .finish();
    let sig = signature::sign_post(
        TOKEN,
        &format!("http://localhost:8080{path}"),
        &params,
        "n1",
    );
    let req = Request::builder()
        .method("POST")
        .uri(path)
        .header("content-type", "application/x-www-form-urlencoded")
        .header(signature::SIGNATURE_HEADER, sig)
        .header(signature::NONCE_HEADER, "n1")
        .body(Body::from(body))
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status().as_u16();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

/// Opens a Plivo media stream from an answer XML and sends `start`.
async fn open_stream(port: u16, xml: &str, uuid: &str) -> Ws {
    let start = xml.find("/plivo/stream/").expect("stream URL");
    let end = xml[start..].find("</Stream>").unwrap() + start;
    let url = format!(
        "ws://127.0.0.1:{port}{}",
        xml[start..end].replace("&amp;", "&")
    );
    let (mut ws, _) = tokio_tungstenite::connect_async(url).await.unwrap();
    let ev = json!({"event": "start", "start": {"callId": uuid, "streamId": format!("s-{uuid}")}});
    ws.send(Message::Text(ev.to_string().into())).await.unwrap();
    ws
}

/// Opens a staff screen and goes Online.
async fn desk(app: &Router, port: u16, token: &str) -> Ws {
    let (s, t) = call(app, "POST", "/v1/desk/ticket", Some(token), &[], None).await;
    assert_eq!(s, 200, "{t}");
    let url = t["url"]
        .as_str()
        .unwrap()
        .replace("localhost:8080", &format!("127.0.0.1:{port}"));
    let (mut ws, _) = tokio_tungstenite::connect_async(url).await.unwrap();
    ws.send(Message::Text(
        json!({"type": "online", "online": true}).to_string().into(),
    ))
    .await
    .unwrap();
    // A used ticket does not work twice.
    ws
}

/// Next JSON message of `type` on a screen, within `secs`.
async fn next_of(ws: &mut Ws, kind: &str, secs: u64) -> Option<Value> {
    tokio::time::timeout(Duration::from_secs(secs), async {
        while let Some(Ok(m)) = ws.next().await {
            if let Message::Text(t) = m {
                let v: Value = serde_json::from_str(t.as_str()).unwrap_or(Value::Null);
                if v["type"] == kind {
                    return Some(v);
                }
            }
        }
        None
    })
    .await
    .ok()
    .flatten()
}

/// A loud μ-law frame with a recognisable pattern.
fn frame(tag: u8) -> Vec<u8> {
    (0..160)
        .map(|i| if i % 2 == 0 { 0x10 } else { 0x90 ^ tag })
        .collect()
}

/// Sends `tag` frames from `from` until `to` hears exactly them.
async fn relays(from: &mut Ws, to: &mut Ws, tag: u8) -> bool {
    let payload = STANDARD.encode(frame(tag));
    let media = json!({"event": "media", "media": {"payload": payload}}).to_string();
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            from.send(Message::Text(media.clone().into()))
                .await
                .unwrap();
            // Drain what `to` received so far.
            while let Ok(Some(Ok(m))) =
                tokio::time::timeout(Duration::from_millis(20), to.next()).await
            {
                if let Message::Text(t) = m {
                    if t.contains("playAudio") && t.contains(&payload) {
                        return true;
                    }
                }
            }
            // Keep the other direction's socket drained too.
            while let Ok(Some(Ok(_))) =
                tokio::time::timeout(Duration::from_millis(1), from.next()).await
            {}
        }
    })
    .await
    .unwrap_or(false)
}

/// Speaks `n` frames (20 ms each) of `tag` on a stream.
async fn talk(ws: &mut Ws, tag: u8, n: usize) {
    let media =
        json!({"event": "media", "media": {"payload": STANDARD.encode(frame(tag))}}).to_string();
    for _ in 0..n {
        ws.send(Message::Text(media.clone().into())).await.unwrap();
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// `n` silent frames, as a real line sends while nobody speaks.
async fn hush(ws: &mut Ws, n: usize) {
    let media = json!({"event": "media", "media": {"payload": STANDARD.encode([0xFF_u8; 160])}})
        .to_string();
    for _ in 0..n {
        ws.send(Message::Text(media.clone().into())).await.unwrap();
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Waits for the fake Plivo to be asked to call `to`.
async fn placed_call(plivo: &Shared, to: &str) -> Value {
    for _ in 0..150 {
        if let Some(c) = plivo
            .lock()
            .unwrap()
            .calls
            .iter()
            .find(|c| c["to"] == to)
            .cloned()
        {
            return c;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("Plivo was never asked to call {to}");
}

fn path_of(url: &str) -> String {
    url.trim_start_matches("http://localhost:8080").to_owned()
}

/// Plays Plivo reporting both legs' phone cost after hang-up (the charge
/// includes it, so it waits for this), then lets billing charge the call.
async fn plivo_reports_costs(pool: &sqlx::PgPool, id: uuid::Uuid) {
    wait_row(
        pool,
        "SELECT to_jsonb(c) FROM calls c WHERE id = $1 AND ended_at IS NOT NULL AND NOT postcall_pending",
        id,
    )
    .await;
    sqlx::query("UPDATE call_legs SET telephony_cost_inr = 0.43 WHERE call_id = $1")
        .bind(id)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE calls SET telephony_cost_inr = 0.86, telephony_billed_secs = 60 WHERE id = $1",
    )
    .bind(id)
    .execute(pool)
    .await
    .unwrap();
    server::services::billing::charge_call(pool, common::ids::CallId(id)).await;
}

async fn wait_row(pool: &sqlx::PgPool, sql: &str, id: uuid::Uuid) -> Value {
    for _ in 0..100 {
        if let Some((v,)) = sqlx::query_as::<_, (Value,)>(sql)
            .bind(id)
            .fetch_optional(pool)
            .await
            .unwrap()
        {
            return v;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("never matched: {sql}");
}

#[tokio::test]
async fn staff_take_calls_from_the_queue_and_by_click_to_call() {
    let (plivo_port, plivo) = fake_plivo().await;
    let base = format!("http://127.0.0.1:{plivo_port}");
    let h = support::start_with(&[
        ("PLIVO_AUTH_ID", "MATEST"),
        ("PLIVO_AUTH_TOKEN", TOKEN),
        ("PLIVO_API_BASE", base.as_str()),
        ("PLIVO_FROM_NUMBER", "+918000000001"),
    ])
    .await;
    let app = h.app.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let served = app.clone();
    tokio::spawn(async move { axum::serve(listener, served).await.unwrap() });

    // Two staff with mobiles, one team, one number.
    let mut ids = Vec::new();
    for (user, name, phone) in [("asha", "Asha", PHONE_A), ("bala", "Bala", PHONE_B)] {
        let (s, u) = call(
            &app,
            "POST",
            "/v1/users",
            Some(ROOT),
            &[],
            Some(json!({"username": user, "display_name": name, "password": format!("{user}-pass-1"), "role": "staff", "phone": phone})),
        )
        .await;
        assert_eq!(s, 201, "{u}");
        ids.push(u["id"].as_str().unwrap().to_owned());
    }
    let asha = login(&app, "asha", "asha-pass-1").await.1["token"]
        .as_str()
        .unwrap()
        .to_owned();
    let bala = login(&app, "bala", "bala-pass-1").await.1["token"]
        .as_str()
        .unwrap()
        .to_owned();

    let (s, team) = call(
        &app,
        "POST",
        "/v1/teams",
        Some(ROOT),
        &[],
        Some(json!({"name": "Sales", "offer_secs": 3, "max_wait_secs": 60, "member_ids": ids, "fallback": {"type": "hangup"}})),
    )
    .await;
    assert_eq!(s, 201, "{team}");
    assert_eq!(team["members"].as_array().unwrap().len(), 2);
    let (s, _) = call(
        &app,
        "POST",
        "/v1/teams",
        Some(ROOT),
        &[],
        Some(json!({"name": "Bad", "offer_secs": 1})),
    )
    .await;
    assert_eq!(s, 400);

    let (_, number) = call(
        &app,
        "POST",
        "/v1/admin/numbers",
        Some(ROOT),
        &[],
        Some(json!({"number": NUMBER, "org_id": common::ids::DEFAULT_TENANT.0})),
    )
    .await;
    let (s, _) = call(
        &app,
        "PUT",
        &format!("/v1/numbers/{}", number["id"].as_str().unwrap()),
        Some(ROOT),
        &[],
        Some(json!({"route": {"type": "team", "id": team["id"]}})),
    )
    .await;
    assert_eq!(s, 200);
    // A team in use cannot be deleted.
    let (s, _) = call(
        &app,
        "DELETE",
        &format!("/v1/teams/{}", team["id"].as_str().unwrap()),
        Some(ROOT),
        &[],
        None,
    )
    .await;
    assert_eq!(s, 409);

    // Both screens Online.
    let mut desk_a = desk(&app, port, &asha).await;
    let mut desk_b = desk(&app, port, &bala).await;
    assert!(next_of(&mut desk_a, "hello", 5).await.is_some());
    assert!(next_of(&mut desk_b, "hello", 5).await.is_some());
    tokio::time::sleep(Duration::from_millis(200)).await;

    // --- an inbound call queues for the team ------------------------------------
    let (_, xml) = webhook(
        &app,
        "/plivo/inbound",
        &[
            ("To", "918012345678"),
            ("From", "919876543210"),
            ("CallUUID", "cust-1"),
        ],
    )
    .await;
    assert!(xml.contains("<Stream"), "{xml}");
    let mut customer = open_stream(port, &xml, "cust-1").await;

    // Asha (first: same calls today, earlier name) is offered first and ignores it.
    let offer_a = next_of(&mut desk_a, "offer", 10)
        .await
        .expect("Asha is offered the call");
    assert_eq!(offer_a["caller"], "+919876543210");
    assert_eq!(offer_a["team"], "Sales");
    let started = std::time::Instant::now();
    // After offer_secs it moves to Bala.
    let offer_b = next_of(&mut desk_b, "offer", 10)
        .await
        .expect("Bala is offered next");
    let waited = started.elapsed();
    assert!(
        waited >= Duration::from_millis(2500) && waited < Duration::from_secs(6),
        "moved after {waited:?}"
    );
    let closed = next_of(&mut desk_a, "offer_closed", 2).await.unwrap();
    assert_eq!(closed["reason"], "timeout");

    // The live board shows it on Bala's screen.
    let (_, live) = call(&app, "GET", "/v1/live", Some(ROOT), &[], None).await;
    assert_eq!(live["calls"][0]["stage"]["name"], "offered", "{live}");
    assert_eq!(live["calls"][0]["stage"]["user_name"], "Bala");

    desk_b
        .send(Message::Text(
            json!({"type": "accept", "offer_id": offer_b["offer_id"]})
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
    let ringing = next_of(&mut desk_b, "call_state", 5).await.unwrap();
    assert_eq!(ringing["state"], "ringing_you");

    // Bala's mobile is rung from the business number; Bala picks up.
    let leg = placed_call(&plivo, PHONE_B).await;
    assert_eq!(leg["from"], NUMBER);
    let (s, leg_xml) = webhook(
        &app,
        &path_of(leg["answer_url"].as_str().unwrap()),
        &[("CallUUID", "leg-b")],
    )
    .await;
    assert_eq!(s, 200);
    let mut staff = open_stream(port, &leg_xml, "leg-b").await;
    let connected = next_of(&mut desk_b, "call_state", 10).await.unwrap();
    assert_eq!(connected["state"], "connected");

    // Audio both ways.
    assert!(
        relays(&mut customer, &mut staff, 1).await,
        "customer → staff"
    );
    assert!(
        relays(&mut staff, &mut customer, 2).await,
        "staff → customer"
    );
    // A sentence each (0.6 s), then a pause.
    talk(&mut customer, 1, 30).await;
    hush(&mut customer, 55).await;
    // Live transcript: the customer's sentence is stored while the call is
    // still going.
    let (live_id,): (uuid::Uuid,) =
        sqlx::query_as("SELECT id FROM calls WHERE plivo_call_uuid = 'cust-1'")
            .fetch_one(&h.pool)
            .await
            .unwrap();
    let first = wait_row(
        &h.pool,
        "SELECT to_jsonb(t) FROM call_turns t WHERE call_id = $1 AND role = 'user'",
        live_id,
    )
    .await;
    let (status,): (String,) = sqlx::query_as("SELECT status FROM calls WHERE id = $1")
        .bind(live_id)
        .fetch_one(&h.pool)
        .await
        .unwrap();
    assert_eq!(status, "in_progress", "the line came in during the call");
    assert!(
        first["text"].as_str().unwrap().contains("speech"),
        "{first}"
    );
    talk(&mut staff, 2, 30).await;
    tokio::time::sleep(Duration::from_millis(300)).await;

    // The customer hangs up: Bala's leg is hung up too.
    customer.close(None).await.unwrap();
    for _ in 0..50 {
        if plivo.lock().unwrap().hangups.contains(&"leg-b".to_owned()) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(
        plivo.lock().unwrap().hangups.contains(&"leg-b".to_owned()),
        "staff leg hung up"
    );
    let ended = next_of(&mut desk_b, "call_state", 5).await.unwrap();
    assert_eq!(ended["state"], "ended");

    let call_id: (uuid::Uuid,) =
        sqlx::query_as("SELECT id FROM calls WHERE plivo_call_uuid = 'cust-1'")
            .fetch_one(&h.pool)
            .await
            .unwrap();
    plivo_reports_costs(&h.pool, call_id.0).await;
    let c = wait_row(
        &h.pool,
        "SELECT to_jsonb(c) FROM calls c WHERE id = $1 AND charge_paise IS NOT NULL",
        call_id.0,
    )
    .await;
    assert_eq!(c["handled_by"], "staff");
    assert_eq!(c["user_id"], ids[1]);
    assert!(c["connected_at"].is_string());
    assert!(c["queued_at"].is_string());
    assert_eq!(c["team_id"], team["id"]);
    let kinds: Vec<&str> = c["charge_breakdown"]["lines"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|l| l["kind"].as_str())
        .collect();
    assert!(kinds.contains(&"staff"), "{kinds:?}");
    assert!(
        kinds.contains(&"ivr"),
        "queue time is charged as IVR: {kinds:?}"
    );
    let offers: Vec<(String, String)> = sqlx::query_as(
        "SELECT u.username, o.outcome FROM call_offers o JOIN users u ON u.id = o.user_id WHERE o.call_id = $1 ORDER BY o.offered_at",
    )
    .bind(call_id.0)
    .fetch_all(&h.pool)
    .await
    .unwrap();
    assert_eq!(
        offers,
        [
            ("asha".into(), "missed".into()),
            ("bala".into(), "accepted".into())
        ]
    );
    // Both speakers in the transcript.
    let roles = wait_row(
        &h.pool,
        "SELECT jsonb_agg(DISTINCT role) FROM call_turns WHERE call_id = $1 HAVING count(DISTINCT role) = 2",
        call_id.0,
    )
    .await;
    assert!(
        roles.as_array().unwrap().contains(&json!("staff")),
        "{roles}"
    );
    assert!(
        roles.as_array().unwrap().contains(&json!("user")),
        "{roles}"
    );
    // In the order they were said.
    let order: Vec<(String,)> =
        sqlx::query_as("SELECT role FROM call_turns WHERE call_id = $1 ORDER BY seq")
            .bind(call_id.0)
            .fetch_all(&h.pool)
            .await
            .unwrap();
    assert_eq!(order, [("user".into(),), ("staff".into(),)]);
    // The relay's own report on the audio.
    let relay = &c["relay_stats"];
    assert!(relay["secs"].as_f64().unwrap() > 1.0, "{relay}");
    assert_eq!(relay["to_staff"]["dropped"], 0, "{relay}");
    assert_eq!(relay["to_customer"]["dropped"], 0, "{relay}");
    let (legs,): (i64,) = sqlx::query_as(
        "SELECT count(*) FROM call_legs WHERE call_id = $1 AND plivo_call_uuid = 'leg-b'",
    )
    .bind(call_id.0)
    .fetch_one(&h.pool)
    .await
    .unwrap();
    assert_eq!(legs, 1);

    // --- click-to-call ------------------------------------------------------------
    let (s, _) = call(
        &app,
        "POST",
        "/v1/desk/calls",
        Some(&asha),
        &[],
        Some(json!({"to": "12345"})),
    )
    .await;
    assert_eq!(s, 400);
    let (s, body) = call(
        &app,
        "POST",
        "/v1/desk/calls",
        Some(&asha),
        &[],
        Some(json!({"to": "+919876500000", "name": "Ravi"})),
    )
    .await;
    assert_eq!(s, 202, "{body}");
    let click_id: uuid::Uuid = body["call_id"].as_str().unwrap().parse().unwrap();
    // Asha's mobile first.
    let leg = placed_call(&plivo, PHONE_A).await;
    assert_eq!(leg["from"], NUMBER);
    let (_, leg_xml) = webhook(
        &app,
        &path_of(leg["answer_url"].as_str().unwrap()),
        &[("CallUUID", "leg-a")],
    )
    .await;
    let mut staff = open_stream(port, &leg_xml, "leg-a").await;
    // Then the customer, from the business number.
    let cust = placed_call(&plivo, "+919876500000").await;
    assert_eq!(cust["from"], NUMBER);
    let (_, cust_xml) = webhook(
        &app,
        &path_of(cust["answer_url"].as_str().unwrap()),
        &[("CallUUID", "cust-2")],
    )
    .await;
    let mut customer = open_stream(port, &cust_xml, "cust-2").await;
    assert!(
        relays(&mut staff, &mut customer, 3).await,
        "staff → customer"
    );
    assert!(
        relays(&mut customer, &mut staff, 4).await,
        "customer → staff"
    );
    let (_, live) = call(&app, "GET", "/v1/live", Some(ROOT), &[], None).await;
    assert!(
        live["calls"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["stage"]["name"] == "talking"),
        "{live}"
    );
    assert!(
        live["staff"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["name"] == "Asha" && s["busy"] == "on_call"),
        "{live}"
    );

    // Asha hangs up: the customer is hung up too.
    staff.close(None).await.unwrap();
    for _ in 0..50 {
        if plivo.lock().unwrap().hangups.contains(&"cust-2".to_owned()) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(
        plivo.lock().unwrap().hangups.contains(&"cust-2".to_owned()),
        "customer hung up"
    );
    plivo_reports_costs(&h.pool, click_id).await;
    let c = wait_row(
        &h.pool,
        "SELECT to_jsonb(c) FROM calls c WHERE id = $1 AND charge_paise IS NOT NULL",
        click_id,
    )
    .await;
    assert_eq!(c["handled_by"], "staff");
    assert_eq!(c["direction"], "outbound");
    assert_eq!(c["status"], "completed");
    assert_eq!(c["business_number"], NUMBER);
    assert_eq!(c["user_id"], ids[0]);

    // Teams list.
    let (s, teams) = call(&app, "GET", "/v1/teams", Some(ROOT), &[], None).await;
    assert_eq!(s, 200);
    assert_eq!(teams["teams"][0]["name"], "Sales");
}
