# Live test checklist (real calls, real cost)

Everything below was built and tested locally with fake Plivo and Sarvam at
₹0. These checks need a real phone line, so only you can run them. Expected
total spend: about ₹30–60 (around 40 short calls at ₹0.38–0.76/min plus
Sarvam usage).

Tick each box. If one fails, note the call ID shown on the dashboard's call
page and send it to me; `./scripts/show_call.sh <call_id>` prints everything
about that call.

## 0. Before you start

- [ ] **A fixed HTTPS address for the backend.** The quick tunnel address
      changes on every restart, and Plivo, the staff app and the dashboard all
      need one that doesn't. Either deploy to the VPS (README → *Deploy to the
      VPS*) or use a named Cloudflare tunnel.
- [ ] In `.env`: `PUBLIC_BASE_URL` = that address, `PROVIDER_MODE=sarvam`, your
      real `SARVAM_API_KEY`, `PLIVO_AUTH_ID`, `PLIVO_AUTH_TOKEN`,
      `PLIVO_FROM_NUMBER`, and `CALL_ALLOWED_PREFIXES=+91` (add more prefixes
      only if you really call abroad).
- [ ] Restart the backend and dashboard, then sign in as the admin.
- [ ] Your Plivo balance is topped up, and you know your account's limit on
      calls at once (Plivo console → Account).
- [ ] **Billing → Billing & rates**: the default organisation has a balance
      (prepaid) or a credit limit (postpaid), so calls are not refused.

## 1. Connect the number

- [ ] **Numbers** (platform admin) → your Plivo number → **Connect**. Read the
      confirmation: it creates or updates one Plivo application pointing at
      this server and links the number to it.
- [ ] Plivo console → Voice → Applications: the answer URL is
      `https://<your address>/plivo/inbound` and the hangup URL is
      `/plivo/inbound-hangup`, both method POST.

## 2. AI agent, outbound (your own phone)

- [ ] **Calls → New call** to your mobile with an agent. You hear the greeting
      within about a second of picking up.
- [ ] Talk for 1–2 minutes: interrupt it mid-sentence (it stops), stay silent
      (it re-prompts), switch language (it follows).
- [ ] The call page then shows the recording (both voices), the transcript,
      the summary, the extracted fields, the charge, and the money set aside
      while the call ran (Billing shows "set aside" dropping back to ₹0).

## 3. Inbound: IVR menu and AI

- [ ] **IVR menus**: one menu with *1 → AI agent*, *2 → staff team*,
      *3 → voicemail*. **Phone numbers**: route the number to that menu.
- [ ] Call the number from a second phone. The menu plays; press 1 and the AI
      agent answers.
- [ ] Call again and press nothing: the menu repeats, then the no-input
      action runs.
- [ ] Call again and press 3, then leave a message. The call page shows the
      voicemail with a **real Sarvam transcript** and a summary.

## 4. Staff calls (the part that most needs a real line)

Needs a second person (or a second phone) as the staff member, added under
**Team** with their real mobile, in a call team used by option 2.

- [ ] The staff member signs in to the dashboard (or the Android app) and
      turns **Online**.
- [ ] Call the number, press 2. The offer appears with a countdown; if
      nobody accepts within 5 s it moves to the next person.
- [ ] **Accept**. Their mobile rings within 3–6 s, and the caller ID they see
      is **your business number**, not a random one.
- [ ] Talk for a minute. **Audio quality through the relay is good both ways**
      (no echo, no robotic sound, no more than about 300 ms delay). This is the
      most important check: if it is poor, tell me; the fallback is Plivo's
      own bridge.
- [ ] Either side hangs up: both legs end.
- [ ] The call page shows: handled by the staff member, a recording with both
      voices, a transcript with staff and caller lines in the right order, a
      summary, and one charge.
- [ ] **Click-to-call**: staff presses **Call a customer** → their mobile
      rings first, then the customer's; the customer sees the business number.
- [ ] While the customer's phone rings, staff hear the **hold music** (or the
      ringing tone, if **Team → Waiting sound** says so).
- [ ] Open the call page during the call: **transcript lines appear while you
      talk**, a second or two after each pause.
- [ ] After the call, the call page says **"Audio relay healthy"** (under 2%
      lost, no pause over 300 ms). If it says "had trouble", send me the call ID.

## 5. Money and limits

- [ ] **Busy reject is free**: on **Organisations**, set the calls-at-once limit to 1,
      start one call, then call the number from another phone. The second call
      is rejected without being answered, and no charge appears for it.
- [ ] **Two calls at once on one number**: raise the limit again and have two
      phones call the number together. Both are handled (needs your Plivo
      account to allow 2+ calls at once).
- [ ] **Prepaid refusal**: set a test organisation's balance to ₹0. A new call
      is refused with "insufficient balance", and nothing is dialled.
- [ ] A staff mobile outside `CALL_ALLOWED_PREFIXES` cannot be saved, and a
      customer number outside it cannot be dialled.

## 6. Android app on a real phone

- [ ] Build and install: `voice-android/README.md` (debug APK for testing, or
      the signed release for staff).
- [ ] Sign in with the HTTPS address. Allow notifications and **Allow** running
      in the background. On Xiaomi/Oppo/Vivo/Samsung, also turn on
      *Autostart* / *Unrestricted battery* for Voice Desk.
- [ ] Go Online, lock the phone, call the number and press 2. The phone shows
      a full-screen incoming card with a ringtone, even locked.
- [ ] Accept → the business number rings the phone → talk → the call appears
      under Recent calls with its summary; tap it to play the recording.
- [ ] Leave the phone locked for 30 minutes, then repeat: the offer still
      arrives (if not, the phone's battery saver is closing the app).

## 7. Metrics and MCP

- [ ] **Metrics** page during the calls above: live calls by stage, staff
      online and busy, money set aside; the server's CPU and memory stay low.
- [ ] **Settings → API keys**: create a key, add it to Claude
      (`claude mcp add --transport http voice https://<address>/mcp --header
      "Authorization: Bearer vk_…"`), and ask it to list calls and fetch one;
      the data matches the call page.

## When everything passes

- Set `APP_ENV=production` and deploy with `docker-compose.prod.yml`.
- Run one backup by hand (README → *Backups*) and check the file appears.
- Revoke the API key you made for the test.
