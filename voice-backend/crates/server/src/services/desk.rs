//! Staff presence and screen offers ("desk").
//!
//! Each staff member's open screens (dashboard tabs, the Android app) hold a
//! WebSocket. While at least one screen is Online and the person is not on
//! a call, waiting calls are offered to them; they press Accept within the
//! team's offer time or the call moves on. All state is in memory (one
//! server instance); calls-today counts are rebuilt from the database.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use common::ids::{CallId, TenantId};
use dashmap::DashMap;
use serde_json::{json, Value};
use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;

/// What a staff member is doing besides being Online.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Busy {
    /// A call is on their screen.
    Offered(CallId),
    /// Their mobile is ringing for a call.
    Ringing(CallId),
    /// On a call.
    OnCall(CallId),
}

impl Busy {
    fn label(self) -> &'static str {
        match self {
            Busy::Offered(_) => "offered",
            Busy::Ringing(_) => "ringing",
            Busy::OnCall(_) => "on_call",
        }
    }

    fn call(self) -> CallId {
        match self {
            Busy::Offered(c) | Busy::Ringing(c) | Busy::OnCall(c) => c,
        }
    }
}

/// A screen's answer to an offer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reply {
    /// Pressed Accept.
    Accept,
    /// Pressed Decline.
    Decline,
}

struct Inner {
    screens: Vec<(u64, mpsc::Sender<String>)>,
    online: bool,
    busy: Option<Busy>,
    calls_today: u32,
    day: chrono::NaiveDate,
    last_end: Option<Instant>,
    offers: HashMap<Uuid, oneshot::Sender<Reply>>,
}

/// Presence totals across all organisations.
#[derive(Debug, Default, Clone, Copy, serde::Serialize)]
pub struct DeskCounts {
    /// People with at least one screen open.
    pub connected: usize,
    /// Open screens (web tabs and phones).
    pub screens: usize,
    /// People Online for calls.
    pub online: usize,
    /// People offered, ringing or on a call.
    pub busy: usize,
}

/// One staff member.
pub struct Staff {
    /// User ID.
    pub user: Uuid,
    /// Organisation.
    pub tenant: TenantId,
    /// Display name.
    pub name: String,
    inner: Mutex<Inner>,
}

fn today() -> chrono::NaiveDate {
    chrono::Utc::now()
        .with_timezone(&chrono_tz::Asia::Kolkata)
        .date_naive()
}

impl Staff {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn send_all(inner: &Inner, msg: &Value) {
        let text = msg.to_string();
        for (_, tx) in &inner.screens {
            let _ = tx.try_send(text.clone());
        }
    }

    fn state_json(&self, inner: &Inner) -> Value {
        json!({
            "type": "state",
            "online": inner.online,
            "busy": inner.busy.map(Busy::label),
            "call_id": inner.busy.map(|b| b.call()),
            "calls_today": inner.calls_today,
            "screens": inner.screens.len(),
        })
    }

    /// Tells every screen of this person `msg`.
    pub fn notify(&self, msg: &Value) {
        Self::send_all(&self.lock(), msg);
    }

    fn rollover(inner: &mut Inner) {
        let d = today();
        if inner.day != d {
            inner.day = d;
            inner.calls_today = 0;
        }
    }
}

/// Someone a call can be offered to.
#[derive(Debug, Clone)]
pub struct Candidate {
    /// User ID.
    pub user: Uuid,
    /// Display name.
    pub name: String,
    /// Calls connected today.
    pub calls_today: u32,
    /// Seconds since their last call ended (`u64::MAX` = none today).
    pub idle_secs: u64,
}

/// Orders candidates: fewest calls today first, then the longest idle.
pub fn order_candidates(mut c: Vec<Candidate>) -> Vec<Candidate> {
    c.sort_by(|a, b| {
        a.calls_today
            .cmp(&b.calls_today)
            .then(b.idle_secs.cmp(&a.idle_secs))
    });
    c
}

/// All staff presence.
pub struct Desk {
    staff: DashMap<Uuid, Arc<Staff>>,
    tickets: moka::sync::Cache<String, (Uuid, TenantId, String)>,
    next_screen: std::sync::atomic::AtomicU64,
}

impl Default for Desk {
    fn default() -> Self {
        Self {
            staff: DashMap::new(),
            tickets: moka::sync::Cache::builder()
                .time_to_live(Duration::from_secs(60))
                .max_capacity(10_000)
                .build(),
            next_screen: std::sync::atomic::AtomicU64::new(1),
        }
    }
}

impl std::fmt::Debug for Desk {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Desk")
            .field("staff", &self.staff.len())
            .finish()
    }
}

impl Desk {
    /// A one-time ticket (60 s) for opening a desk WebSocket.
    pub fn ticket(&self, user: Uuid, tenant: TenantId, name: &str) -> String {
        let t = super::auth::new_secret("dt_");
        self.tickets
            .insert(t.clone(), (user, tenant, name.to_owned()));
        t
    }

    /// Uses up a ticket.
    pub fn redeem(&self, ticket: &str) -> Option<(Uuid, TenantId, String)> {
        // One step, so two sockets racing on a ticket cannot both win.
        self.tickets.remove(ticket)
    }

    /// The person's state, created on first use with today's call count.
    pub fn staff(&self, user: Uuid, tenant: TenantId, name: &str, calls_today: u32) -> Arc<Staff> {
        let fresh = || {
            Arc::new(Staff {
                user,
                tenant,
                name: name.to_owned(),
                inner: Mutex::new(Inner {
                    screens: Vec::new(),
                    online: false,
                    busy: None,
                    calls_today,
                    day: today(),
                    last_end: None,
                    offers: HashMap::new(),
                }),
            })
        };
        let mut entry = self.staff.entry(user).or_insert_with(fresh);
        // The platform owner may work in another organisation, and a name
        // may change: start again when nothing is attached to the old state.
        if entry.tenant != tenant || entry.name != name {
            let idle = {
                let inner = entry.lock();
                inner.screens.is_empty() && inner.busy.is_none()
            };
            if idle {
                *entry = fresh();
            }
        }
        entry.clone()
    }

    /// Staff with a screen open, Online, and busy with a call; plus open
    /// screens (web tabs and phones), by organisation, for the metrics page.
    pub fn counts(&self) -> HashMap<TenantId, DeskCounts> {
        let mut out: HashMap<TenantId, DeskCounts> = HashMap::new();
        for e in &self.staff {
            let inner = e.value().lock();
            let c = out.entry(e.value().tenant).or_default();
            if !inner.screens.is_empty() {
                c.connected += 1;
                c.screens += inner.screens.len();
            }
            if inner.online {
                c.online += 1;
            }
            if inner.busy.is_some() {
                c.busy += 1;
            }
        }
        out
    }

    /// Looks up a person.
    pub fn get(&self, user: Uuid) -> Option<Arc<Staff>> {
        self.staff.get(&user).map(|s| s.clone())
    }

    /// A screen connected; returns its ID and the messages to send it.
    pub fn connect(&self, staff: &Arc<Staff>) -> (u64, mpsc::Receiver<String>) {
        let id = self
            .next_screen
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let (tx, rx) = mpsc::channel(64);
        let mut inner = staff.lock();
        inner.screens.push((id, tx));
        Staff::rollover(&mut inner);
        let state = staff.state_json(&inner);
        Staff::send_all(&inner, &state);
        (id, rx)
    }

    /// A screen went away; with no screens left the person is Offline and
    /// any offer on screen is declined.
    pub fn disconnect(&self, staff: &Arc<Staff>, screen: u64) {
        let mut inner = staff.lock();
        inner.screens.retain(|(id, _)| *id != screen);
        if inner.screens.is_empty() {
            inner.online = false;
            for (_, tx) in inner.offers.drain() {
                let _ = tx.send(Reply::Decline);
            }
        }
        let state = staff.state_json(&inner);
        Staff::send_all(&inner, &state);
    }

    /// Online or Offline from a screen.
    pub fn set_online(&self, staff: &Arc<Staff>, online: bool) {
        let mut inner = staff.lock();
        inner.online = online && !inner.screens.is_empty();
        if !inner.online {
            for (_, tx) in inner.offers.drain() {
                let _ = tx.send(Reply::Decline);
            }
        }
        let state = staff.state_json(&inner);
        Staff::send_all(&inner, &state);
    }

    /// Online, idle members of `members`, best first.
    pub fn available(&self, members: &[Uuid]) -> Vec<Candidate> {
        let list = members
            .iter()
            .filter_map(|u| self.get(*u))
            .filter_map(|s| {
                let mut inner = s.lock();
                Staff::rollover(&mut inner);
                (inner.online && inner.busy.is_none()).then(|| Candidate {
                    user: s.user,
                    name: s.name.clone(),
                    calls_today: inner.calls_today,
                    idle_secs: inner.last_end.map_or(u64::MAX, |t| t.elapsed().as_secs()),
                })
            })
            .collect();
        order_candidates(list)
    }

    /// Whether the person is free for a call (direct ring: no screen
    /// needed, just not busy).
    pub fn is_free(&self, user: Uuid) -> bool {
        self.get(user).is_none_or(|s| s.lock().busy.is_none())
    }

    /// Calls today known in memory (direct ring ordering).
    pub fn calls_today(&self, user: Uuid) -> Option<u32> {
        self.get(user).map(|s| s.lock().calls_today)
    }

    /// Shows a call on the person's screens. `None` if they are no longer
    /// free. The receiver gets their answer.
    pub fn offer(
        &self,
        user: Uuid,
        call: CallId,
        offer: Uuid,
        details: &Value,
        secs: u32,
    ) -> Option<oneshot::Receiver<Reply>> {
        let staff = self.get(user)?;
        let mut inner = staff.lock();
        if !inner.online || inner.busy.is_some() {
            return None;
        }
        let (tx, rx) = oneshot::channel();
        inner.offers.insert(offer, tx);
        inner.busy = Some(Busy::Offered(call));
        let mut msg = details.clone();
        msg["type"] = json!("offer");
        msg["offer_id"] = json!(offer);
        msg["call_id"] = json!(call);
        msg["expires_ms"] = json!(chrono::Utc::now().timestamp_millis() + i64::from(secs) * 1000);
        msg["secs"] = json!(secs);
        Staff::send_all(&inner, &msg);
        Some(rx)
    }

    /// Takes an offer off the person's screens.
    pub fn close_offer(&self, user: Uuid, offer: Uuid, reason: &str) {
        let Some(staff) = self.get(user) else { return };
        let mut inner = staff.lock();
        inner.offers.remove(&offer);
        if matches!(inner.busy, Some(Busy::Offered(_))) {
            inner.busy = None;
        }
        Staff::send_all(
            &inner,
            &json!({ "type": "offer_closed", "offer_id": offer, "reason": reason }),
        );
    }

    /// A screen pressed Accept or Decline.
    pub fn reply(&self, staff: &Arc<Staff>, offer: Uuid, reply: Reply) {
        if let Some(tx) = staff.lock().offers.remove(&offer) {
            let _ = tx.send(reply);
        }
    }

    /// Marks the person busy with a call and tells their screens. `false`
    /// (and nothing changes) if another call already has them, so two
    /// calls can never hold, ring or free the same person.
    pub fn set_busy(&self, user: Uuid, busy: Busy, call_state: Option<Value>) -> bool {
        let Some(staff) = self.get(user) else {
            return false;
        };
        let mut inner = staff.lock();
        if inner.busy.is_some_and(|b| b.call() != busy.call()) {
            return false;
        }
        inner.busy = Some(busy);
        if let Some(mut msg) = call_state {
            msg["type"] = json!("call_state");
            Staff::send_all(&inner, &msg);
        }
        let state = staff.state_json(&inner);
        Staff::send_all(&inner, &state);
        true
    }

    /// Frees the person if `call` is what holds them (their phone was not
    /// answered, the dial failed) and tells their screens.
    pub fn release(&self, user: Uuid, call: CallId, call_state: Option<Value>) {
        let Some(staff) = self.get(user) else { return };
        let mut inner = staff.lock();
        if inner.busy.is_some_and(|b| b.call() != call) {
            return;
        }
        inner.busy = None;
        if let Some(mut msg) = call_state {
            msg["type"] = json!("call_state");
            Staff::send_all(&inner, &msg);
        }
        let state = staff.state_json(&inner);
        Staff::send_all(&inner, &state);
    }

    /// Frees anyone still marked busy with a call that no longer exists
    /// (its session ended without saying so, e.g. after a panic), so they
    /// keep getting calls. Returns how many were freed.
    pub fn release_stale(&self, live: impl Fn(CallId) -> bool) -> usize {
        let mut freed = 0;
        for s in &self.staff {
            let mut inner = s.lock();
            if inner.busy.is_some_and(|b| !live(b.call())) {
                inner.busy = None;
                inner.offers.clear();
                freed += 1;
                let state = s.state_json(&inner);
                Staff::send_all(&inner, &state);
            }
        }
        freed
    }

    /// A call the person talked on ended.
    pub fn call_done(&self, user: Uuid, call: CallId, connected: bool) {
        let Some(staff) = self.get(user) else { return };
        let mut inner = staff.lock();
        Staff::rollover(&mut inner);
        if connected {
            inner.calls_today += 1;
            inner.last_end = Some(Instant::now());
        }
        if inner.busy.is_some_and(|b| b.call() == call) {
            inner.busy = None;
        }
        Staff::send_all(
            &inner,
            &json!({ "type": "call_state", "call_id": call, "state": "ended" }),
        );
        let state = staff.state_json(&inner);
        Staff::send_all(&inner, &state);
    }

    /// Everyone of an organisation with a screen open or busy, for the
    /// live board.
    pub fn snapshot(&self, tenant: TenantId) -> Vec<Value> {
        let mut out: Vec<Value> = self
            .staff
            .iter()
            .filter(|s| s.tenant == tenant)
            .filter_map(|s| {
                let inner = s.lock();
                if inner.screens.is_empty() && inner.busy.is_none() {
                    return None;
                }
                Some(json!({
                    "user_id": s.user,
                    "name": s.name,
                    "online": inner.online,
                    "busy": inner.busy.map(Busy::label),
                    "call_id": inner.busy.map(|b| b.call()),
                    "calls_today": inner.calls_today,
                    "idle_secs": inner.last_end.map(|t| t.elapsed().as_secs()),
                }))
            })
            .collect();
        out.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(name: &str, calls: u32, idle: u64) -> Candidate {
        Candidate {
            user: Uuid::now_v7(),
            name: name.into(),
            calls_today: calls,
            idle_secs: idle,
        }
    }

    #[test]
    fn fewest_calls_then_longest_idle() {
        let order = order_candidates(vec![
            c("a", 3, 10),
            c("b", 1, 5),
            c("c", 1, 50),
            c("d", 0, 1),
        ]);
        let names: Vec<_> = order.iter().map(|x| x.name.as_str()).collect();
        assert_eq!(names, ["d", "c", "b", "a"]);
    }

    #[tokio::test]
    async fn offers_go_to_online_idle_staff() {
        let desk = Desk::default();
        let a = desk.staff(Uuid::now_v7(), TenantId(Uuid::now_v7()), "A", 0);
        assert!(desk.available(&[a.user]).is_empty(), "no screen yet");
        let (screen, mut rx) = desk.connect(&a);
        assert!(rx.recv().await.unwrap().contains("\"state\""));
        desk.set_online(&a, true);
        assert_eq!(desk.available(&[a.user]).len(), 1);
        let call = CallId::new();
        let offer = Uuid::now_v7();
        let reply = desk.offer(a.user, call, offer, &json!({}), 5).unwrap();
        assert!(desk.available(&[a.user]).is_empty(), "busy while offered");
        assert!(desk
            .offer(a.user, call, Uuid::now_v7(), &json!({}), 5)
            .is_none());
        desk.reply(&a, offer, Reply::Accept);
        assert_eq!(reply.await.unwrap(), Reply::Accept);
        desk.call_done(a.user, call, true);
        assert_eq!(desk.calls_today(a.user), Some(1));
        desk.disconnect(&a, screen);
        assert!(
            desk.available(&[a.user]).is_empty(),
            "offline without screens"
        );
    }

    #[test]
    fn one_call_holds_a_person_at_a_time() {
        let desk = Desk::default();
        let tenant = TenantId(Uuid::now_v7());
        let a = desk.staff(Uuid::now_v7(), tenant, "A", 0);
        let (first, second) = (CallId::new(), CallId::new());
        assert!(desk.set_busy(a.user, Busy::Ringing(first), None));
        assert!(
            !desk.set_busy(a.user, Busy::Ringing(second), None),
            "a second call cannot take them"
        );
        // The second call giving up must not free them for the first.
        desk.release(a.user, second, None);
        assert!(!desk.is_free(a.user));
        assert!(
            desk.set_busy(a.user, Busy::OnCall(first), None),
            "the same call moves on"
        );
        desk.release(a.user, first, None);
        assert!(desk.is_free(a.user));
        assert!(!desk.set_busy(Uuid::now_v7(), Busy::Ringing(first), None));
    }

    #[test]
    fn stale_busy_is_released_and_tickets_work_once() {
        let desk = Desk::default();
        let tenant = TenantId(Uuid::now_v7());
        let a = desk.staff(Uuid::now_v7(), tenant, "A", 0);
        let (live, dead) = (CallId::new(), CallId::new());
        let b = desk.staff(Uuid::now_v7(), tenant, "B", 0);
        assert!(desk.set_busy(a.user, Busy::OnCall(live), None));
        assert!(desk.set_busy(b.user, Busy::OnCall(dead), None));
        assert_eq!(desk.release_stale(|c| c == live), 1);
        assert!(!desk.is_free(a.user));
        assert!(desk.is_free(b.user));

        let t = desk.ticket(a.user, tenant, "A");
        assert!(desk.redeem(&t).is_some());
        assert!(desk.redeem(&t).is_none(), "a ticket opens one socket");

        // The platform owner working in another organisation starts afresh.
        let other = TenantId(Uuid::now_v7());
        let moved = desk.staff(b.user, other, "B", 0);
        assert_eq!(moved.tenant, other);
        assert!(desk.snapshot(tenant).iter().all(|s| s["name"] != "B"));
    }
}
