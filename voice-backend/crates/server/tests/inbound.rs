//! Inbound calls end to end with fake providers: a signed Plivo webhook,
//! the audio stream over a real WebSocket, key presses, routing, the call
//! record and its charge. Nothing leaves the machine.

#![allow(clippy::unwrap_used, clippy::expect_used, missing_docs)]

mod support;

use std::time::Duration;

use axum::{body::Body, http::Request};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use support::{call, ROOT};
use telephony::signature;
use tokio_tungstenite::tungstenite::Message;
use tower::ServiceExt;

const TOKEN: &str = "plivo-test-token";
const NUMBER: &str = "+918012345678";

/// Posts a Plivo-signed form webhook; returns status and body text.
async fn webhook(
    app: &axum::Router,
    path: &str,
    params: &[(&str, &str)],
    sign: bool,
) -> (u16, String) {
    let params: Vec<(String, String)> = params
        .iter()
        .map(|(k, v)| ((*k).into(), (*v).into()))
        .collect();
    let body = form_urlencoded::Serializer::new(String::new())
        .extend_pairs(params.iter())
        .finish();
    let nonce = "12345";
    let sig = if sign {
        signature::sign_post(
            TOKEN,
            &format!("http://localhost:8080{path}"),
            &params,
            nonce,
        )
    } else {
        "bad".into()
    };
    let req = Request::builder()
        .method("POST")
        .uri(path)
        .header("content-type", "application/x-www-form-urlencoded")
        .header(signature::SIGNATURE_HEADER, sig)
        .header(signature::NONCE_HEADER, nonce)
        .body(Body::from(body))
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status().as_u16();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

/// The media WebSocket path from the answer XML.
fn stream_path(xml: &str) -> String {
    let start = xml.find("/plivo/stream/").expect("stream URL in XML");
    let end = xml[start..].find("</Stream>").unwrap() + start;
    xml[start..end].replace("&amp;", "&")
}

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn open_stream(port: u16, xml: &str, uuid: &str) -> Ws {
    let url = format!("ws://127.0.0.1:{port}{}", stream_path(xml));
    let (mut ws, _) = tokio_tungstenite::connect_async(url)
        .await
        .expect("stream connects");
    let start = json!({
        "event": "start",
        "start": {"callId": uuid, "streamId": "s-1", "mediaFormat": {"encoding": "audio/x-mulaw", "sampleRate": 8000}}
    });
    ws.send(Message::Text(start.to_string().into()))
        .await
        .unwrap();
    ws
}

/// Waits for the first `playAudio` from the server.
async fn first_audio(ws: &mut Ws) {
    let got = tokio::time::timeout(Duration::from_secs(10), async {
        while let Some(Ok(m)) = ws.next().await {
            if let Message::Text(t) = m {
                if t.contains("playAudio") {
                    return true;
                }
            }
        }
        false
    })
    .await
    .unwrap_or(false);
    assert!(got, "no audio from the server");
}

async fn press(ws: &mut Ws, digit: &str) {
    let ev = json!({"event": "dtmf", "dtmf": {"digit": digit}});
    ws.send(Message::Text(ev.to_string().into())).await.unwrap();
}

/// Reads until the server closes the socket (or `wait` passes).
async fn until_closed(ws: &mut Ws, wait: Duration) -> bool {
    tokio::time::timeout(wait, async {
        while let Some(m) = ws.next().await {
            if matches!(m, Ok(Message::Close(_)) | Err(_)) {
                break;
            }
        }
    })
    .await
    .is_ok()
}

/// Collects the audio the server plays until it closes the socket.
async fn audio_until_closed(ws: &mut Ws, wait: Duration) -> Option<Vec<u8>> {
    use base64::Engine;
    let mut heard = Vec::new();
    let closed = tokio::time::timeout(wait, async {
        while let Some(m) = ws.next().await {
            match m {
                Ok(Message::Text(t)) if t.contains("playAudio") => {
                    let v: Value = serde_json::from_str(&t).unwrap();
                    if let Some(b64) = v["media"]["payload"].as_str() {
                        heard.extend(
                            base64::engine::general_purpose::STANDARD
                                .decode(b64)
                                .unwrap(),
                        );
                    }
                }
                Ok(Message::Close(_)) | Err(_) => break,
                _ => {}
            }
        }
    })
    .await
    .is_ok();
    closed.then_some(heard)
}

/// A 16-bit 8 kHz mono WAV.
fn pcm_wav(samples: &[i16]) -> Vec<u8> {
    let data: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
    let mut out = Vec::new();
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&8000u32.to_le_bytes());
    out.extend_from_slice(&16000u32.to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(&data);
    out
}

/// Plays Plivo reporting the phone cost after hang-up (the charge includes
/// it, so it waits for this), then lets billing charge the call.
async fn plivo_reports_cost(pool: &sqlx::PgPool, uuid: &str) {
    let c = wait_for_call(pool, uuid, "ended_at IS NOT NULL").await;
    sqlx::query(
        "UPDATE calls SET telephony_cost_inr = 0.43, telephony_billed_secs = 60 WHERE plivo_call_uuid = $1",
    )
    .bind(uuid)
    .execute(pool)
    .await
    .unwrap();
    let id: uuid::Uuid = c["id"].as_str().unwrap().parse().unwrap();
    server::services::billing::charge_call(pool, common::ids::CallId(id)).await;
}

/// Polls the call row until `cond` holds.
async fn wait_for_call(pool: &sqlx::PgPool, uuid: &str, cond: &str) -> Value {
    for _ in 0..100 {
        let row: Option<(Value,)> = sqlx::query_as(&format!(
            "SELECT to_jsonb(c) FROM calls c WHERE plivo_call_uuid = $1 AND ({cond})"
        ))
        .bind(uuid)
        .fetch_optional(pool)
        .await
        .unwrap();
        if let Some((v,)) = row {
            return v;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("call {uuid} never matched {cond}");
}

#[tokio::test]
async fn inbound_calls_route_through_the_ivr() {
    let h = support::start_with(&[("PLIVO_AUTH_TOKEN", TOKEN)]).await;
    assert!(
        h.state.plivo().is_none(),
        "no Plivo client: nothing may reach Plivo"
    );
    let app = h.app.clone();

    // A real listener, for the WebSocket.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let served = app.clone();
    tokio::spawn(async move { axum::serve(listener, served).await.unwrap() });

    // Agent, menu, number.
    let (s, agent) = call(
        &app,
        "POST",
        "/v1/agents",
        Some(ROOT),
        &[],
        Some(json!({"name": "Front desk", "prompt": "You answer calls for a clinic.", "language": "en-IN"})),
    )
    .await;
    assert_eq!(s, 201, "{agent}");
    let (s, menu) = call(
        &app,
        "POST",
        "/v1/ivr-menus",
        Some(ROOT),
        &[],
        Some(json!({
            "name": "Main",
            "prompt": "Press 1 for the assistant, 2 for our hours.",
            "options": [
                {"digit": "1", "label": "Assistant", "action": {"type": "agent", "id": agent["id"]}},
                {"digit": "2", "label": "Hours", "action": {"type": "message", "text": "We are open nine to five."}}
            ],
            "timeout_secs": 3,
            "repeats": 1
        })),
    )
    .await;
    assert_eq!(s, 201, "{menu}");

    // Menus are checked.
    let (s, _) = call(
        &app,
        "POST",
        "/v1/ivr-menus",
        Some(ROOT),
        &[],
        Some(json!({"name": "Bad", "prompt": "x", "options": [
            {"digit": "1", "label": "A", "action": {"type": "hangup"}},
            {"digit": "1", "label": "B", "action": {"type": "hangup"}}
        ]})),
    )
    .await;
    assert_eq!(s, 400);

    let (s, number) = call(
        &app,
        "POST",
        "/v1/admin/numbers",
        Some(ROOT),
        &[],
        Some(json!({"number": NUMBER, "label": "Main line", "org_id": common::ids::DEFAULT_TENANT.0})),
    )
    .await;
    assert_eq!(s, 201, "{number}");
    let id = number["id"].as_str().unwrap();

    // No route yet: rejected unanswered.
    let (s, xml) = webhook(
        &app,
        "/plivo/inbound",
        &[
            ("To", "918012345678"),
            ("From", "919876543210"),
            ("CallUUID", "u-0"),
        ],
        true,
    )
    .await;
    assert_eq!(s, 200);
    assert!(xml.contains("<Hangup"), "{xml}");

    let (s, n) = call(
        &app,
        "PUT",
        &format!("/v1/numbers/{id}"),
        Some(ROOT),
        &[],
        Some(json!({"route": {"type": "menu", "id": menu["id"]}})),
    )
    .await;
    assert_eq!(s, 200, "{n}");
    assert_eq!(n["route"]["type"], "menu");

    // The menu cannot be deleted while the number uses it.
    let (s, _) = call(
        &app,
        "DELETE",
        &format!("/v1/ivr-menus/{}", menu["id"].as_str().unwrap()),
        Some(ROOT),
        &[],
        None,
    )
    .await;
    assert_eq!(s, 409);

    // Bad signature and unknown numbers.
    let (s, _) = webhook(
        &app,
        "/plivo/inbound",
        &[("To", "918012345678"), ("CallUUID", "u-x")],
        false,
    )
    .await;
    assert_eq!(s, 403);
    let (_, xml) = webhook(
        &app,
        "/plivo/inbound",
        &[
            ("To", "910000000000"),
            ("From", "919876543210"),
            ("CallUUID", "u-y"),
        ],
        true,
    )
    .await;
    assert!(xml.contains("<Hangup"), "{xml}");

    // A recorded line: the hours message plays from the recording. The text
    // matches whatever its case and spacing.
    let (s, rec) = call(
        &app,
        "POST",
        "/v1/recordings",
        Some(ROOT),
        &[],
        Some(json!({
            "text": "  We are open NINE to   five. ",
            "audio": base64::Engine::encode(&base64::engine::general_purpose::STANDARD, pcm_wav(&[9000; 8000])),
        })),
    )
    .await;
    assert_eq!(s, 201, "{rec}");
    assert_eq!(rec["duration_ms"], 1000);
    let (s, _) = call(
        &app,
        "POST",
        "/v1/recordings",
        Some(ROOT),
        &[],
        Some(json!({"text": "x", "audio": base64::Engine::encode(&base64::engine::general_purpose::STANDARD, b"not a wav")})),
    )
    .await;
    assert_eq!(s, 400);
    let marker = audio::mulaw::encode(9000);

    // Call 1: press 2 → message, then the call ends.
    let (s, xml) = webhook(
        &app,
        "/plivo/inbound",
        &[
            ("To", "918012345678"),
            ("From", "919876543210"),
            ("CallUUID", "u-1"),
        ],
        true,
    )
    .await;
    assert_eq!(s, 200);
    assert!(xml.contains("<Stream"), "{xml}");
    // Plivo asking again for the same call gets the same call, not a
    // second one and not a busy tone.
    let (s, again) = webhook(
        &app,
        "/plivo/inbound",
        &[
            ("To", "918012345678"),
            ("From", "919876543210"),
            ("CallUUID", "u-1"),
        ],
        true,
    )
    .await;
    assert_eq!(s, 200);
    assert_eq!(stream_path(&again), stream_path(&xml), "{again}");
    let (n,): (i64,) = sqlx::query_as("SELECT count(*) FROM calls WHERE plivo_call_uuid = 'u-1'")
        .fetch_one(&h.pool)
        .await
        .unwrap();
    assert_eq!(n, 1);
    let mut ws = open_stream(port, &xml, "u-1").await;
    first_audio(&mut ws).await;
    press(&mut ws, "2").await;
    let heard = audio_until_closed(&mut ws, Duration::from_secs(30))
        .await
        .expect("message call did not end");
    assert!(
        heard.windows(4000).any(|w| w.iter().all(|&b| b == marker)),
        "the recorded hours message was played"
    );
    plivo_reports_cost(&h.pool, "u-1").await;
    let c = wait_for_call(&h.pool, "u-1", "charge_paise IS NOT NULL").await;
    assert_eq!(c["direction"], "inbound");
    assert_eq!(c["business_number"], NUMBER);
    assert_eq!(c["to_number"], "+919876543210");
    assert_eq!(c["handled_by"], "ivr");
    assert_eq!(c["end_reason"], "message_played");
    assert_eq!(c["ivr_path"][0]["digit"], "2");
    assert_eq!(c["ivr_path"][0]["label"], "Hours");
    assert_eq!(c["status"], "completed");

    // Call 2: press 1 → the AI agent talks; the caller hangs up.
    let (_, xml) = webhook(
        &app,
        "/plivo/inbound",
        &[
            ("To", "918012345678"),
            ("From", "919876543210"),
            ("CallUUID", "u-2"),
        ],
        true,
    )
    .await;
    let mut ws = open_stream(port, &xml, "u-2").await;
    first_audio(&mut ws).await;
    press(&mut ws, "1").await;
    wait_for_call(&h.pool, "u-2", "handled_by = 'ai' AND agent_id IS NOT NULL").await;
    first_audio(&mut ws).await; // the agent's greeting
    tokio::time::sleep(Duration::from_millis(500)).await;
    ws.close(None).await.unwrap();
    plivo_reports_cost(&h.pool, "u-2").await;
    let c = wait_for_call(&h.pool, "u-2", "charge_paise IS NOT NULL").await;
    assert_eq!(c["status"], "completed");
    assert_eq!(c["ivr_path"][0]["label"], "Assistant");
    assert!(c["ivr_secs"].as_i64().is_some());
    let lines = c["charge_breakdown"]["lines"].as_array().unwrap();
    assert!(lines.iter().any(|l| l["kind"] == "ai"), "{lines:?}");

    // Call 3: nothing pressed → the menu's no-input action (hang up).
    let (_, xml) = webhook(
        &app,
        "/plivo/inbound",
        &[
            ("To", "918012345678"),
            ("From", "919876543210"),
            ("CallUUID", "u-3"),
        ],
        true,
    )
    .await;
    let mut ws = open_stream(port, &xml, "u-3").await;
    assert!(
        until_closed(&mut ws, Duration::from_secs(40)).await,
        "no-input call did not end"
    );
    plivo_reports_cost(&h.pool, "u-3").await;
    let c = wait_for_call(&h.pool, "u-3", "charge_paise IS NOT NULL").await;
    assert_eq!(c["end_reason"], "ivr_hangup");
    assert_eq!(c["ivr_path"][0]["label"], "No key pressed");

    // Plivo's hangup callback finds the call by its UUID.
    let (s, _) = webhook(
        &app,
        "/plivo/inbound-hangup",
        &[
            ("CallUUID", "u-1"),
            ("CallStatus", "completed"),
            ("Duration", "9"),
        ],
        true,
    )
    .await;
    assert_eq!(s, 200);

    // The default organisation is postpaid: the charges are in its ledger once each.
    let (n,): (i64,) = sqlx::query_as(
        "SELECT count(*) FROM billing_ledger b JOIN calls c ON c.id = b.call_id \
         WHERE c.direction = 'inbound' AND b.kind = 'call'",
    )
    .fetch_one(&h.pool)
    .await
    .unwrap();
    assert!(n >= 2, "inbound calls were charged ({n})");

    // Recordings: listed, playable, removable.
    let (s, list) = call(&app, "GET", "/v1/recordings", Some(ROOT), &[], None).await;
    assert_eq!(s, 200);
    assert_eq!(list["recordings"][0]["text"], "We are open NINE to   five.");
    let rec_id = rec["id"].as_str().unwrap();
    let req = Request::builder()
        .uri(format!("/v1/recordings/{rec_id}/audio"))
        .header("authorization", format!("Bearer {ROOT}"))
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(resp.headers()["content-type"], "audio/wav");
    let (s, _) = call(
        &app,
        "DELETE",
        &format!("/v1/recordings/{rec_id}"),
        Some(ROOT),
        &[],
        None,
    )
    .await;
    assert_eq!(s, 204);
    let (_, list) = call(&app, "GET", "/v1/recordings", Some(ROOT), &[], None).await;
    assert_eq!(list["recordings"].as_array().unwrap().len(), 0);

    // Organisation view of its numbers.
    let (s, list) = call(&app, "GET", "/v1/numbers", Some(ROOT), &[], None).await;
    assert_eq!(s, 200);
    assert_eq!(list["numbers"][0]["number"], NUMBER);

    // Prompt preview returns audio.
    let req = Request::builder()
        .method("POST")
        .uri("/v1/ivr-menus/preview")
        .header("authorization", format!("Bearer {ROOT}"))
        .header("content-type", "application/json")
        .body(Body::from(json!({"text": "Welcome"}).to_string()))
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(resp.headers()["content-type"], "audio/wav");
}
