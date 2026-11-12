//! Recorded lines: an organisation can upload its own audio for any line
//! the system speaks (an IVR greeting in a real person's voice, say). The
//! recording is matched by its text, so it plays wherever that exact line
//! is said; change the text and the synthesized voice is used again.

use std::time::Duration;

use bytes::Bytes;
use common::{ids::TenantId, AppError};
use moka::sync::Cache;
use uuid::Uuid;

use crate::state::AppState;

/// Longest recording.
pub const MAX_SECS: usize = 120;

/// What a line is matched by: lower case, spaces collapsed.
pub fn text_key(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Recordings in memory, so a menu does not wait on storage.
pub struct Recordings {
    cache: Cache<(Uuid, String), Option<Bytes>>,
}

impl Default for Recordings {
    fn default() -> Self {
        Self {
            cache: Cache::builder()
                .max_capacity(2_000)
                .time_to_live(Duration::from_secs(600))
                .build(),
        }
    }
}

impl Recordings {
    /// The organisation's recording of `text`, if it has one.
    pub async fn find(&self, state: &AppState, tenant: TenantId, text: &str) -> Option<Bytes> {
        let key = (tenant.0, text_key(text));
        if let Some(hit) = self.cache.get(&key) {
            return hit;
        }
        let row: Result<Option<(Vec<u8>,)>, _> = sqlx::query_as(
            "SELECT audio FROM line_recordings WHERE tenant_id = $1 AND text_key = $2",
        )
        .bind(tenant.0)
        .bind(&key.1)
        .fetch_optional(&state.db)
        .await;
        let audio = match row {
            Ok(found) => found.map(|(a,)| Bytes::from(a)),
            Err(e) => {
                // Not cached: the database may answer next time.
                tracing::warn!(error = %e, "recording lookup failed");
                return None;
            }
        };
        self.cache.insert(key, audio.clone());
        audio
    }

    /// Forgets `text` after its recording changes.
    pub fn forget(&self, tenant: TenantId, text: &str) {
        self.cache.invalidate(&(tenant.0, text_key(text)));
    }
}

/// 8 kHz μ-law from an uploaded WAV: 8 kHz mono, 16-bit PCM or μ-law. The
/// dashboard converts any audio file to that before uploading.
pub fn to_mulaw(wav: &[u8]) -> Result<Vec<u8>, AppError> {
    use audio::wav::{WavEncoding, WavStripper};

    let mut w = WavStripper::new();
    let data = w.push(Bytes::copy_from_slice(wav));
    let Some(f) = w.format() else {
        return Err(AppError::bad_request("the audio must be a WAV file"));
    };
    if f.sample_rate != 8000 || f.channels != 1 {
        return Err(AppError::bad_request(format!(
            "the WAV must be 8 kHz mono (it is {} Hz, {} channel(s)); the dashboard converts any audio file for you",
            f.sample_rate, f.channels
        )));
    }
    let out: Vec<u8> = match (f.encoding, f.bits_per_sample) {
        (WavEncoding::Mulaw, 8) => data.to_vec(),
        (WavEncoding::Pcm, 16) => data
            .chunks_exact(2)
            .map(|s| audio::mulaw::encode(i16::from_le_bytes([s[0], s[1]])))
            .collect(),
        _ => return Err(AppError::bad_request("the WAV must be 16-bit PCM or μ-law")),
    };
    if out.len() < 1600 {
        return Err(AppError::bad_request("the recording is shorter than 0.2 s"));
    }
    if out.len() > MAX_SECS * 8000 {
        return Err(AppError::bad_request(format!(
            "the recording is longer than {MAX_SECS} s"
        )));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_match_whatever_the_spacing_and_case() {
        assert_eq!(
            text_key("  Hello,\n and THANK you  "),
            text_key("hello, and thank you")
        );
        assert_ne!(text_key("Press 1"), text_key("Press 2"));
    }

    fn wav16(rate: u32, channels: u16, samples: &[i16]) -> Vec<u8> {
        let data: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        let mut out = Vec::new();
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
        out.extend_from_slice(b"WAVEfmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&channels.to_le_bytes());
        out.extend_from_slice(&rate.to_le_bytes());
        out.extend_from_slice(&(rate * u32::from(channels) * 2).to_le_bytes());
        out.extend_from_slice(&(channels * 2).to_le_bytes());
        out.extend_from_slice(&16u16.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&data);
        out
    }

    #[test]
    fn converts_8k_mono_pcm_and_refuses_the_rest() {
        let tone: Vec<i16> = (0..8000)
            .map(|i| ((i % 40) * 500 - 10_000) as i16)
            .collect();
        let m = to_mulaw(&wav16(8000, 1, &tone)).unwrap();
        assert_eq!(m.len(), 8000);
        assert!(to_mulaw(&wav16(44_100, 1, &tone)).is_err());
        assert!(to_mulaw(&wav16(8000, 2, &tone)).is_err());
        assert!(to_mulaw(&wav16(8000, 1, &tone[..100])).is_err());
        assert!(to_mulaw(b"not audio at all").is_err());
    }
}
