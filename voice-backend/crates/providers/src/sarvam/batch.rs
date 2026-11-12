//! Sarvam batch (REST) speech-to-text for short clips (up to 30 s).
//!
//! `POST /speech-to-text` with a multipart `file`. Used after the call to
//! re-transcribe caller turns: it is more accurate than the realtime stream.

use reqwest::multipart::{Form, Part};
use serde::Deserialize;

use super::record_error;
use crate::ProviderError;

/// Longest clip the REST endpoint accepts.
pub const BATCH_MAX_SECONDS: f64 = 30.0;

/// Batch STT settings.
#[derive(Debug, Clone)]
pub struct SarvamBatchSttConfig {
    /// Endpoint URL, normally `https://api.sarvam.ai/speech-to-text`.
    pub url: String,
    /// Model, normally `saaras:v4`.
    pub model: String,
    /// `api-subscription-key`.
    pub api_key: String,
    /// Expected language (BCP-47, e.g. `en-IN`); `None` = auto-detect.
    pub language: Option<String>,
    /// Names and words to expect (up to 50, each up to 64 characters;
    /// `saaras:v4` only). They make names like the caller's or the staff's
    /// come out right.
    pub keyterms: Vec<String>,
}

/// The `keyterms` Sarvam accepts: trimmed, 1–64 characters, no duplicates,
/// at most 50.
pub fn clean_keyterms(terms: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for t in terms {
        let t = t.split_whitespace().collect::<Vec<_>>().join(" ");
        let n = t.chars().count();
        if (1..=64).contains(&n) && !out.iter().any(|o| o.eq_ignore_ascii_case(&t)) {
            out.push(t);
        }
        if out.len() == 50 {
            break;
        }
    }
    out
}

/// One batch transcription result.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct BatchTranscript {
    /// The transcript text.
    pub transcript: String,
    /// Detected language (BCP-47), when Sarvam reports one.
    #[serde(default)]
    pub language_code: Option<String>,
}

/// Transcribes one WAV clip (auto-detected language unless one is set).
pub async fn transcribe_wav(
    http: &reqwest::Client,
    config: &SarvamBatchSttConfig,
    wav: Vec<u8>,
) -> Result<BatchTranscript, ProviderError> {
    let file = Part::bytes(wav)
        .file_name("turn.wav")
        .mime_str("audio/wav")
        .map_err(|e| ProviderError::Protocol(e.to_string()))?;
    let mut form = Form::new()
        .part("file", file)
        .text("model", config.model.clone())
        .text("mode", "transcribe")
        .text(
            "language_code",
            config
                .language
                .clone()
                .unwrap_or_else(|| "unknown".to_owned()),
        );
    if !config.keyterms.is_empty() && config.model.starts_with("saaras:v4") {
        form = form.text(
            "keyterms",
            serde_json::to_string(&config.keyterms).unwrap_or_default(),
        );
    }
    let resp = http
        .post(&config.url)
        .header("api-subscription-key", &config.api_key)
        .multipart(form)
        // A 30 s clip takes a few seconds; never hang a call's post-processing.
        .timeout(std::time::Duration::from_secs(45))
        .send()
        .await?;
    let status = resp.status().as_u16();
    if !resp.status().is_success() {
        let body: String = resp
            .text()
            .await
            .unwrap_or_default()
            .chars()
            .take(500)
            .collect();
        record_error("stt_batch", &status.to_string());
        return Err(ProviderError::Status { status, body });
    }
    resp.json::<BatchTranscript>()
        .await
        .map_err(|e| ProviderError::Protocol(e.to_string()))
}

#[cfg(test)]
mod tests {
    #[test]
    fn keyterms_are_cleaned() {
        let t = super::clean_keyterms(
            [
                "  Star  Growth Hub ",
                "star growth hub",
                "",
                &"x".repeat(65),
                "Dikshita",
            ]
            .map(String::from),
        );
        assert_eq!(t, vec!["Star Growth Hub".to_owned(), "Dikshita".to_owned()]);
        let many = super::clean_keyterms((0..80).map(|i| format!("t{i}")));
        assert_eq!(many.len(), 50);
    }

    use super::*;

    #[test]
    fn parses_the_documented_response() {
        let r: BatchTranscript = serde_json::from_str(
            r#"{"request_id":"x","transcript":"வணக்கம்","language_code":"ta-IN","language_probability":0.93}"#,
        )
        .unwrap();
        assert_eq!(r.transcript, "வணக்கம்");
        assert_eq!(r.language_code.as_deref(), Some("ta-IN"));
    }
}
