//! What a caller or staff member hears while a call connects: soft hold
//! music, or the Indian ringing tone. Each organisation picks one.
//!
//! The music is made here from a few sine notes, so there is no audio file
//! to ship and no licence to worry about. It stays inside the phone band
//! (roughly 300–3400 Hz) so it survives a mobile call.

use std::{f32::consts::TAU, sync::LazyLock};

use bytes::Bytes;
use common::ids::TenantId;

use crate::state::AppState;

/// The sound played while a call connects.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HoldSound {
    /// Soft generated hold music (the default).
    Music,
    /// The Indian ringing tone.
    Ringing,
}

impl HoldSound {
    /// Used when an organisation has not chosen.
    pub const DEFAULT: Self = Self::Music;

    /// From its stored name.
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "music" => Some(Self::Music),
            "ringing" => Some(Self::Ringing),
            _ => None,
        }
    }

    /// Its stored name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Music => "music",
            Self::Ringing => "ringing",
        }
    }

    /// One loop of the sound as 8 kHz μ-law.
    pub fn clip(self) -> Bytes {
        match self {
            Self::Music => MUSIC.clone(),
            Self::Ringing => RINGING.clone(),
        }
    }
}

static MUSIC: LazyLock<Bytes> = LazyLock::new(music);
static RINGING: LazyLock<Bytes> = LazyLock::new(super::bridge::ringback);

/// The organisation's choice; music when it has none.
pub async fn for_tenant(state: &AppState, tenant: TenantId) -> HoldSound {
    sqlx::query_scalar::<_, String>("SELECT hold_sound FROM tenants WHERE id = $1")
        .bind(tenant.0)
        .fetch_optional(&state.db)
        .await
        .ok()
        .flatten()
        .and_then(|s| HoldSound::parse(&s))
        .unwrap_or(HoldSound::DEFAULT)
}

const RATE: f32 = 8000.0;
/// Seconds per chord, and per arpeggio note.
const CHORD_SECS: f32 = 2.0;
const STEP_SECS: f32 = 0.25;
/// Loudest sample. The ringing tone peaks at 5000; music a little above,
/// since most of it is quieter.
const PEAK: f32 = 6500.0;

fn hz(midi: i32) -> f32 {
    440.0 * 2f32.powf((midi - 69) as f32 / 12.0)
}

/// Adds one tone to `buf`: a few harmonics with an `attack`, an exponential
/// fade at `decay` per second, and a short release so it never clicks.
fn tone(buf: &mut [f32], start: f32, freq: f32, len: f32, gain: f32, attack: f32, decay: f32) {
    let s0 = (start * RATE) as usize;
    let n = ((len * RATE) as usize).min(buf.len().saturating_sub(s0));
    for i in 0..n {
        let t = i as f32 / RATE;
        let env = (t / attack).min(1.0) * (-t * decay).exp() * ((len - t) / 0.08).clamp(0.0, 1.0);
        let p = t * freq * TAU;
        let v = p.sin() + 0.35 * (2.0 * p).sin() + 0.12 * (3.0 * p).sin();
        buf[s0 + i] += v * env * gain;
    }
}

/// Sixteen seconds of a gentle electric-piano arpeggio over a soft pad:
/// C – Am – F – G, twice, the second time with a different pattern. It ends
/// on G, which leads back into the C it starts with.
fn music() -> Bytes {
    const CHORDS: [[i32; 3]; 4] = [[60, 64, 67], [57, 60, 64], [53, 57, 60], [55, 59, 62]];
    const PATTERNS: [[usize; 8]; 2] = [[0, 1, 2, 3, 2, 1, 2, 1], [0, 2, 1, 3, 2, 3, 1, 2]];
    let total = CHORD_SECS * (CHORDS.len() * PATTERNS.len()) as f32;
    let mut buf = vec![0.0_f32; (total * RATE) as usize];
    for (pass, pattern) in PATTERNS.iter().enumerate() {
        for (c, chord) in CHORDS.iter().enumerate() {
            let at = (pass * CHORDS.len() + c) as f32 * CHORD_SECS;
            // Pad: the chord itself, slow in and out.
            for &n in chord {
                tone(&mut buf, at, hz(n), CHORD_SECS, 0.12, 0.35, 0.3);
            }
            // Arpeggio an octave up, each note left to ring.
            let notes = [chord[0] + 12, chord[1] + 12, chord[2] + 12, chord[0] + 24];
            for (k, &i) in pattern.iter().enumerate() {
                let start = at + k as f32 * STEP_SECS;
                let len = (total - start).min(0.9);
                tone(&mut buf, start, hz(notes[i]), len, 0.5, 0.006, 2.8);
            }
        }
    }
    // Fade the loop's edges so the repeat is seamless.
    let edge = (0.03 * RATE) as usize;
    let len = buf.len();
    for i in 0..edge {
        let g = i as f32 / edge as f32;
        buf[i] *= g;
        buf[len - 1 - i] *= g;
    }
    let loudest = buf.iter().fold(0.0_f32, |m, v| m.max(v.abs())).max(1e-6);
    let scale = PEAK / loudest;
    buf.iter()
        .map(|v| audio::mulaw::encode((v * scale) as i16))
        .collect::<Vec<u8>>()
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_round_trip() {
        for s in [HoldSound::Music, HoldSound::Ringing] {
            assert_eq!(HoldSound::parse(s.as_str()), Some(s));
        }
        assert_eq!(HoldSound::parse("jazz"), None);
    }

    #[test]
    fn music_is_sixteen_seconds_and_never_silent_for_long() {
        let m = HoldSound::Music.clip();
        assert_eq!(m.len(), 16 * 8000);
        // Every 20 ms frame after the fade-in has sound in it.
        for (i, frame) in m.chunks(160).enumerate().skip(1) {
            let loud = frame
                .iter()
                .map(|&b| i32::from(audio::mulaw::decode(b)).abs())
                .max()
                .unwrap_or(0);
            assert!(loud > 300, "frame {i} is nearly silent ({loud})");
        }
    }

    #[test]
    fn music_stays_below_the_peak_and_starts_and_ends_quietly() {
        let m = HoldSound::Music.clip();
        let pcm: Vec<i32> = m
            .iter()
            .map(|&b| i32::from(audio::mulaw::decode(b)).abs())
            .collect();
        assert!(pcm.iter().all(|&v| v <= PEAK as i32 + 200));
        assert!(pcm[0] < 100 && pcm[pcm.len() - 1] < 100);
    }

    #[test]
    fn ringing_is_the_ringback_tone() {
        assert_eq!(HoldSound::Ringing.clip(), super::super::bridge::ringback());
    }
}
