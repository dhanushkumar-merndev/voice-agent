//! Small helpers: call hours, stream tokens, hashing, validation.

use std::sync::LazyLock;

use chrono::{Timelike, Utc};
use common::{config::CallHoursConfig, ids::CallId, AppError, ErrorCode};
use hmac::{Hmac, Mac};
use regex::Regex;
use sha2::{Digest, Sha256};

/// Rejects calls outside the configured window (local time of `CALL_HOURS_TZ`).
pub fn check_call_hours(cfg: &CallHoursConfig) -> Result<(), AppError> {
    if !cfg.enforced {
        return Ok(());
    }
    let hour = Utc::now().with_timezone(&cfg.timezone).hour();
    if hour >= cfg.start_hour && hour < cfg.end_hour {
        Ok(())
    } else {
        Err(AppError::new(
            ErrorCode::OutsideCallHours,
            format!(
                "calls are allowed only between {:02}:00 and {:02}:00 {}",
                cfg.start_hour,
                cfg.end_hour,
                cfg.timezone.name()
            ),
        ))
    }
}

/// Refuses when the organisation is making too many requests that cost
/// the platform money without being charged (previews, AI edits, reviews).
pub fn check_spend_rate(
    state: &crate::state::AppState,
    tenant: common::ids::TenantId,
) -> Result<(), AppError> {
    if state.spend_limiter.check_key(&tenant).is_err() {
        return Err(AppError::new(
            ErrorCode::RateLimited,
            "too many requests; wait a minute and try again",
        ));
    }
    Ok(())
}

/// Refuses a number outside the countries the platform dials
/// (`CALL_ALLOWED_PREFIXES`). `what` names the field in the message.
pub fn check_destination(
    limits: &common::config::LimitsConfig,
    number: &str,
    what: &str,
) -> Result<(), AppError> {
    if limits.may_dial(number) {
        return Ok(());
    }
    Err(AppError::bad_request(format!(
        "{what} must start with {}; calls to other countries are not enabled",
        limits.allowed_prefixes.join(" or ")
    )))
}

/// Per-call token required on the media WebSocket URL: the first 16
/// bytes of HMAC-SHA256(secret, call_id), hex. Derived, never stored.
pub fn stream_token(secret: &str, call: CallId) -> String {
    let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(secret.as_bytes()) else {
        return String::new();
    };
    mac.update(call.to_string().as_bytes());
    hex::encode(&mac.finalize().into_bytes()[..16])
}

/// Hex SHA-256.
pub fn sha256_hex(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

static E164: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^\+[1-9]\d{7,14}$").ok());

/// `true` for E.164 numbers such as `+919876543210`.
pub fn is_e164(number: &str) -> bool {
    E164.as_ref().is_some_and(|re| re.is_match(number))
}

/// `true` for `auto` or a BCP-47 code like `hi-IN`.
pub fn is_language(code: &str) -> bool {
    if code == "auto" {
        return true;
    }
    let mut parts = code.split('-');
    let lang = parts.next().unwrap_or_default();
    let region = parts.next().unwrap_or_default();
    (2..=3).contains(&lang.len())
        && lang.chars().all(|c| c.is_ascii_lowercase())
        && region.len() == 2
        && region.chars().all(|c| c.is_ascii_uppercase())
        && parts.next().is_none()
}

/// Percentile (nearest rank) of a sample; `None` when empty.
pub fn percentile(values: &[i64], p: f64) -> Option<i64> {
    if values.is_empty() {
        return None;
    }
    let mut v = values.to_vec();
    v.sort_unstable();
    let rank = ((p / 100.0) * v.len() as f64).ceil() as usize;
    v.get(rank.saturating_sub(1).min(v.len() - 1)).copied()
}

/// Names to help speech-to-text spell them right on `call`: the
/// organisation's name, its people, its teams and the call's staff member.
pub async fn call_keyterms(state: &crate::state::AppState, call: CallId) -> Vec<String> {
    let rows: Vec<(String,)> = sqlx::query_as(
        "WITH c AS (SELECT tenant_id, user_id FROM calls WHERE id = $1) \
         SELECT t.name FROM tenants t, c WHERE t.id = c.tenant_id \
         UNION SELECT u.display_name FROM users u, c \
           WHERE u.active AND (u.tenant_id = c.tenant_id OR u.id = c.user_id) \
         UNION SELECT tm.name FROM teams tm, c WHERE tm.tenant_id = c.tenant_id \
         LIMIT 100",
    )
    .bind(call.0)
    .fetch_all(&state.db)
    .await
    .unwrap_or_default();
    // The placeholder organisation name is not a word anyone says: given as
    // a hint, speech-to-text "heard" it in silence ("डिफॉल्ट संगठन").
    providers::sarvam::clean_keyterms(
        rows.into_iter()
            .map(|(n,)| n)
            .filter(|n| !n.trim().eq_ignore_ascii_case("default organization")),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validators() {
        assert!(is_e164("+919876543210"));
        assert!(!is_e164("9876543210"));
        assert!(!is_e164("+91 98765"));
        assert!(is_language("auto") && is_language("ta-IN"));
        assert!(!is_language("tamil"));
    }

    #[test]
    fn tokens_are_stable_and_distinct() {
        let a = CallId::new();
        let b = CallId::new();
        assert_eq!(stream_token("s", a), stream_token("s", a));
        assert_ne!(stream_token("s", a), stream_token("s", b));
        assert_ne!(stream_token("s", a), stream_token("t", a));
        assert_eq!(stream_token("s", a).len(), 32);
    }

    #[test]
    fn percentiles() {
        let v = [100, 200, 300, 400, 500, 600, 700, 800, 900, 1000];
        assert_eq!(percentile(&v, 50.0), Some(500));
        assert_eq!(percentile(&v, 95.0), Some(1000));
        assert_eq!(percentile(&[], 50.0), None);
    }

    #[test]
    fn call_hours_disabled() {
        let cfg = CallHoursConfig {
            enforced: false,
            start_hour: 9,
            end_hour: 9,
            timezone: chrono_tz::Asia::Kolkata,
        };
        assert!(check_call_hours(&cfg).is_ok());
        let all_day = CallHoursConfig {
            enforced: true,
            start_hour: 0,
            end_hour: 24,
            ..cfg
        };
        assert!(check_call_hours(&all_day).is_ok());
    }
}

/// The useful part of a provider's error, e.g. Plivo's `"error"` text out
/// of `plivo returned 400: {"error": "…"}`. At most 300 characters.
pub fn provider_detail(err: &str) -> String {
    let from_json = err
        .find('{')
        .and_then(|i| serde_json::from_str::<serde_json::Value>(&err[i..]).ok())
        .and_then(|v| {
            ["error", "message"]
                .iter()
                .find_map(|k| v.get(*k).and_then(|x| x.as_str()).map(str::to_owned))
        });
    from_json
        .unwrap_or_else(|| err.to_owned())
        .trim()
        .chars()
        .take(300)
        .collect()
}

/// Keeps why a call could not be placed, for the call page. The first
/// error wins.
pub async fn note_call_error(db: &sqlx::PgPool, call: CallId, err: &str) {
    let _ = sqlx::query("UPDATE calls SET error_detail = COALESCE(error_detail, $2) WHERE id = $1")
        .bind(call.0)
        .bind(provider_detail(err))
        .execute(db)
        .await;
}

#[cfg(test)]
mod provider_detail_tests {
    use super::provider_detail;

    #[test]
    fn picks_the_providers_message() {
        let e = "plivo returned 400: {\n  \"api_id\": \"x\",\n  \"error\": \"from parameter is invalid.\"\n}";
        assert_eq!(provider_detail(e), "from parameter is invalid.");
        assert_eq!(provider_detail("connection refused"), "connection refused");
        assert_eq!(provider_detail(&"x".repeat(500)).len(), 300);
    }
}
