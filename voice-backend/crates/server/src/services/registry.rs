//! In-memory registry of calls that have been created but not finished.
//!
//! It carries what the webhooks and the media WebSocket need between
//! requests: the pipeline parameters, connections opened while ringing,
//! the Plivo CallUUID and the command channel of the running call.

use std::{
    sync::{Arc, Mutex},
    time::Instant,
};

use common::ids::{CallId, KbId, TenantId};
use dashmap::DashMap;
use pipeline::{CallCommand, CallParams, Prewarmed};
use tokio::sync::{mpsc, oneshot};

/// What a call does once its audio stream connects.
#[derive(Debug)]
pub enum CallPlan {
    /// The AI agent talks from the first moment (outbound calls).
    Ai(Box<CallParams>),
    /// A customer called one of the organisation's numbers: the number's
    /// route (IVR menu, agent, ...) decides what happens.
    Inbound(InboundPlan),
    /// A phone leg another session is waiting for (a staff member's
    /// mobile, or the customer in a staff click-to-call): its stream is
    /// handed over when it connects.
    Leg(LegPlan),
}

/// The stream of a connected leg, and a guard: the leg's socket stays open
/// until the receiver drops the guard.
pub type LegMedia = (super::ivr::Media, oneshot::Sender<()>);

/// Where a leg's stream goes when it connects.
pub struct LegPlan {
    /// Taken by the first stream.
    pub handoff: Mutex<Option<oneshot::Sender<LegMedia>>>,
    /// The call this leg belongs to (itself for a click-to-call customer).
    pub parent: CallId,
    /// `true` for a staff member's mobile.
    pub staff: bool,
}

impl std::fmt::Debug for LegPlan {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LegPlan")
            .field("parent", &self.parent)
            .field("staff", &self.staff)
            .finish_non_exhaustive()
    }
}

impl LegPlan {
    /// A leg of `parent`, and the receiver its stream arrives on.
    pub fn new(parent: CallId, staff: bool) -> (Self, oneshot::Receiver<LegMedia>) {
        let (tx, rx) = oneshot::channel();
        (
            Self {
                handoff: Mutex::new(Some(tx)),
                parent,
                staff,
            },
            rx,
        )
    }
}

/// What a live call is doing, for the live board.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct Stage {
    /// `dialing`, `ringing`, `menu`, `queue`, `offered`, `ringing_staff`,
    /// `talking`, `ai`, `message`, `voicemail`.
    pub name: &'static str,
    /// The staff member involved (offered to, ringing, talking).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_id: Option<uuid::Uuid>,
    /// Their name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_name: Option<String>,
    /// When the stage ends (offers), Unix ms.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub until_ms: Option<i64>,
    /// When the stage began, Unix ms.
    pub since_ms: i64,
}

impl Stage {
    /// A stage starting now.
    pub fn now(name: &'static str) -> Self {
        Self {
            name,
            since_ms: chrono::Utc::now().timestamp_millis(),
            ..Default::default()
        }
    }

    /// With the staff member involved.
    pub fn with_user(mut self, id: uuid::Uuid, name: &str) -> Self {
        self.user_id = Some(id);
        self.user_name = Some(name.to_owned());
        self
    }
}

/// An inbound call before it is routed.
#[derive(Debug, Clone)]
pub struct InboundPlan {
    /// The organisation's number that was called.
    pub business_number: String,
    /// The caller's number.
    pub caller: String,
    /// What the number does.
    pub route: super::ivr::Action,
}

/// One call in flight.
#[derive(Debug)]
pub struct CallSlot {
    /// Call ID.
    pub id: CallId,
    /// Tenant.
    pub tenant: TenantId,
    /// Knowledge base bound to this call (AI calls).
    pub kb_id: Option<KbId>,
    /// What runs on the call's audio stream.
    pub plan: CallPlan,
    /// The AI agent may check and book appointments.
    pub booking: bool,
    /// Max duration in seconds (for Plivo time limits).
    pub max_duration_secs: u32,
    /// Simulator call (no Plivo leg).
    pub simulated: bool,
    /// When the slot was created (stale-slot sweeping).
    pub created: Instant,
    /// Plivo CallUUID once known.
    pub plivo_uuid: Mutex<Option<String>>,
    /// Plivo request UUID from placing the call; cancels it while it rings.
    pub request_uuid: Mutex<Option<String>>,
    /// Connections opened during ringing, taken by the media stream.
    pub prewarmed: tokio::sync::Mutex<Option<Prewarmed>>,
    /// Commands to the running call.
    pub commands: Mutex<Option<mpsc::Sender<CallCommand>>>,
    /// `true` once a media stream has attached.
    pub streaming: std::sync::atomic::AtomicBool,
    /// What the call is doing now (live board).
    pub stage: Mutex<Stage>,
}

impl CallSlot {
    /// A new slot with nothing attached yet.
    pub fn new(
        id: CallId,
        tenant: TenantId,
        plan: CallPlan,
        max_duration_secs: u32,
        simulated: bool,
    ) -> Self {
        Self {
            id,
            tenant,
            kb_id: None,
            plan,
            booking: false,
            max_duration_secs,
            simulated,
            created: Instant::now(),
            plivo_uuid: Mutex::new(None),
            request_uuid: Mutex::new(None),
            prewarmed: tokio::sync::Mutex::new(None),
            commands: Mutex::new(None),
            streaming: std::sync::atomic::AtomicBool::new(false),
            stage: Mutex::new(Stage::now("dialing")),
        }
    }

    /// Sets what the call is doing now.
    pub fn set_stage(&self, stage: Stage) {
        *self
            .stage
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = stage;
    }

    /// What the call is doing now.
    pub fn stage(&self) -> Stage {
        self.stage
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// `true` for a staff mobile leg (not a call of its own).
    pub fn is_staff_leg(&self) -> bool {
        matches!(&self.plan, CallPlan::Leg(l) if l.staff)
    }

    /// Plivo CallUUID, if known.
    pub fn plivo_uuid(&self) -> Option<String> {
        self.plivo_uuid
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Plivo request UUID, once the call is placed.
    pub fn request_uuid(&self) -> Option<String> {
        self.request_uuid
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Records the Plivo request UUID.
    pub fn set_request_uuid(&self, uuid: &str) {
        *self
            .request_uuid
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(uuid.to_owned());
    }

    /// Records the Plivo CallUUID.
    pub fn set_plivo_uuid(&self, uuid: &str) {
        *self
            .plivo_uuid
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(uuid.to_owned());
    }

    /// Sends a command to the running call; `false` if it is not running.
    pub fn command(&self, cmd: CallCommand) -> bool {
        let guard = self
            .commands
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.as_ref().is_some_and(|tx| tx.try_send(cmd).is_ok())
    }
}

/// All calls in flight.
#[derive(Debug, Default)]
pub struct CallRegistry {
    calls: DashMap<CallId, Arc<CallSlot>>,
}

impl CallRegistry {
    /// Adds a call.
    pub fn insert(&self, slot: Arc<CallSlot>) {
        self.calls.insert(slot.id, slot);
    }

    /// Looks up a call.
    pub fn get(&self, id: CallId) -> Option<Arc<CallSlot>> {
        self.calls.get(&id).map(|e| Arc::clone(e.value()))
    }

    /// Removes a call.
    pub fn remove(&self, id: CallId) -> Option<Arc<CallSlot>> {
        self.calls.remove(&id).map(|(_, v)| v)
    }

    /// Every call in flight of one organisation (staff legs included).
    pub fn of(&self, tenant: TenantId) -> Vec<Arc<CallSlot>> {
        self.calls
            .iter()
            .filter(|e| e.value().tenant == tenant)
            .map(|e| Arc::clone(e.value()))
            .collect()
    }

    /// Number of calls in flight.
    pub fn len(&self) -> usize {
        self.calls.len()
    }

    /// Calls in flight for one organisation.
    pub fn count_for(&self, tenant: TenantId) -> usize {
        self.calls
            .iter()
            .filter(|e| e.value().tenant == tenant)
            .count()
    }

    /// `true` when no calls are in flight.
    pub fn is_empty(&self) -> bool {
        self.calls.is_empty()
    }

    /// Drops slots that never streamed and are older than `max_age`
    /// (calls that were never answered and whose hangup webhook was lost).
    pub fn sweep(&self, max_age: std::time::Duration) -> usize {
        let before = self.calls.len();
        self.calls.retain(|_, slot| {
            slot.streaming.load(std::sync::atomic::Ordering::Relaxed)
                || slot.created.elapsed() < max_age
        });
        before - self.calls.len()
    }
}
