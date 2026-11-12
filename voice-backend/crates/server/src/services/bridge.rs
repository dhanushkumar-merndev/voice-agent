//! Connecting a customer and a staff member through this server.
//!
//! The staff member's mobile is rung from the organisation's number as a
//! second Plivo call ("leg") whose audio stream also comes here; frames are
//! relayed both ways. Because both voices pass through, each side is kept
//! as speech segments for a two-speaker transcript after the call.

use std::{
    future::Future,
    sync::Arc,
    time::{Duration, Instant},
};

use bytes::Bytes;
use common::{
    ids::{CallId, TenantId},
    mask::mask_phone,
    AppError, ErrorCode,
};
use pipeline::{
    playout::{Playout, PlayoutEvent},
    MediaIn, MediaOut,
};
use telephony::client::MakeCall;
use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;

use super::{
    ivr::{self, Media},
    postcall,
    registry::{CallPlan, CallSlot, LegMedia, LegPlan},
};
use crate::state::AppState;

/// India ringback (400 Hz, 25 Hz modulated; 0.4 s on, 0.2 off, 0.4 on,
/// 2 s off) as 8 kHz μ-law.
pub fn ringback() -> Bytes {
    let rate = 8000.0_f32;
    let on = |t: f32| (t < 0.4) || (0.6..1.0).contains(&t);
    let samples: Vec<u8> = (0..24_000)
        .map(|i| {
            let t = i as f32 / rate;
            let v = if on(t) {
                let carrier = (t * 400.0 * std::f32::consts::TAU).sin();
                let env = 0.5 + 0.5 * (t * 25.0 * std::f32::consts::TAU).sin();
                carrier * env * 5000.0
            } else {
                0.0
            };
            audio::mulaw::encode(v as i16)
        })
        .collect();
    Bytes::from(samples)
}

/// The organisation's hold sound (music or ringing) on one side while
/// something else happens; also notices that side hanging up.
pub struct Hold {
    playout: Playout,
    events: mpsc::Receiver<PlayoutEvent>,
    tone: Bytes,
    next: u64,
}

impl Hold {
    /// Starts the organisation's hold sound.
    pub async fn start(state: &AppState, tenant: TenantId, media: &Media) -> Self {
        let tone = super::hold_sound::for_tenant(state, tenant).await.clip();
        let (playout, events) = Playout::spawn(media.tx.clone(), state.pipeline.playout_lead);
        let mut hold = Self {
            playout,
            events,
            tone,
            next: 2_000_000,
        };
        hold.replay().await;
        hold
    }

    async fn replay(&mut self) {
        self.next += 1;
        self.playout.play_clip(self.next, self.tone.clone()).await;
    }

    /// Runs `fut` while the tone loops. `None` if this side hung up first.
    pub async fn wait<F: Future>(&mut self, media: &mut Media, fut: F) -> Option<F::Output> {
        tokio::pin!(fut);
        loop {
            tokio::select! {
                out = &mut fut => return Some(out),
                ev = self.events.recv() => {
                    if matches!(ev, Some(PlayoutEvent::Drained)) {
                        self.replay().await;
                    }
                }
                m = media.rx.recv() => {
                    // Audio and keys are ignored while on hold.
                    m.as_ref()?;
                }
            }
        }
    }

    /// Stops the tone.
    pub async fn stop(&self, media: &Media) {
        let _ = self.playout.clear().await;
        let _ = media.tx.send(MediaOut::Clear).await;
    }
}

/// A staff mobile being rung.
pub struct Leg {
    /// Leg ID (also its slot's ID).
    pub id: CallId,
    /// The leg's stream once answered; an error if it ended unanswered.
    pub rx: oneshot::Receiver<LegMedia>,
}

/// Rings `phone` from `from` as a leg of `call`.
#[allow(clippy::too_many_arguments)]
pub async fn dial_staff(
    state: &AppState,
    tenant: TenantId,
    call: CallId,
    user: Uuid,
    phone: &str,
    from: &str,
    ring_secs: u32,
) -> Result<Leg, AppError> {
    let Some(plivo) = state.plivo.clone() else {
        return Err(AppError::new(
            ErrorCode::ProviderNotConfigured,
            "Plivo is not configured",
        ));
    };
    // A staff "mobile" is dialled by the platform like any other number.
    super::util::check_destination(&state.config.limits, phone, "the staff mobile")?;
    let id = CallId::new();
    sqlx::query("INSERT INTO call_legs (id, tenant_id, call_id, user_id, number) VALUES ($1, $2, $3, $4, $5)")
        .bind(id.0)
        .bind(tenant.0)
        .bind(call.0)
        .bind(user)
        .bind(phone)
        .execute(&state.db)
        .await?;
    let (plan, rx) = LegPlan::new(call, true);
    let slot = Arc::new(CallSlot::new(id, tenant, CallPlan::Leg(plan), 3600, false));
    state.calls.insert(slot.clone());
    let base = &state.config.public_base_url;
    let answer = format!("{base}/plivo/leg/answer/{id}");
    let ring = format!("{base}/plivo/leg/ring/{id}");
    let hangup = format!("{base}/plivo/leg/hangup/{id}");
    let placed = plivo
        .make_call(&MakeCall {
            from,
            to: phone,
            answer_url: &answer,
            answer_method: "POST",
            ring_url: &ring,
            ring_method: "POST",
            hangup_url: &hangup,
            hangup_method: "POST",
            time_limit: 3600,
            ring_timeout: ring_secs,
        })
        .await;
    match placed {
        Ok(resp) => {
            slot.set_request_uuid(&resp.request_uuid);
            tracing::info!(%call, leg = %id, to = %mask_phone(phone), "staff mobile rung");
            Ok(Leg { id, rx })
        }
        Err(e) => {
            state.calls.remove(id);
            let _ = sqlx::query(
                "UPDATE call_legs SET status = 'failed', ended_at = now() WHERE id = $1",
            )
            .bind(id.0)
            .execute(&state.db)
            .await;
            tracing::error!(%call, error = %e, "could not ring the staff mobile");
            super::util::note_call_error(&state.db, call, &e.to_string()).await;
            Err(AppError::new(
                ErrorCode::ProviderError,
                "could not ring the staff member's phone",
            ))
        }
    }
}

/// Hangs up (or cancels, while it rings) any call or leg, and forgets it.
pub async fn hangup_any(state: &AppState, id: CallId, forget: bool) {
    let Some(slot) = state.calls.get(id) else {
        return;
    };
    if let Some(plivo) = &state.plivo {
        let result = match (slot.plivo_uuid(), slot.request_uuid()) {
            (Some(uuid), _) => plivo.hangup(&uuid).await,
            (None, Some(req)) => plivo.cancel_request(&req).await,
            _ => Ok(()),
        };
        if let Err(e) = result {
            tracing::warn!(call = %id, error = %e, "hangup failed");
        }
    }
    if forget {
        state.calls.remove(id);
    }
}

/// One side's speech, cut at pauses, for the transcript.
#[derive(Default)]
pub struct Track {
    /// `(start ms after connect, μ-law)`.
    pub segments: Vec<(u64, Vec<u8>)>,
    current: Option<Segment>,
    /// Bytes kept in `segments`.
    kept: usize,
}

struct Segment {
    start_ms: u64,
    audio: Vec<u8>,
    last_loud: Instant,
    loud_frames: u32,
}

/// Pause that ends a segment.
const SEGMENT_PAUSE: Duration = Duration::from_millis(900);
/// Longest segment (the batch STT takes at most 30 s).
const SEGMENT_MAX_BYTES: usize = 28 * 8000;
/// Shortest speech kept (10 frames = 0.2 s of voice).
const SEGMENT_MIN_LOUD: u32 = 10;
/// Most speech kept per side for the transcript (30 minutes, 14 MB), so a
/// very long call cannot exhaust memory; later speech is not transcribed.
const TRACK_MAX_BYTES: usize = 30 * 60 * 8000;

impl Track {
    fn push(&mut self, began: Instant, frame: &[u8]) {
        if self.kept >= TRACK_MAX_BYTES {
            return;
        }
        let loud = ivr::loud(frame);
        let now = Instant::now();
        match &mut self.current {
            None if loud => {
                self.current = Some(Segment {
                    start_ms: began.elapsed().as_millis() as u64,
                    audio: frame.to_vec(),
                    last_loud: now,
                    loud_frames: 1,
                });
            }
            None => {}
            Some(seg) => {
                seg.audio.extend_from_slice(frame);
                if loud {
                    seg.last_loud = now;
                    seg.loud_frames += 1;
                }
                if now.duration_since(seg.last_loud) > SEGMENT_PAUSE
                    || seg.audio.len() >= SEGMENT_MAX_BYTES
                {
                    self.flush();
                }
            }
        }
    }

    /// Ends the segment in progress.
    pub fn flush(&mut self) {
        if let Some(seg) = self.current.take() {
            if seg.loud_frames >= SEGMENT_MIN_LOUD {
                self.kept += seg.audio.len();
                self.segments.push((seg.start_ms, seg.audio));
            }
        }
    }
}

/// Who hung up first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ended {
    /// The customer.
    Customer,
    /// The staff member.
    Staff,
    /// The call reached the longest it may last (the organisation's
    /// balance or the platform's limit).
    TimeUp,
}

/// How audio flowed one way through the relay.
#[derive(Debug, Default, Clone, Copy, serde::Serialize)]
pub struct Flow {
    /// Frames received from this side.
    pub frames: u64,
    /// Frames that could not be passed on because the other side's socket
    /// was behind.
    pub dropped: u64,
    /// Pauses of more than 100 ms between frames (frames are 20 ms apart).
    pub gaps: u64,
    /// The longest pause between two frames, in ms.
    pub worst_gap_ms: u64,
    #[serde(skip)]
    last: Option<Instant>,
}

impl Flow {
    fn arrived(&mut self, now: Instant) {
        self.frames += 1;
        if let Some(prev) = self.last {
            let gap = now.duration_since(prev).as_millis() as u64;
            self.worst_gap_ms = self.worst_gap_ms.max(gap);
            if gap > 100 {
                self.gaps += 1;
            }
        }
        self.last = Some(now);
    }

    /// Share of the frames expected over `secs` that never arrived or were
    /// dropped, in percent.
    pub fn lost_percent(&self, secs: f64) -> f64 {
        let expected = secs * 50.0;
        if expected < 1.0 {
            return 0.0;
        }
        let passed = self.frames.saturating_sub(self.dropped) as f64;
        ((expected - passed) / expected * 100.0).clamp(0.0, 100.0)
    }
}

/// How the relay did on one call, both ways.
#[derive(Debug, Default, Clone, Copy, serde::Serialize)]
pub struct RelayStats {
    /// Seconds the two sides were connected.
    pub secs: f64,
    /// Customer → staff.
    pub to_staff: Flow,
    /// Staff → customer.
    pub to_customer: Flow,
}

impl RelayStats {
    /// Logs one line, counts it in the metrics and keeps it on the call.
    pub async fn record(&self, state: &AppState, call: CallId) {
        let (a, b) = (&self.to_staff, &self.to_customer);
        tracing::info!(
            %call,
            secs = format!("{:.0}", self.secs),
            to_staff_lost = format!("{:.1}%", a.lost_percent(self.secs)),
            to_staff_dropped = a.dropped,
            to_staff_gaps = a.gaps,
            to_staff_worst_gap_ms = a.worst_gap_ms,
            to_customer_lost = format!("{:.1}%", b.lost_percent(self.secs)),
            to_customer_dropped = b.dropped,
            to_customer_gaps = b.gaps,
            to_customer_worst_gap_ms = b.worst_gap_ms,
            "relay quality"
        );
        for (dir, f) in [("to_staff", a), ("to_customer", b)] {
            metrics::counter!("voice_relay_frames_total", "dir" => dir, "outcome" => "sent")
                .increment(f.frames.saturating_sub(f.dropped));
            metrics::counter!("voice_relay_frames_total", "dir" => dir, "outcome" => "dropped")
                .increment(f.dropped);
            metrics::counter!("voice_relay_gaps_total", "dir" => dir).increment(f.gaps);
        }
        let json = serde_json::json!({
            "secs": self.secs,
            "to_staff": { "lost_percent": a.lost_percent(self.secs), "dropped": a.dropped, "gaps": a.gaps, "worst_gap_ms": a.worst_gap_ms },
            "to_customer": { "lost_percent": b.lost_percent(self.secs), "dropped": b.dropped, "gaps": b.gaps, "worst_gap_ms": b.worst_gap_ms },
        });
        let _ = sqlx::query("UPDATE calls SET relay_stats = $2 WHERE id = $1")
            .bind(call.0)
            .bind(json)
            .execute(&state.db)
            .await;
    }
}

/// Relays audio both ways until one side hangs up or `limit` passes.
/// Frames are dropped, never queued, if a side's socket falls behind.
pub async fn relay(
    customer: &mut Media,
    staff: &mut Media,
    tracks: &mut Tracks,
    limit: Duration,
) -> (Ended, RelayStats) {
    let began = Instant::now();
    let mut stats = RelayStats::default();
    let time_up = tokio::time::sleep(limit);
    tokio::pin!(time_up);
    let ended = loop {
        tokio::select! {
            () = &mut time_up => break Ended::TimeUp,
            m = customer.rx.recv() => match m {
                None => break Ended::Customer,
                Some(MediaIn::Audio(frame)) => {
                    stats.to_staff.arrived(Instant::now());
                    tracks.customer.push(began, &frame);
                    tracks.ship();
                    if staff.tx.try_send(MediaOut::Play(frame)).is_err() {
                        stats.to_staff.dropped += 1;
                    }
                }
                Some(_) => {}
            },
            m = staff.rx.recv() => match m {
                None => break Ended::Staff,
                Some(MediaIn::Audio(frame)) => {
                    stats.to_customer.arrived(Instant::now());
                    tracks.staff.push(began, &frame);
                    tracks.ship();
                    if customer.tx.try_send(MediaOut::Play(frame)).is_err() {
                        stats.to_customer.dropped += 1;
                    }
                }
                Some(_) => {}
            },
        }
    };
    tracks.customer.flush();
    tracks.staff.flush();
    tracks.ship();
    stats.secs = began.elapsed().as_secs_f64();
    (ended, stats)
}

/// Says `text` to one side and waits until it has played.
pub async fn tell(
    state: &AppState,
    tenant: TenantId,
    language: &str,
    text: &str,
    media: &mut Media,
) {
    let mut tts = 0.0;
    ivr::say_and_wait(state, tenant, language, text, media, &mut tts).await;
    if tts > 0.0 {
        postcall::record_cost("tts", "tts_staff", tts);
    }
}

/// Both sides' speech on a staff call. Each side's speech is cut at pauses
/// and every piece is transcribed while the call goes on, so the call page
/// shows the conversation live; the same pieces were transcribed after the
/// call before, so this costs nothing extra.
#[derive(Default)]
pub struct Tracks {
    /// What the customer said.
    pub customer: Track,
    /// What the staff member said.
    pub staff: Track,
    live: Option<LiveTranscript>,
}

impl Tracks {
    /// Tracks that transcribe as they go.
    pub fn live(state: &AppState, call: CallId, connected: chrono::DateTime<chrono::Utc>) -> Self {
        Self {
            live: Some(LiveTranscript::start(state, call, connected)),
            ..Self::default()
        }
    }

    /// Hands any finished pieces of speech to the transcriber.
    fn ship(&mut self) {
        let Some(live) = &self.live else { return };
        for (role, track) in [("user", &mut self.customer), ("staff", &mut self.staff)] {
            for (start_ms, audio) in track.segments.drain(..) {
                let _ = live.tx.send(Clip {
                    start_ms,
                    role,
                    audio,
                });
            }
        }
    }
}

/// A piece of one side's speech.
struct Clip {
    start_ms: u64,
    role: &'static str,
    audio: Vec<u8>,
}

/// Transcribes pieces of speech as they arrive, four at a time, and stores
/// each as a call turn right away.
struct LiveTranscript {
    tx: mpsc::UnboundedSender<Clip>,
    /// `(turns stored, seconds of speech billed)` once every piece is done.
    worker: tokio::task::JoinHandle<(u32, f64)>,
}

impl LiveTranscript {
    fn start(state: &AppState, call: CallId, connected: chrono::DateTime<chrono::Utc>) -> Self {
        let (tx, mut rx) = mpsc::unbounded_channel::<Clip>();
        let real = state.config.provider_mode != common::config::ProviderMode::Fake;
        let config = state
            .config
            .sarvam
            .api_key
            .as_ref()
            .filter(|_| real)
            .map(|key| providers::sarvam::SarvamBatchSttConfig {
                url: state.config.sarvam.stt_rest_url.clone(),
                model: state.config.sarvam.stt_rest_model.clone(),
                api_key: key.expose().to_owned(),
                language: None,
                keyterms: Vec::new(),
            });
        let state = state.clone();
        let worker = tokio::spawn(async move {
            let mut config = config;
            if let Some(c) = config.as_mut() {
                c.keyterms = super::util::call_keyterms(&state, call).await;
            }
            let limit = Arc::new(tokio::sync::Semaphore::new(4));
            let mut jobs = tokio::task::JoinSet::new();
            while let Some(clip) = rx.recv().await {
                let Ok(permit) = limit.clone().acquire_owned().await else {
                    break;
                };
                let (state, config) = (state.clone(), config.clone());
                jobs.spawn(async move {
                    let out = transcribe_clip(&state, config.as_ref(), call, connected, clip).await;
                    drop(permit);
                    out
                });
            }
            let (mut turns, mut billed) = (0, 0.0);
            while let Some(done) = jobs.join_next().await {
                if let Ok((stored, secs)) = done {
                    billed += secs;
                    turns += u32::from(stored);
                }
            }
            (turns, billed)
        });
        Self { tx, worker }
    }
}

/// Order of a turn on the call page: when it was said (ms after connect),
/// so pieces that finish transcribing out of order still read in order.
fn turn_seq(start_ms: u64, role: &str) -> i32 {
    let at = i32::try_from(start_ms.min(1_000_000_000)).unwrap_or(1_000_000_000);
    at * 2 + i32::from(role == "staff")
}

/// Transcribes one piece and stores it. `(stored, seconds billed)`.
async fn transcribe_clip(
    state: &AppState,
    config: Option<&providers::sarvam::SarvamBatchSttConfig>,
    call: CallId,
    connected: chrono::DateTime<chrono::Utc>,
    clip: Clip,
) -> (bool, f64) {
    let secs = clip.audio.len() as f64 / f64::from(audio::SAMPLE_RATE);
    let (text, lang, billed) = match config {
        Some(c) => match providers::sarvam::transcribe_wav(
            &state.http,
            c,
            audio::wav::mulaw_wav(&clip.audio),
        )
        .await
        {
            Ok(r) => (r.transcript.trim().to_owned(), r.language_code, secs),
            Err(e) => {
                tracing::warn!(%call, error = %e, "staff call transcription failed");
                return (false, 0.0);
            }
        },
        // Fake mode: say how long the speech was.
        None => (format!("(speech, {secs:.1} s)"), None, 0.0),
    };
    if text.is_empty() {
        return (false, billed);
    }
    let started = connected + chrono::Duration::milliseconds(clip.start_ms as i64);
    let ended = started + chrono::Duration::milliseconds((clip.audio.len() / 8) as i64);
    let r = sqlx::query(
        "INSERT INTO call_turns (id, tenant_id, call_id, seq, role, text, language, interrupted, started_at, ended_at) \
         SELECT $1, tenant_id, id, $2, $3, $4, $5, false, $6, $7 FROM calls WHERE id = $8 \
         ON CONFLICT (call_id, seq) DO NOTHING",
    )
    .bind(Uuid::now_v7())
    .bind(turn_seq(clip.start_ms, clip.role))
    .bind(clip.role)
    .bind(&text)
    .bind(lang)
    .bind(started)
    .bind(ended)
    .bind(call.0)
    .execute(&state.db)
    .await;
    match r {
        Ok(_) => (true, billed),
        Err(e) => {
            tracing::warn!(%call, error = %e, "could not store a staff call turn");
            (false, billed)
        }
    }
}

/// Staff calls, after hang-up: waits for the last pieces of speech to be
/// transcribed, records the speech-to-text cost and writes the summary.
pub async fn transcribe_staff_call(
    state: &AppState,
    call: CallId,
    connected: chrono::DateTime<chrono::Utc>,
    tracks: Tracks,
) {
    postcall::postcall_started(state, call).await;
    staff_after_call(state, call, connected, tracks).await;
    postcall::postcall_done(state, call).await;
}

async fn staff_after_call(
    state: &AppState,
    call: CallId,
    connected: chrono::DateTime<chrono::Utc>,
    mut tracks: Tracks,
) {
    tracks.customer.flush();
    tracks.staff.flush();
    if tracks.live.is_none() {
        tracks.live = Some(LiveTranscript::start(state, call, connected));
    }
    tracks.ship();
    let Some(live) = tracks.live.take() else {
        return;
    };
    drop(live.tx);
    let (turns, billed) = live.worker.await.unwrap_or((0, 0.0));
    let cost = state.assets.pricing.stt_cost(billed);
    if cost > 0.0 {
        postcall::record_cost("stt", "stt_staff", cost);
        let _ = postcall::add_cost(state, call, "stt_staff", cost).await;
    }
    tracing::info!(%call, turns, billed_seconds = billed, "staff call transcribed");
    if turns > 0 {
        if let Err(e) = postcall::extract(state, call).await {
            tracing::warn!(%call, error = %e, "staff call summary failed");
        }
    }
}

/// A staff click-to-call in progress.
pub struct ClickCall {
    /// The call (its slot is the customer leg).
    pub slot: Arc<CallSlot>,
    /// The customer's stream once they answer.
    pub customer: oneshot::Receiver<LegMedia>,
    /// Staff member.
    pub user: Uuid,
    /// Their mobile.
    pub phone: String,
    /// Customer number.
    pub to: String,
    /// The organisation's number (caller ID on both legs).
    pub from: String,
    /// Seconds to ring the customer.
    pub ring_secs: u32,
}

/// Click-to-call: rings the staff member's mobile, then the customer, and
/// connects them. Runs until the call ends.
pub async fn click_session(state: AppState, c: ClickCall) {
    let slot = c.slot.clone();
    let call = slot.id;
    let tenant = slot.tenant;
    let user = c.user;
    let fail = |reason: &'static str| {
        let state = state.clone();
        let slot = slot.clone();
        async move {
            let _ = sqlx::query(
                "UPDATE calls SET status = CASE WHEN status IN ('queued', 'ringing') THEN 'failed' ELSE status END, \
                   end_reason = COALESCE(end_reason, $2), ended_at = COALESCE(ended_at, now()) WHERE id = $1",
            )
            .bind(call.0)
            .bind(reason)
            .execute(&state.db)
            .await;
            super::billing::charge_call(&state.db, call).await;
            state.calls.remove(call);
            state.desk.call_done(user, call, false);
            tracing::info!(%call, reason, "click-to-call did not connect");
            let _ = slot;
        }
    };
    state.desk.set_busy(
        user,
        super::desk::Busy::Ringing(call),
        Some(serde_json::json!({ "call_id": call, "state": "ringing_you", "to": c.to })),
    );
    slot.set_stage(super::registry::Stage::now("ringing_staff"));
    let leg = match dial_staff(&state, tenant, call, user, &c.phone, &c.from, 30).await {
        Ok(l) => l,
        Err(_) => return fail("staff_dial_failed").await,
    };
    let leg_id = leg.id;
    let (mut staff, guard) = match tokio::time::timeout(Duration::from_secs(45), leg.rx).await {
        Ok(Ok(m)) => m,
        _ => {
            hangup_any(&state, leg_id, true).await;
            return fail("staff_no_answer").await;
        }
    };
    // Staff on the line: tell them, ring the customer, hold sound meanwhile.
    state.desk.set_busy(
        user,
        super::desk::Busy::OnCall(call),
        Some(serde_json::json!({ "call_id": call, "state": "dialing_customer", "to": c.to })),
    );
    slot.set_stage(super::registry::Stage::now("dialing"));
    tell(&state, tenant, "en-IN", "Connecting your call.", &mut staff).await;
    let mut hold = Hold::start(&state, tenant, &staff).await;
    let dialed = super::calls::dial(&state, &slot, &c.to, Some(&c.from), c.ring_secs).await;
    if dialed.is_err() {
        hold.stop(&staff).await;
        tell(
            &state,
            tenant,
            "en-IN",
            "The call could not be placed.",
            &mut staff,
        )
        .await;
        hangup_any(&state, leg_id, true).await;
        drop(guard);
        return fail("dial_failed").await;
    }
    let wait = Duration::from_secs(u64::from(c.ring_secs) + 20);
    let answered = hold
        .wait(&mut staff, tokio::time::timeout(wait, c.customer))
        .await;
    let (mut customer, customer_guard) = match answered {
        Some(Ok(Ok(m))) => m,
        None => {
            // The staff member hung up while it rang.
            hangup_any(&state, call, false).await;
            state.calls.remove(leg_id);
            drop(guard);
            return fail("staff_hung_up").await;
        }
        Some(_) => {
            hold.stop(&staff).await;
            tell(
                &state,
                tenant,
                "en-IN",
                "The customer did not answer.",
                &mut staff,
            )
            .await;
            hangup_any(&state, call, false).await;
            hangup_any(&state, leg_id, true).await;
            drop(guard);
            return fail("no_answer").await;
        }
    };
    hold.stop(&staff).await;
    let connected = chrono::Utc::now();
    let _ = sqlx::query("UPDATE calls SET connected_at = now(), status = 'in_progress', answered_at = COALESCE(answered_at, now()) WHERE id = $1")
        .bind(call.0)
        .execute(&state.db)
        .await;
    state.desk.set_busy(
        user,
        super::desk::Busy::OnCall(call),
        Some(serde_json::json!({ "call_id": call, "state": "connected", "to": c.to })),
    );
    slot.set_stage(super::registry::Stage::now("talking"));
    let mut tracks = Tracks::live(&state, call, connected);
    let limit = Duration::from_secs(u64::from(slot.max_duration_secs));
    let (ended, stats) = relay(&mut customer, &mut staff, &mut tracks, limit).await;
    stats.record(&state, call).await;
    match ended {
        Ended::Customer => hangup_any(&state, leg_id, true).await,
        Ended::Staff => {
            super::calls::hangup_line(&state, &slot).await;
            state.calls.remove(leg_id);
        }
        Ended::TimeUp => {
            super::calls::hangup_line(&state, &slot).await;
            hangup_any(&state, leg_id, true).await;
        }
    }
    drop(guard);
    drop(customer_guard);
    super::inbound::finish(&state, &slot, "completed").await;
    state.desk.call_done(user, call, true);
    transcribe_staff_call(&state, call, connected, tracks).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ringback_has_tone_and_silence() {
        let r = ringback();
        assert_eq!(r.len(), 24_000);
        assert!(ivr::loud(&r[..160]));
        assert!(!ivr::loud(&r[16_000..16_160]));
    }

    #[test]
    fn turns_read_in_the_order_they_were_said() {
        let mut seqs = [
            turn_seq(4_200, "user"),
            turn_seq(900, "staff"),
            turn_seq(900, "user"),
            turn_seq(30_000, "staff"),
        ];
        seqs.sort_unstable();
        assert_eq!(
            seqs,
            [
                turn_seq(900, "user"),
                turn_seq(900, "staff"),
                turn_seq(4_200, "user"),
                turn_seq(30_000, "staff")
            ]
        );
        assert_ne!(turn_seq(900, "user"), turn_seq(900, "staff"));
        // A very long call never overflows.
        assert!(turn_seq(u64::MAX, "staff") > 0);
    }

    #[test]
    fn relay_flow_counts_gaps_and_losses() {
        let mut f = Flow::default();
        let t0 = Instant::now();
        for i in 0..50 {
            f.arrived(t0 + Duration::from_millis(i * 20));
        }
        // A 300 ms hole, then the rest of the second.
        f.arrived(t0 + Duration::from_millis(49 * 20 + 300));
        assert_eq!(f.frames, 51);
        assert_eq!(f.gaps, 1);
        assert_eq!(f.worst_gap_ms, 300);
        // 2 s expected 100 frames; 51 arrived, 1 dropped.
        f.dropped = 1;
        assert!((f.lost_percent(2.0) - 50.0).abs() < 0.01);
        assert_eq!(Flow::default().lost_percent(0.0), 0.0);
    }

    #[test]
    fn tracks_cut_speech_at_pauses() {
        let mut t = Track::default();
        let began = Instant::now();
        let loud = ringback().slice(0..160).to_vec();
        let quiet = vec![0xFF_u8; 160];
        for _ in 0..20 {
            t.push(began, &loud);
        }
        t.flush();
        t.push(began, &quiet);
        t.flush();
        assert_eq!(t.segments.len(), 1);
        assert_eq!(t.segments[0].1.len(), 3200);
        // Too short to be speech.
        for _ in 0..3 {
            t.push(began, &loud);
        }
        t.flush();
        assert_eq!(t.segments.len(), 1);
    }
}
