//! Automatic gain control for caller audio.
//!
//! A caller on earbuds, or holding the phone away, arrives quiet. Voice
//! detection then misses short answers and speech-to-text mishears. This
//! raises a quiet voice towards a normal level before both see it.
//!
//! - The level is measured only on frames that stand well above the line's
//!   noise floor (speech), so hiss and silence never pull the gain up.
//! - The gain is between 1 and [`MAX_GAIN`]: a loud voice is never turned
//!   down and a quiet one is raised at most 2x (+6 dB). At 4x, line noise
//!   and the agent's own echo were raised into "speech" and cut the agent
//!   off on a third of its replies (2026-12-03).
//! - The gain rises slowly and falls at once, so a caller who suddenly
//!   speaks up is not clipped.
//! - The same gain applies to every frame, so speech and noise keep their
//!   ratio: the boost does not invent speech out of noise.

use crate::mulaw;

/// Speech level to aim for (RMS of 16-bit samples, about -21 dBFS): a
/// clear phone voice.
const TARGET_RMS: f32 = 2_900.0;
/// Most the caller is ever raised (+6 dB).
pub const MAX_GAIN: f32 = 2.0;
/// A frame counts as speech when it is this many times the noise floor...
const SPEECH_OVER_NOISE: f32 = 4.0;
/// ...and at least this loud (about -47 dBFS), so a silent line with a
/// near-zero floor does not count clicks as speech.
const SPEECH_MIN_RMS: f32 = 150.0;
/// Weight of each speech frame in the level (about 0.4 s to settle).
const LEVEL_SMOOTHING: f32 = 0.05;
/// Most the gain grows per 20 ms frame (about +4 dB a second).
const GAIN_RISE: f32 = 1.01;
/// Frames to measure before boosting, so one loud first word is not
/// followed by a jump.
const WARMUP_SPEECH_FRAMES: u32 = 10;

/// Gain state for one call's caller audio.
#[derive(Debug, Clone)]
pub struct Agc {
    noise: f32,
    level: f32,
    gain: f32,
    speech_frames: u32,
}

impl Default for Agc {
    fn default() -> Self {
        Self {
            noise: 100.0,
            level: TARGET_RMS,
            gain: 1.0,
            speech_frames: 0,
        }
    }
}

impl Agc {
    /// Current gain (1.0 = unchanged).
    pub fn gain(&self) -> f32 {
        self.gain
    }

    /// Boosts one frame of 8 kHz μ-law audio in place.
    pub fn process(&mut self, frame: &mut [u8]) {
        if frame.is_empty() {
            return;
        }
        let samples: Vec<i16> = frame.iter().map(|&c| mulaw::decode(c)).collect();
        let rms = (samples.iter().map(|&s| f32::from(s).powi(2)).sum::<f32>()
            / samples.len() as f32)
            .sqrt();

        // Noise floor: follows quiet frames down quickly, creeps up slowly
        // (about 1 dB a second) so a noisier line is learned in time.
        if rms < self.noise {
            self.noise = 0.8 * self.noise + 0.2 * rms;
        } else {
            self.noise *= 1.002;
        }

        if rms >= SPEECH_MIN_RMS && rms >= self.noise * SPEECH_OVER_NOISE {
            self.level = (1.0 - LEVEL_SMOOTHING) * self.level + LEVEL_SMOOTHING * rms;
            self.speech_frames = self.speech_frames.saturating_add(1);
        }

        let wanted = if self.speech_frames < WARMUP_SPEECH_FRAMES {
            1.0
        } else {
            (TARGET_RMS / self.level.max(1.0)).clamp(1.0, MAX_GAIN)
        };
        self.gain = if wanted < self.gain {
            wanted
        } else {
            (self.gain * GAIN_RISE).min(wanted)
        };
        // A peak in this frame must not clip: lower the gain for it.
        let peak = samples
            .iter()
            .map(|&s| f32::from(s).abs())
            .fold(0.0, f32::max);
        let gain = if peak * self.gain > 32_000.0 {
            32_000.0 / peak.max(1.0)
        } else {
            self.gain
        };
        if (gain - 1.0).abs() < 1e-3 {
            return;
        }
        for (code, s) in frame.iter_mut().zip(samples) {
            let boosted = (f32::from(s) * gain).clamp(-32_000.0, 32_000.0) as i16;
            *code = mulaw::encode(boosted);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 20 ms of a 300 Hz tone at `amp`, in μ-law.
    fn tone(amp: f32, phase: &mut f32) -> Vec<u8> {
        (0..160)
            .map(|_| {
                *phase += 2.0 * std::f32::consts::PI * 300.0 / 8000.0;
                mulaw::encode((amp * phase.sin()) as i16)
            })
            .collect()
    }

    fn rms(frame: &[u8]) -> f32 {
        (frame.iter().map(|&c| f32::from(mulaw::decode(c)).powi(2)).sum::<f32>() / frame.len() as f32).sqrt()
    }

    #[test]
    fn a_quiet_voice_is_raised_towards_normal() {
        let mut agc = Agc::default();
        let mut phase = 0.0;
        let mut last = 0.0;
        // 3 s of a voice at a quarter of the normal level.
        for _ in 0..150 {
            let mut f = tone(1_000.0, &mut phase);
            agc.process(&mut f);
            last = rms(&f);
        }
        // Raised to the 2x limit: half way to normal, never more.
        assert!((agc.gain() - MAX_GAIN).abs() < 1e-3, "gain {}", agc.gain());
        assert!(last > 1_000.0 && last < 1_600.0, "rms {last}");
    }

    #[test]
    fn a_normal_voice_is_left_alone() {
        let mut agc = Agc::default();
        let mut phase = 0.0;
        for _ in 0..150 {
            let mut f = tone(4_500.0, &mut phase);
            let before = f.clone();
            agc.process(&mut f);
            assert_eq!(f, before);
        }
        assert_eq!(agc.gain(), 1.0);
    }

    #[test]
    fn silence_and_hiss_do_not_raise_the_gain() {
        let mut agc = Agc::default();
        let mut phase = 0.0;
        for _ in 0..250 {
            let mut f = tone(60.0, &mut phase);
            agc.process(&mut f);
        }
        assert_eq!(agc.gain(), 1.0);
        let mut silence = vec![mulaw::SILENCE; 160];
        agc.process(&mut silence);
        assert_eq!(silence, vec![mulaw::SILENCE; 160]);
    }

    #[test]
    fn a_caller_who_speaks_up_is_not_clipped() {
        let mut agc = Agc::default();
        let mut phase = 0.0;
        for _ in 0..150 {
            let mut f = tone(900.0, &mut phase);
            agc.process(&mut f);
        }
        assert!(agc.gain() > 1.9);
        // Suddenly loud: no sample may hit the limit.
        let mut f = tone(12_000.0, &mut phase);
        agc.process(&mut f);
        let peak = f.iter().map(|&c| i32::from(mulaw::decode(c)).abs()).max().unwrap();
        assert!(peak <= 32_124, "peak {peak}");
        // Within a second the boost is gone.
        for _ in 0..50 {
            let mut f = tone(12_000.0, &mut phase);
            agc.process(&mut f);
        }
        assert!(agc.gain() < 1.2, "gain {}", agc.gain());
    }
}
