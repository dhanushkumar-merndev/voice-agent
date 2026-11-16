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

/// Money set aside from an organisation's balance for a call in progress.
#[derive(Debug)]
struct Hold {
    tenant: TenantId,
    paise: i64,
    since: Instant,
}

/// Frees a call's hold when dropped, unless the call got going
/// ([`HoldGuard::keep`]). Covers every early return between the money
/// check and the call being registered.
#[derive(Debug)]
pub struct HoldGuard<'a> {
    calls: &'a CallRegistry,
    call: CallId,
    keep: bool,
}

impl HoldGuard<'_> {
    /// The call is registered: its hold now lives as long as its slot.
    pub fn keep(mut self) {
        self.keep = true;
    }
}

impl Drop for HoldGuard<'_> {
    fn drop(&mut self) {
        if !self.keep {
            self.calls.release_hold(self.call);
        }
    }
}

/// All calls in flight.
#[derive(Debug, Default)]
pub struct CallRegistry {
    calls: DashMap<CallId, Arc<CallSlot>>,
    /// What each live call may still cost, so calls running together do
    /// not each count on the same balance.
    holds: Mutex<std::collections::HashMap<CallId, Hold>>,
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

    /// Removes a call and frees the money held for it.
    pub fn remove(&self, id: CallId) -> Option<Arc<CallSlot>> {
        self.release_hold(id);
        self.calls.remove(&id).map(|(_, v)| v)
    }

    fn holds(&self) -> std::sync::MutexGuard<'_, std::collections::HashMap<CallId, Hold>> {
        self.holds
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Sets money aside for `call` in one step with the decision to allow
    /// it: `decide` is given what the organisation's other live calls hold
    /// and returns the paise to hold for this one, or why it may not run.
    /// A call's earlier hold is replaced (an inbound call changes kind as
    /// it moves from the menu to an agent or staff).
    pub fn reserve<E>(
        &self,
        tenant: TenantId,
        call: CallId,
        decide: impl FnOnce(i64) -> Result<i64, E>,
    ) -> Result<(), E> {
        let mut holds = self.holds();
        let others: i64 = holds
            .iter()
            .filter(|(id, h)| h.tenant == tenant && **id != call)
            .map(|(_, h)| h.paise)
            .sum();
        let paise = decide(others)?;
        if paise > 0 {
            holds.insert(
                call,
                Hold {
                    tenant,
                    paise,
                    since: Instant::now(),
                },
            );
        } else {
            holds.remove(&call);
        }
        Ok(())
    }

    /// Frees the money held for a call.
    pub fn release_hold(&self, call: CallId) {
        self.holds().remove(&call);
    }

    /// Money held for an organisation's live calls, in paise.
    pub fn held(&self, tenant: TenantId) -> i64 {
        self.holds()
            .values()
            .filter(|h| h.tenant == tenant)
            .map(|h| h.paise)
            .sum()
    }

    /// Frees `call`'s hold when the returned guard is dropped without
    /// [`HoldGuard::keep`].
    pub fn hold_guard(&self, call: CallId) -> HoldGuard<'_> {
        HoldGuard {
            calls: self,
            call,
            keep: false,
        }
    }

    /// Every call in flight of one organisation (staff legs included).
    pub fn of(&self, tenant: TenantId) -> Vec<Arc<CallSlot>> {
        self.calls
            .iter()
            .filter(|e| e.value().tenant == tenant)
            .map(|e| Arc::clone(e.value()))
            .collect()
    }

    /// Every live call as (organisation, stage, is a staff mobile leg),
    /// for the metrics page.
    pub fn stages(&self) -> Vec<(TenantId, &'static str, bool)> {
        self.calls
            .iter()
            .map(|e| {
                let slot = e.value();
                let name = slot.stage().name;
                (
                    slot.tenant,
                    if name.is_empty() { "starting" } else { name },
                    slot.is_staff_leg(),
                )
            })
            .collect()
    }

    /// Money held for live calls, in paise, by organisation.
    pub fn held_by_tenant(&self) -> std::collections::HashMap<TenantId, i64> {
        let mut out = std::collections::HashMap::new();
        for h in self.holds().values() {
            *out.entry(h.tenant).or_insert(0) += h.paise;
        }
        out
    }

    /// Number of calls in flight.
    pub fn len(&self) -> usize {
        self.calls.len()
    }

    /// Calls in flight for one organisation. A staff member's mobile leg
    /// is part of its call, not a call of its own.
    pub fn count_for(&self, tenant: TenantId) -> usize {
        self.calls
            .iter()
            .filter(|e| e.value().tenant == tenant && !e.value().is_staff_leg())
            .count()
    }

    /// Calls in flight on the whole platform (a staff member's mobile leg
    /// is part of its call).
    pub fn count_calls(&self) -> usize {
        self.calls
            .iter()
            .filter(|e| !e.value().is_staff_leg())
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
        // A hold whose call never got a slot (or lost it) is not kept.
        self.holds()
            .retain(|id, h| self.calls.contains_key(id) || h.since.elapsed() < max_age);
        before - self.calls.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tenant() -> TenantId {
        TenantId(uuid::Uuid::now_v7())
    }

    #[test]
    fn holds_are_counted_replaced_and_freed() {
        let reg = CallRegistry::default();
        let (acme, beta) = (tenant(), tenant());
        let (a, b) = (CallId::new(), CallId::new());
        let ok = |paise: i64| move |_held: i64| Ok::<i64, ()>(paise);
        reg.reserve(acme, a, ok(700)).unwrap();
        reg.reserve(beta, CallId::new(), ok(900)).unwrap();
        // The second call sees the first one's hold, not another organisation's.
        reg.reserve(acme, b, |held| {
            assert_eq!(held, 700);
            Ok::<i64, ()>(300)
        })
        .unwrap();
        assert_eq!(reg.held(acme), 1000);
        // Asking again for a call replaces its hold and does not count it.
        reg.reserve(acme, a, |held| {
            assert_eq!(held, 300);
            Ok::<i64, ()>(100)
        })
        .unwrap();
        assert_eq!(reg.held(acme), 400);
        // A refusal leaves the earlier hold alone.
        assert!(reg.reserve(acme, a, |_| Err::<i64, ()>(())).is_err());
        assert_eq!(reg.held(acme), 400);
        reg.remove(b);
        assert_eq!(reg.held(acme), 100);
        assert_eq!(reg.held(beta), 900);
    }

    #[test]
    fn a_guard_frees_the_hold_unless_kept() {
        let reg = CallRegistry::default();
        let t = tenant();
        let (dropped, kept) = (CallId::new(), CallId::new());
        reg.reserve(t, dropped, |_| Ok::<i64, ()>(500)).unwrap();
        reg.reserve(t, kept, |_| Ok::<i64, ()>(200)).unwrap();
        drop(reg.hold_guard(dropped));
        reg.hold_guard(kept).keep();
        assert_eq!(reg.held(t), 200);
        // Holds with no call behind them do not outlive the sweep.
        assert_eq!(reg.sweep(std::time::Duration::ZERO), 0);
        assert_eq!(reg.held(t), 0);
    }

    #[test]
    fn a_staff_leg_is_not_a_call_of_its_own() {
        let reg = CallRegistry::default();
        let t = tenant();
        let call = CallId::new();
        let (customer, _rx) = LegPlan::new(call, false);
        reg.insert(Arc::new(CallSlot::new(
            call,
            t,
            CallPlan::Leg(customer),
            60,
            false,
        )));
        let (leg, _rx) = LegPlan::new(call, true);
        reg.insert(Arc::new(CallSlot::new(
            CallId::new(),
            t,
            CallPlan::Leg(leg),
            60,
            false,
        )));
        assert_eq!(reg.count_for(t), 1);
        assert_eq!(reg.of(t).len(), 2);
    }
}
