# To do

## Done (2026-11-12)

- [x] **Hold music while a call connects.** Soft piano loop made in code (no
      audio file), or the ringing tone; per organisation on **Team → Waiting
      sound**, with Listen buttons. Used while staff wait for the customer and
      while a caller waits in a team's queue.
- [x] **Live transcript on staff calls.** Each side's speech is transcribed as
      soon as the speaker pauses, so the call page shows the conversation while
      it happens. Same pieces as before, so no extra cost.
- [x] **Relay quality per call.** Lost audio, dropped frames and the longest
      pause, each way: one log line ("relay quality"), Prometheus counters
      `voice_relay_frames_total` / `voice_relay_gaps_total`, and a line on the
      call page ("Audio relay healthy" or "had trouble").
- [x] **Why a call failed**, in plain words on the call page; the platform admin
      also sees the phone provider's own message (e.g. Plivo refusing a caller
      ID).
- [x] **Stress test at 8 CPU / 16 GB** (results in `stress-results/`).
- [x] **Fixed HTTPS address: steps written** in `fixed-address.md`. Needs your
      Cloudflare login, so you run it.

## Live checks still to do (see `live-test-checklist.md`)

- [x] Click-to-call (2026-11-10: connected, transcript, summary, ₹2.95 charged).
- [ ] Click-to-call again: hold music while the customer rings, transcript lines
      appear during the call, "Audio relay healthy" line afterwards.
- [ ] AI agent outbound call.
- [ ] Inbound: IVR menu, AI, voicemail.
- [ ] Inbound staff queue (press 2 → offer → Accept), music while waiting.
- [ ] Busy reject, two calls at once, prepaid refusal.
- [ ] Android app on a real phone.
- [ ] Metrics and MCP.
