# To do

## Next (asked 2026-11-18)

- [x] **Lead report PDF**: one shareable PDF per call/lead, made in the
      browser: lead details, AI summary, transcript, cost (each optional).
- [ ] **Audio download link in the PDF** (in progress): signed link that
      expires (default 1 day, org admin sets it in Settings, or turns it off).
- [ ] **Provider settings, models, rates, numbers** (plan in progress):
      keys in the dashboard ✅, live prices and per-agent models ✅ (backend),
      settings page with the animated 30-minute cost calculator, numbers for
      agents / IVR / campaigns / dashboard calls with per-number limits.
- [ ] **Campaign screens** (list, new-campaign wizard, campaign page).
- [ ] **Browser notifications for bookings and follow-ups** (later): Firebase
      Cloud Messaging web push, so a "Send on WhatsApp" booking enquiry or a
      due follow-up pops up on the staff's browser even when the tab is
      closed. Needs a Firebase project (your Google login).
- [ ] **Grafana + Prometheus dashboards** (later): the server already
      exposes Prometheus metrics (`/metrics`). Add Prometheus and Grafana
      (Docker), with a platform view for the super admin (all organisations:
      calls, latency per stage, errors, provider cost, CPU/RAM) and an
      organisation view for each org admin (only their own calls, latency,
      spend), behind dashboard sign-in so one org never sees another's data.
- [ ] **Calendar page** (later): a Google Calendar-style month / week / day
      view of bookings (event dates from calls) and follow-ups (call-backs
      promised), each opening its call; drag to reschedule a follow-up.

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

- [x] **Your own recordings for IVR lines.** Upload any audio file next to a
      menu greeting, the wrong-key line, a message or a voicemail prompt; callers
      hear it instead of the synthesized voice. Template "Star Growth Hub —
      reception" made with Agastya's voice (files in `~/Videos/sgh-ivr-*.m4a`).
      Duplicate button on each menu.
- [x] **Desk stuck on "Connecting…"** when the tunnel address in
      `PUBLIC_BASE_URL` is dead: the dashboard now connects to the local backend
      directly, and says why when it can't.
- [x] **Phone cost "pending" forever**: retried every 10 minutes for 2 days.
- [x] **Samurai light/dark switch**: a blade cuts from the button, the page
      jolts and splits open along the cut.

## Done (2026-11-12): production audit

- [x] **Rate limits**: sign-in per address, wrong keys per address, requests
      per sign-in or key, password tries, inbound calls per caller, and an
      optional cap on calls at once for the whole platform
      (`API_RATE_LIMIT_PER_MIN`, `MAX_ACTIVE_CALLS`; table in the README).
- [x] **Staff-leg phone cost** cannot be added twice or lost, and is fetched
      again if Plivo is late.
- [x] **"Live now"** on the dashboard counts your organisation's calls only.
- [x] **`/metrics`** is closed to anything that came through a proxy or the
      tunnel.
- [x] **Security headers** on the dashboard and in Caddy.
- [x] Thumbs-down reviews are limited; only the platform admin can add the
      platform admin to a team; statistics are cached for 15 s; index for
      latency statistics; dashboard dependency advisories cleared.

Not done, your call: charging unanswered click-to-call legs.

## Live checks still to do (see `live-test-checklist.md`)

- [x] Click-to-call (2026-11-10: connected, transcript, summary, ₹2.95 charged).
- [ ] Click-to-call again: hold music while the customer rings, transcript lines
      appear during the call, "Audio relay healthy" line afterwards.
- [ ] AI agent outbound call.
- [x] Inbound: IVR menu, voicemail, staff queue (2026-11-12).
- [ ] Inbound call answered by the AI agent (menu key → agent).
- [ ] Inbound staff queue (press 2 → offer → Accept), music while waiting.
- [ ] Busy reject, two calls at once, prepaid refusal.
- [ ] Android app on a real phone.
- [ ] Metrics and MCP.
