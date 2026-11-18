//! Application services behind the HTTP handlers.

pub mod agents;
pub mod auth;
pub mod billing;
pub mod booking;
pub mod bridge;
pub mod calls;
pub mod crm;
pub mod desk;
pub mod hold_sound;
pub mod idempotency;
pub mod inbound;
pub mod ivr;
pub mod lines;
pub mod postcall;
pub mod prompt_edit;
pub mod queue;
pub mod ratelimit;
pub mod recordings;
pub mod registry;
pub mod spend;
pub mod sysmon;
pub mod training;
pub mod util;
pub mod voice_sync;
