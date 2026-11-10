//! Reports back to the CRM that placed a call.
//!
//! The CRM's auto dialer places calls with `POST /v1/calls` and a `crm` block
//! (its call id and a per-call context token). Everything it needs afterwards
//! comes from here, signed the way its Edge Functions expect:
//! `x-ai-agent-signature: sha256=HMAC(secret, "{timestamp}.{body}")`.
//!
//! - `provider-voice-ai-event`: answered, ended without a conversation, recording ready.
//! - `provider-ai-agent-result`: outcome, summary, answers and transcript.
//!
//! The CRM is authoritative. Nothing here decides what a lead becomes: answers
//! are only suggestions there, and an unknown field or value is dropped there.

use std::time::Duration;

use common::{ids::CallId, AppError};
use hmac::{Hmac, Mac};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use sha2::Sha256;

use crate::state::AppState;

/// Waits between delivery attempts, in seconds. Longer than the CRM's own stale
/// sweep would be pointless; this rides out a redeploy or a short outage.
const RETRY_DELAYS_SECS: [u64; 5] = [2, 5, 15, 30, 60];

/// The custom field that carries the call's outcome. It is an answer about the
/// call, not about the lead, so it never reaches the CRM as an answer.
pub const OUTCOME_FIELD: &str = "call_outcome";

/// Languages the CRM records against a call.
const CRM_LANGUAGES: [&str; 6] = ["en-IN", "hi-IN", "kn-IN", "ta-IN", "te-IN", "ml-IN"];

/// Outcomes the extractor may report for a call with a conversation.
const SPOKEN_OUTCOMES: [&str; 7] = [
    "ANSWERED_QUALIFIED",
    "CALLBACK_REQUESTED",
    "NOT_INTERESTED",
    "DO_NOT_CALL",
    "WRONG_NUMBER",
    "NO_RESPONSE",
    "VOICEMAIL",
];

/// The CRM's reference for a call.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CrmRef {
    /// The CRM's call id.
    pub call_id: uuid::Uuid,
    /// Random per-call token the CRM checks on every report.
    pub context_token: String,
}

impl CrmRef {
    /// Rejects a reference the CRM would refuse later anyway.
    pub fn validate(&self) -> Result<(), AppError> {
        let hex = self.context_token.len() == 64
            && self
                .context_token
                .chars()
                .all(|c| matches!(c, '0'..='9' | 'a'..='f'));
        if hex {
            Ok(())
        } else {
            Err(AppError::bad_request(
                "`crm.context_token` must be 64 lowercase hex characters",
            ))
        }
    }
}

/// `sha256=<hex>` over `{timestamp}.{body}`.
fn sign(secret: &str, timestamp: &str, body: &str) -> String {
    let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(secret.as_bytes()) else {
        return String::new();
    };
    mac.update(timestamp.as_bytes());
    mac.update(b".");
    mac.update(body.as_bytes());
    format!("sha256={}", hex::encode(mac.finalize().into_bytes()))
}

async fn crm_ref(state: &AppState, call: CallId) -> Option<CrmRef> {
    let row: Result<Option<(Option<uuid::Uuid>, Option<String>)>, _> =
        sqlx::query_as("SELECT crm_call_id, crm_context_token FROM calls WHERE id = $1")
            .bind(call.0)
            .fetch_optional(&state.db)
            .await;
    match row {
        Ok(Some((Some(call_id), Some(context_token)))) => Some(CrmRef {
            call_id,
            context_token,
        }),
        Ok(_) => None,
        Err(e) => {
            tracing::error!(%call, error = %e, "could not read the CRM reference");
            None
        }
    }
}

/// Posts one signed report, retrying what a retry can fix.
async fn post(state: &AppState, call: CallId, function: &str, payload: &Value) {
    let crm = &state.config.crm;
    let (Some(base), Some(secret)) = (&crm.edge_base_url, &crm.service_secret) else {
        tracing::error!(%call, %function, "CRM is not configured; report dropped");
        return;
    };
    let url = format!("{base}/{function}");
    let body = payload.to_string();
    for delay in std::iter::once(0).chain(RETRY_DELAYS_SECS) {
        tokio::time::sleep(Duration::from_secs(delay)).await;
        // Signed per attempt: the CRM refuses a signature older than 5 minutes.
        let timestamp = chrono::Utc::now().timestamp().to_string();
        let sent = state
            .http
            .post(&url)
            .header("content-type", "application/json")
            .header("x-ai-agent-timestamp", &timestamp)
            .header(
                "x-ai-agent-signature",
                sign(secret.expose(), &timestamp, &body),
            )
            .body(body.clone())
            .timeout(Duration::from_secs(20))
            .send()
            .await;
        match sent {
            Ok(response) if response.status().is_success() => {
                tracing::info!(%call, %function, "CRM report delivered");
                return;
            }
            Ok(response) if retryable(response.status().as_u16()) => {
                tracing::warn!(%call, %function, status = %response.status(), "CRM report failed; retrying");
            }
            Ok(response) => {
                tracing::error!(%call, %function, status = %response.status(), "CRM refused the report");
                return;
            }
            Err(e) => tracing::warn!(%call, %function, error = %e, "CRM unreachable; retrying"),
        }
    }
    tracing::error!(%call, %function, "giving up on CRM report");
}

/// 4xx means the CRM read the report and said no; only these can change.
fn retryable(status: u16) -> bool {
    status >= 500 || status == 408 || status == 429
}

async fn post_event(state: &AppState, call: CallId, event: &str, extra: Value) {
    let Some(link) = crm_ref(state, call).await else {
        return;
    };
    let mut payload = json!({
        "event": event,
        "call_id": link.call_id,
        "context_token": link.context_token,
        "voice_call_id": call,
    });
    if let (Some(payload), Some(extra)) = (payload.as_object_mut(), extra.as_object()) {
        payload.extend(extra.clone());
    }
    post(state, call, "provider-voice-ai-event", &payload).await;
}

/// The customer picked up. The CRM's timeline starts here, not at dial.
pub fn call_answered(state: &AppState, call: CallId) {
    let state = state.clone();
    tokio::spawn(async move { post_event(&state, call, "answered", json!({})).await });
}

/// The call ended with no media stream: not picked up, busy or failed. A call
/// with a stream ends through [`report_result`] instead.
pub fn call_ended(state: &AppState, call: CallId, status: &str, duration: Option<i32>) {
    let state = state.clone();
    let status = status.to_uppercase();
    tokio::spawn(async move {
        let extra = json!({ "status": status, "duration_seconds": duration });
        post_event(&state, call, "ended", extra).await;
    });
}

/// The recording is in our storage. The URL is temporary input: the CRM copies
/// the file to its own private storage.
pub async fn recording_stored(state: &AppState, call: CallId, key: &str) {
    if crm_ref(state, call).await.is_none() {
        return;
    }
    match state
        .storage
        .presign_get(key, Duration::from_secs(3600))
        .await
    {
        Ok(url) => post_event(state, call, "recording", json!({ "recording_url": url })).await,
        Err(e) => tracing::error!(%call, error = %e, "could not sign the recording for the CRM"),
    }
}

#[derive(sqlx::FromRow)]
struct ReportRow {
    language: String,
    detected_language: Option<String>,
    duration_secs: Option<i32>,
    extracted_fields: Option<Value>,
}

/// Sends the end-of-call result. `conversation` is false when the caller never
/// spoke, which the CRM treats as "try again" rather than a contact.
pub async fn report_result(state: &AppState, call: CallId, conversation: bool) {
    let Some(link) = crm_ref(state, call).await else {
        return;
    };
    let row: Result<Option<ReportRow>, _> = sqlx::query_as(
        "SELECT language, detected_language, extracted_fields, \
           COALESCE(duration_secs, EXTRACT(EPOCH FROM (COALESCE(ended_at, now()) - answered_at))::int) AS duration_secs \
         FROM calls WHERE id = $1",
    )
    .bind(call.0)
    .fetch_optional(&state.db)
    .await;
    let turns: Result<Vec<(String, String)>, _> = sqlx::query_as(
        "SELECT role, text FROM call_turns WHERE call_id = $1 AND role <> 'tool' ORDER BY seq",
    )
    .bind(call.0)
    .fetch_all(&state.db)
    .await;
    let followups: Result<Vec<(String,)>, _> =
        sqlx::query_as("SELECT topic FROM call_followups WHERE call_id = $1 ORDER BY created_at")
            .bind(call.0)
            .fetch_all(&state.db)
            .await;
    let (Ok(Some(row)), Ok(turns), Ok(followups)) = (row, turns, followups) else {
        tracing::error!(%call, "could not read the call for its CRM report");
        return;
    };
    let topics: Vec<String> = followups.into_iter().map(|(topic,)| topic).collect();
    let payload = result_payload(&link, conversation, &row, &turns, &topics);
    post(state, call, "provider-ai-agent-result", &payload).await;
}

fn result_payload(
    link: &CrmRef,
    conversation: bool,
    row: &ReportRow,
    turns: &[(String, String)],
    topics: &[String],
) -> Value {
    let fields = row.extracted_fields.as_ref();
    let custom = fields
        .and_then(|f| f.get("custom"))
        .and_then(Value::as_object);
    let language = [
        row.detected_language.as_deref(),
        Some(row.language.as_str()),
    ]
    .into_iter()
    .flatten()
    .find(|l| CRM_LANGUAGES.contains(l));
    let summary = fields
        .and_then(|f| f.get("summary"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    json!({
        "call_id": link.call_id,
        "context_token": link.context_token,
        "outcome": outcome(conversation, custom),
        "language": language,
        "summary": summary_text(summary, topics),
        "answers": custom.map(answers).unwrap_or_default(),
        "turns": turn_list(turns),
        "duration_seconds": row.duration_secs.filter(|d| *d >= 0),
    })
}

/// With no conversation the call needs a retry. With one, a failed extraction
/// still reports a conversation: the telecaller reads the transcript.
fn outcome(conversation: bool, custom: Option<&Map<String, Value>>) -> &'static str {
    if !conversation {
        return "NO_RESPONSE";
    }
    let reported = custom
        .and_then(|c| c.get(OUTCOME_FIELD))
        .and_then(Value::as_str)
        .map(str::trim);
    SPOKEN_OUTCOMES
        .into_iter()
        .find(|o| Some(*o) == reported)
        .unwrap_or("ANSWERED_QUALIFIED")
}

/// What the agent promised to send goes in the summary, so the telecaller who
/// reads it knows the customer is waiting for something.
fn summary_text(summary: Option<&str>, topics: &[String]) -> Option<String> {
    let promised =
        (!topics.is_empty()).then(|| format!("Promised to send: {}.", topics.join("; ")));
    let text = [summary.map(str::to_owned), promised]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" ");
    (!text.is_empty()).then(|| text.chars().take(4000).collect())
}

/// The CRM accepts short strings, numbers and booleans; `null` means not heard.
fn answers(custom: &Map<String, Value>) -> Map<String, Value> {
    custom
        .iter()
        .filter(|(key, _)| key.as_str() != OUTCOME_FIELD)
        .filter_map(|(key, value)| {
            let value = match value {
                Value::String(s) if s.trim().is_empty() => return None,
                Value::String(s) => Value::String(s.trim().chars().take(120).collect()),
                Value::Number(_) | Value::Bool(_) => value.clone(),
                _ => return None,
            };
            Some((key.clone(), value))
        })
        .collect()
}

fn turn_list(turns: &[(String, String)]) -> Vec<Value> {
    turns
        .iter()
        .filter(|(_, text)| !text.trim().is_empty())
        .take(400)
        .map(|(role, text)| {
            let text: String = text.trim().chars().take(4000).collect();
            json!({ "speaker": if role == "user" { "CUSTOMER" } else { "AGENT" }, "text": text })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link() -> CrmRef {
        CrmRef {
            call_id: uuid::Uuid::nil(),
            context_token: "a".repeat(64),
        }
    }

    fn row(extracted: Option<Value>) -> ReportRow {
        ReportRow {
            language: "auto".to_owned(),
            detected_language: Some("hi-IN".to_owned()),
            duration_secs: Some(42),
            extracted_fields: extracted,
        }
    }

    #[test]
    fn signature_matches_the_crm_scheme() {
        // The CRM's tests/api/voice-backend-adapter.test.ts pins the same vector.
        assert_eq!(
            sign("secret", "1700000000", "{}"),
            "sha256=b8569b78799ff9e3cbff0fc2d63a33a2b57f3282abd07c37ae5e8e7d79a5f163"
        );
    }

    #[test]
    fn only_server_errors_are_retried() {
        assert!(retryable(500) && retryable(503) && retryable(429));
        assert!(!retryable(401) && !retryable(403) && !retryable(409) && !retryable(422));
    }

    #[test]
    fn token_must_be_lowercase_hex() {
        assert!(link().validate().is_ok());
        let bad = |token: String| {
            CrmRef {
                context_token: token,
                ..link()
            }
            .validate()
            .is_err()
        };
        assert!(bad("A".repeat(64)) && bad("a".repeat(63)) && bad("z".repeat(64)));
    }

    #[test]
    fn silence_is_a_retry_whatever_extraction_says() {
        let p = result_payload(&link(), false, &row(None), &[], &[]);
        assert_eq!(p["outcome"], "NO_RESPONSE");
        assert_eq!(p["summary"], Value::Null);
        assert_eq!(p["answers"], json!({}));
    }

    #[test]
    fn outcome_comes_from_its_field_and_never_reaches_the_answers() {
        let extracted = json!({
            "summary": " Wants a City. ",
            "custom": {
                "call_outcome": "CALLBACK_REQUESTED",
                "budget_max": 1200000,
                "finance_required": true,
                "variant": null,
                "interested_model": "  City  ",
                "purchase_timeline": "",
            }
        });
        let p = result_payload(&link(), true, &row(Some(extracted)), &[], &[]);
        assert_eq!(p["outcome"], "CALLBACK_REQUESTED");
        assert_eq!(p["summary"], "Wants a City.");
        assert_eq!(p["language"], "hi-IN");
        assert_eq!(p["duration_seconds"], 42);
        assert_eq!(
            p["answers"],
            json!({ "budget_max": 1200000, "finance_required": true, "interested_model": "City" })
        );
    }

    #[test]
    fn a_failed_extraction_still_reports_the_conversation() {
        let p = result_payload(&link(), true, &row(None), &[], &[]);
        assert_eq!(p["outcome"], "ANSWERED_QUALIFIED");
        let odd = json!({ "custom": { "call_outcome": "FAILED" } });
        let p = result_payload(&link(), true, &row(Some(odd)), &[], &[]);
        assert_eq!(p["outcome"], "ANSWERED_QUALIFIED");
    }

    #[test]
    fn unknown_language_is_left_for_the_crm() {
        let mut r = row(None);
        r.detected_language = Some("fr-FR".to_owned());
        assert_eq!(
            result_payload(&link(), true, &r, &[], &[])["language"],
            Value::Null
        );
        r.language = "ta-IN".to_owned();
        assert_eq!(
            result_payload(&link(), true, &r, &[], &[])["language"],
            "ta-IN"
        );
    }

    #[test]
    fn promises_are_kept_in_the_summary_and_turns_are_mapped() {
        let turns = [
            ("assistant".to_owned(), "Hello".to_owned()),
            ("user".to_owned(), " Hi ".to_owned()),
            ("user".to_owned(), "  ".to_owned()),
        ];
        let topics = ["price list".to_owned()];
        let p = result_payload(&link(), true, &row(None), &turns, &topics);
        assert_eq!(p["summary"], "Promised to send: price list.");
        assert_eq!(
            p["turns"],
            json!([
                { "speaker": "AGENT", "text": "Hello" },
                { "speaker": "CUSTOMER", "text": "Hi" },
            ])
        );
    }
}
