# voice-backend

Ultra-low-latency AI voice calling backend in Rust.

- **Telephony:** outbound calls go out through Plivo. The audio is a bidirectional μ-law 8 kHz stream, so it is never transcoded.
- **Agent:** runs on Sarvam: STT `saaras:v4` (realtime), LLM `sarvam-105b-conversations` and TTS `bulbul:v4-flash`.
- **Knowledge base:** local bge-m3 embeddings (ONNX) searched with pgvector HNSW.
- **Recordings:** stored in S3-compatible storage.

## Quick start (local)

```sh
cp ../.env.example ../.env        # one env for both apps; boots without keys
./scripts/download_models.sh      # Silero VAD + bge-m3 (~590 MB) into models/
docker compose --env-file ../.env up -d   # Postgres 16 + pgvector, MinIO (pgsty/minio build)
cargo run --release --bin voice-server
```

Then check it:

```sh
curl -s localhost:8080/healthz
curl -s localhost:8080/readyz
curl -s -H 'X-API-Key: change-me' localhost:8080/v1/ping
```

### Try the full pipeline with no API keys

Set `PROVIDER_MODE=fake` in the root `.env`. This uses scripted STT, LLM and TTS with real VAD and playout. Then run:

```sh
cargo run --release --bin voice-sim -- --api-key change-me --wav turn1.wav --wav turn2.wav
```

`voice-sim` connects to `/plivo/stream/{call_id}` like Plivo does:
- It streams each WAV file as a caller turn (any sample rate, 16-bit) in real time.
- It answers checkpoints and saves the agent's audio to `sim-out/agent.wav`.
- It prints client-measured and server-measured latency, the transcript and the cost.

With real Sarvam keys (`PROVIDER_MODE=sarvam`), use recordings of real speech.

### A real phone call

1. Run `./scripts/dev_tunnel.sh`. Put the printed URL in `PUBLIC_BASE_URL` and restart the server.
2. Set `PLIVO_AUTH_ID`, `PLIVO_AUTH_TOKEN`, `PLIVO_FROM_NUMBER` and `SARVAM_API_KEY`.
3. Place the call:

```sh
curl -s -X POST localhost:8080/v1/calls -H 'X-API-Key: change-me' -H 'Content-Type: application/json' \
  -H 'Idempotency-Key: demo-1' -d '{
    "to": "+919876543210", "lead_name": "Ravi", "language": "auto",
    "system_prompt": "You call clinic owners for Star Growth Hub. We help clinics get more patients through ads, social media and a booking system. Find out what they need most and offer to send details on WhatsApp.",
    "knowledge_base_id": null
  }'
curl -s -H 'X-API-Key: change-me' localhost:8080/v1/calls/<call_id> | jq
```

The tunnel adds latency. Real numbers come from an India VPS.

### Knowledge base

```sh
curl -s -X POST localhost:8080/v1/knowledge-bases -H 'X-API-Key: change-me' -H 'Content-Type: application/json' -d '{"name":"Clinic FAQ"}'
curl -s -X POST localhost:8080/v1/knowledge-bases/<kb_id>/documents -H 'X-API-Key: change-me' -F file=@faq.pdf
curl -s localhost:8080/v1/knowledge-bases/<kb_id>/documents -H 'X-API-Key: change-me'
curl -s -X POST localhost:8080/v1/knowledge-bases/<kb_id>/search -H 'X-API-Key: change-me' -H 'Content-Type: application/json' -d '{"query":"price of ads","top_k":3}'
```

## API

| Method | Path | Purpose |
| --- | --- | --- |
| POST | `/v1/calls` | Place a call (`agent_id`, or `persona`/`system_prompt`; request fields override the agent's). Rate limited; supports `Idempotency-Key`. |
| GET | `/v1/calls?limit=&offset=&status=&agent_id=` | Newest calls first, numbers masked to the last 4 digits, with cost, interest and response time. |
| GET | `/v1/calls/{id}` | Status, transcript, extracted fields (agent fields under `custom`), follow-ups, recording URL (signed, 5 min), latency p50/p95 per stage, usage and cost (₹). |
| POST | `/v1/calls/{id}/hangup` | End the call. |
| GET | `/v1/stats?days=30` | Dashboard: totals, cost by service, per-day series (India dates), outcomes, languages, interest, per-agent table, latency percentiles. |
| GET | `/v1/options` | Personas, languages and voices, models, limits and whether calling is allowed right now. |
| GET, POST | `/v1/agents` | List or create agents: a prompt, typed fields to collect (`text`, `number`, `date`, `boolean`, `choice`), a knowledge base and call defaults. |
| GET, PUT, DELETE | `/v1/agents/{id}` | Read, replace or delete an agent. Past calls keep the fields they used. |
| GET, POST | `/v1/knowledge-bases` | List (with document and chunk counts) or create knowledge bases. |
| DELETE | `/v1/knowledge-bases/{id}` | Delete with its documents, chunks and stored files. |
| POST, GET | `/v1/knowledge-bases/{id}/documents` | Upload (`.txt`, `.md`, `.pdf`; processed in the background) or list documents. |
| DELETE | `/v1/knowledge-bases/{id}/documents/{doc}` | Delete one document and its chunks. |
| POST | `/v1/knowledge-bases/{id}/search` | Debug search. |
| POST | `/v1/dev/sim-calls` | `APP_ENV=local` only: a call without Plivo, for `voice-sim`. |
| POST | `/v1/auth/login`, `/v1/auth/logout`; GET `/v1/me` | Username/password sign-in (token `vs_…`) and who is signed in. |
| GET, POST, DELETE | `/v1/api-keys` | Organisation API keys (`vk_…`, scopes read / call / manage; the secret is shown once). |
| GET, PUT | `/v1/numbers`, `/v1/ivr-menus` | Business numbers and their route; IVR menus (press 1/2/3) and a spoken preview. |
| GET, POST, PUT, DELETE | `/v1/teams` | Call teams: who gets offered incoming calls, in what order, and the fallback. |
| POST | `/v1/desk/ticket`, WS `/desk/ws?ticket=` | Staff screen: presence, call offers, accept/decline. |
| POST | `/v1/desk/calls` | Click-to-call: rings the staff member's mobile, then the customer from the business number. |
| GET | `/v1/live` | Calls in progress with their stage, and each staff member's state. |
| GET | `/v1/billing`, `/v1/billing/ledger`, `/v1/billing/statement.csv` | Balance, rates, month usage, ledger and statement. |
| POST | `/mcp` | MCP server (streamable HTTP, JSON replies). Same keys; tools filtered by scope. |
| POST | `/plivo/{answer,ring,hangup,recording,stream-status}/{id}` | Plivo webhooks. `X-Plivo-Signature-V3` is checked; unsigned requests are rejected. |
| WS | `/plivo/stream/{id}?t=<token>` | Bidirectional call audio. The token is per call, derived with HMAC. |
| GET | `/healthz`, `/readyz`, `/metrics` | Health checks and Prometheus metrics. |

Errors are returned as `{"error": {"code": "...", "message": "..."}}`. The `code` values are stable:
- `bad_request`, `unauthorized`, `invalid_signature`, `not_found`, `conflict`, `payload_too_large`, `rate_limited`
- `outside_call_hours`, `provider_not_configured`, `provider_error`, `unavailable`, `internal`

### Limits

Kept in memory on the one server; a refusal is `429 rate_limited` with a `Retry-After` header.

| What | Limit |
| --- | --- |
| Sign-in | 10 a minute per address; 5 tries per username, then 1 a minute |
| Wrong keys or tokens | 60 a minute per address, then that address is refused for a minute (people already signed in on it carry on) |
| Requests per sign-in or API key | `API_RATE_LIMIT_PER_MIN` (900; a third may come in one burst; 0 = off) |
| Placing calls | `CALLS_RATE_LIMIT_PER_MIN` (30) per organisation, and each organisation's own cap on calls at once |
| Calls at once, whole platform | `MAX_ACTIVE_CALLS` (0 = off) |
| Inbound calls | 10 a minute per caller per number, then busy (hidden numbers are not counted) |
| Spoken previews, AI prompt edits, call reviews | 20 a minute per organisation |
| Wrong current password | 5 tries, then 1 a minute |

Addresses come from the last entry of `X-Forwarded-For` when the connection is from this machine or a private network (Caddy, the dashboard, the tunnel), otherwise from the connection itself. `/metrics` answers only requests that came through no proxy.

### MCP (AI assistants)

`POST /mcp` speaks the Model Context Protocol, authenticated with an organisation key:

```sh
claude mcp add --transport http voice https://<host>/mcp --header "Authorization: Bearer vk_…"
```

Tools: `list_agents`, `place_call`, `get_call`, `list_calls`, `hangup_call`, `list_knowledge_bases`, `search_knowledge`, `live_status`, `list_ivr_menus` (read or call scope) and `get_usage` (manage). Each tool runs the same code as its REST route, so it only sees the key's organisation.

## Reporting to the CRM

The Go Digital Marketing CRM places calls with `POST /v1/calls` and gets the results back here. It adds three request fields:

- `crm`: `{call_id, context_token}`. Links this call to the CRM's call.
- `extract_fields`: details to read from the transcript. They add nothing to the prompt, because the CRM's own prompt says what to ask.
- `initial_language`: the language to open in when `language` is `auto`.

Calls with `crm` then report back to `{CRM_EDGE_BASE_URL}/...`:

| Function | Sent when | Body adds |
| --- | --- | --- |
| `provider-voice-ai-event` | `answered`: the customer picked up | |
| `provider-voice-ai-event` | `ended`: the call ended with no conversation | `status`, `duration_seconds` |
| `provider-voice-ai-event` | `recording`: the recording is stored | `recording_url`, signed for 1 hour |
| `provider-ai-agent-result` | the call finished | `outcome`, `summary`, `answers`, `turns` |

Each request carries `x-ai-agent-timestamp` and `x-ai-agent-signature: sha256=HMAC(CRM_SERVICE_SECRET, "{timestamp}.{body}")`. Failures of 5xx, 408 and 429 are retried after 2, 5, 15, 30 and 60 seconds. The extracted `call_outcome` field becomes the report's `outcome`.

The CRM's setup steps are in its `docs/voice-ai-rollout.md`.

## How a call flows

1. **`POST /v1/calls`**
   - Synthesizes or loads the greeting (the AI and recording disclosure comes first) into the TTS cache.
   - Runs a knowledge-base search on the system prompt and lead name, and adds the results to the agent's context.
   - Dials through Plivo.
2. **Ringing (`ring_url`):** opens the Sarvam STT socket and two TTS sockets (active plus a hot spare), and warms the LLM connection.
3. **Answer:** returns the `<Stream bidirectional keepCallAlive>` XML and starts recording. Plivo's default recording limit is 60 s, so the limit is set to the call's max duration.
4. **Media stream:** the cached greeting starts playing immediately.
5. **Each turn:**
   - **Speech detection:** Silero VAD runs on a dedicated thread pool. Audio goes to Sarvam STT only while the caller speaks, plus a 300 ms pre-roll; Sarvam bills per second.
   - **LLM:** the STT final transcript starts the LLM stream with tools (`search_knowledge`, `send_details`, `end_call`). The fixed speaking rules always come first in the prompt.
   - **Text shaping:** strips markdown, emoji and URLs. Links, emails and long numbers are replaced by the "I'll send that on WhatsApp" line.
   - **Clause chunking:** a clause ends at `. ? ! । ,` (a comma only after 4+ words).
   - **Length limits:** a cap of 250 spoken characters per turn and a 4000-character TTS budget per call.
   - **Speech out:** each clause is streamed to Bulbul as soon as it forms, and audio is sent to Plivo in paced 20 ms frames.
6. **Barge-in:** caller speech for 120 ms or more while the agent talks triggers `clearAudio`, cancels the LLM and swaps the TTS socket for the spare. Only what was actually played is kept in the history.
7. **Silence and limits:** 7 s of silence → one re-prompt; silence again → goodbye and hang up. At `max_duration_secs` the agent says a polite closing line.
8. **LLM resilience:** if the primary model produces no first token within 1.5 s, or returns 5xx/429, the turn moves to `gemma4`. If that fails too, the agent says "one moment please" and retries the primary. If everything fails, it plays the apology line.
9. **After the call:**
   - The transcript and per-turn latency are saved, along with usage (STT seconds, TTS characters, LLM tokens by model) and cost in ₹ from `config/pricing.toml`.
   - `sarvam-105b` extracts lead fields (`json_schema`, validated with serde).
   - The recording is moved to `tenants/{t}/calls/{id}.mp3` and deleted from Plivo.

## Configuration

Everything comes from environment variables; see the root `.env.example` (shared with the dashboard). Static assets:

| Path | Contents |
| --- | --- |
| `prompts/speaking_rules.txt` | Fixed guardrails, always placed before the per-call prompt. |
| `prompts/lines/<lang>.toml` | Fixed spoken lines. `en-IN` is the fallback. `hi`, `ta`, `te`, `kn` and `ml` are included and should get a native-speaker review. |
| `config/voices.toml` | Language → TTS model and persona speaker. Malayalam and Odia use `bulbul:v3`, since v4 Flash has no voices for them. |
| `config/pricing.toml` | Sarvam ₹ rates used for cost tracking. |

## Tests

```sh
cargo fmt --check && cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace                     # the smoke test starts pgvector with Docker (testcontainers)
TEST_DATABASE_URL=postgres://... cargo test --workspace   # use an existing pgvector DB instead of Docker
```

What's covered:
- **Audio and Plivo:** μ-law round trip, WAV stripping, framing, Plivo and Sarvam message serde, webhook signatures.
- **Text and prompts:** shaper (English, Hindi and Tamil clauses; markdown; URL, email and phone detection; caps and budget), prompt assembly.
- **Knowledge base:** chunking, plus real bge-m3 ingest and search when the model and DB are available.
- **Silero:** model inference.
- **Pipeline (fake providers):** a normal turn with latency marks and STT gating, barge-in, silence re-prompt then hangup, LLM timeout → fallback → "one moment" → retry, TTS budget closing, the `send_details` tool, max duration, and eager mode.
- **HTTP (smoke test):** migrations, HNSW search, auth, validation, idempotency and rejection of unsigned webhooks.

### Capacity (stress) test, free

How many calls at once a server size handles, with no Sarvam or Plivo cost:

```sh
scripts/stress.sh                                  # 2 CPU / 4 GB, 1 → 300 calls at once
SIZES="1:2g 2:4g 4:8g" scripts/stress.sh            # compare server sizes
STEPS="1 10 50" REBUILD=1 scripts/stress.sh         # rebuild the image after code changes
```

It runs the real `voice-server` image in Docker with CPU/RAM limits (`docker-compose.stress.yml`), fake Sarvam
(`PROVIDER_MODE=fake` with realistic delays, `FAKE_*_MS`) and fake Plivo (`voice-load`: real-time 20 ms media,
3 caller turns per call). Before any call it checks that the containers have no Sarvam/Plivo keys and cannot
reach the internet, and stops otherwise. Its own Postgres and MinIO are deleted afterwards. Each step is judged
against the 1-call run (reply time, audio stutter, RAM); results land in `stress-results/<time>/summary.md`.
Not covered: Sarvam's own concurrency limits for your plan, and TLS/network cost to real Sarvam (a little more
CPU than the fakes), so leave ~30 % headroom.

## Deploy to the VPS (India region)

One VPS runs everything: Postgres, MinIO (or use Tigris/AWS S3), the voice
server, the dashboard, Caddy for HTTPS, nightly backups, and Prometheus +
Grafana. A 2 CPU / 4 GB server handled 300 calls at once in the stress test
using under 1 core; Plivo's and Sarvam's account limits come first.

1. **DNS**: point two names at the VPS, e.g. `voice-api.example.com` (backend,
   Plivo webhooks, staff app) and `voice.example.com` (dashboard).
2. **Firewall**: open 22, 80 and 443 only. Everything else listens on localhost.
3. **Copy the repo** and create the root `.env` from `.env.example`. Set:
   - `APP_ENV=production`, `PUBLIC_BASE_URL=https://<API_DOMAIN>`
   - `API_DOMAIN`, `DASHBOARD_DOMAIN`, optionally `ACME_EMAIL`
   - `POSTGRES_PASSWORD` and the same password inside `DATABASE_URL`
     (`postgres://voice:<password>@127.0.0.1:5432/voice`) — set it before
     the first start; the database keeps the password it was created with
   - `S3_ACCESS_KEY` / `S3_SECRET_KEY` (new values for MinIO, or your Tigris/S3 keys)
   - `API_KEY` (16+ characters), `ADMIN_PASSWORD`, `SESSION_SECRET` (long random strings)
   - `GRAFANA_ADMIN_PASSWORD`
   - optionally `BACKUP_S3_BUCKET` (and `BACKUP_S3_*`) for off-server backup copies
   - Plivo and Sarvam keys, `CALL_ALLOWED_PREFIXES`
4. Download the models, then start everything:

   ```sh
   ./scripts/download_models.sh
   docker compose -f docker-compose.yml -f docker-compose.prod.yml --env-file ../.env up -d --build
   ```

   Compose refuses to start while a required password or domain is missing.
5. Sign in at `https://<DASHBOARD_DOMAIN>` as the admin, then under
   **Numbers** connect your Plivo number to this server.

**Backups**: `deploy/backup` dumps the database every night at 02:30 IST into
`voice-backend/backups/` (kept 14 days) and, with `BACKUP_S3_BUCKET` set,
copies each dump to S3. Each dump is checked with `pg_restore --list`. Run
one now with `docker compose -f docker-compose.yml -f docker-compose.prod.yml
--env-file ../.env run --rm backup --once`. Restore:
`pg_restore --clean --no-owner -d "$DATABASE_URL" backups/voice-<date>.dump`.

**Metrics**: the dashboard's **Metrics** page shows live calls, staff and
money held to each organisation's admins, and the server's CPU, memory,
requests and database to the platform admin. For longer history, Grafana
(`voice-backend` and `voice-server` dashboards, set up automatically) runs on
`localhost:3001`; open it through an SSH tunnel:
`ssh -L 3001:localhost:3001 you@vps`. Locally: `docker compose --profile
monitoring up -d`.

**Load test** (free, offline): `scripts/stress.sh` runs the real server in a
CPU/RAM-limited container against fake Plivo and Sarvam, e.g.
`SIZES="2:4g 4:8g" STEPS="1 100 300 500" scripts/stress.sh`. Watch it live on
Grafana at http://localhost:3002.

The server runs with host networking, so there is no Docker NAT hop on the media path. Shutdown is graceful: `/readyz` turns 503, new calls are refused, and active calls get `SHUTDOWN_GRACE_SECS` to finish.
