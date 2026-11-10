# To do

## Hold music while a call connects (half done)

Done and committed (backend only, not yet running on the server):

- `services/hold_sound.rs`: a 16 s soft piano loop (C–Am–F–G), made in
  code, no audio file; or the Indian ringing tone.
- `tenants.hold_sound` (`music` default, or `ringing`), migration
  `20261110000005_hold_sound.sql`.
- Both waits use it: staff waiting while the customer's phone rings
  (click-to-call) and a customer waiting in a team's queue.
- `GET`/`PUT /v1/hold-sound`, `GET /v1/hold-sound/preview/{music|ringing}` (WAV).

Left:

- [ ] Team page: a "Waiting sound" card (Music / Ringing tone, Listen button,
      Save; org admins only).
- [ ] Permission test: `PUT /v1/hold-sound` needs Manage, `GET` is Read.
- [ ] e2e check: preview returns `audio/wav`; an unknown sound is refused.
- [ ] Rebuild and restart backend and dashboard; listen to it; commit.
- [ ] Next real click-to-call: check the music is heard while the customer rings.

## Offered, not started

- [ ] Live transcript on screen during staff calls, like AI calls (about
      ₹0.3–0.5/min more Sarvam while the call runs).
- [ ] Relay quality line in the log after each staff call (audio dropped,
      worst delay, gaps), so audio quality can be checked without guessing.
- [ ] Show why a call failed on the call page (e.g. "Plivo refused the caller
      ID"), not just "Failed".
- [ ] A fixed HTTPS address (named Cloudflare tunnel or the VPS): the quick
      tunnel's address changes on every restart.
- [ ] Stress test at 8 CPU / 16 GB (estimated ~2000 calls at once).

## Live checks still to do (see `live-test-checklist.md`)

- [x] Click-to-call (2026-11-10: connected, transcript, summary, ₹2.95 charged).
- [ ] AI agent outbound call.
- [ ] Inbound: IVR menu, AI, voicemail.
- [ ] Inbound staff queue (press 2 → offer → Accept).
- [ ] Busy reject, two calls at once, prepaid refusal.
- [ ] Android app on a real phone.
- [ ] Metrics and MCP.
