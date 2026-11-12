#!/usr/bin/env node
// End-to-end check of the dashboard against the running voice backend:
// sign-in, the API proxy, every page, knowledge-base upload -> embedding ->
// search, agent create/edit/delete, training notes and lessons, and call
// recordings. Leaves no data behind.
//
//   node scripts/e2e.mjs [http://127.0.0.1:3100]
// Signs in as ADMIN_USERNAME (default admin) with ADMIN_PASSWORD or
// DASHBOARD_PASSWORD, from the environment or the root ../.env.

import { readFileSync } from "node:fs";

const BASE = (process.argv[2] ?? "http://127.0.0.1:3100").replace(/\/$/, "");

function envLocal(name) {
  if (process.env[name]) return process.env[name];
  try {
    const line = readFileSync(new URL("../../.env", import.meta.url), "utf8")
      .split("\n")
      .find((l) => l.startsWith(`${name}=`));
    return line?.slice(name.length + 1).trim();
  } catch {
    return undefined;
  }
}

let passed = 0;
let cookie = "";
function check(ok, what, detail = "") {
  if (!ok) {
    console.error(`FAIL  ${what}${detail ? `: ${detail}` : ""}`);
    process.exit(1);
  }
  passed++;
  console.log(`ok    ${what}`);
}

async function req(method, path, { body, headers = {}, raw } = {}) {
  const h = { ...headers };
  if (cookie) h.cookie = cookie;
  if (body !== undefined && !raw) h["content-type"] = "application/json";
  if (method === "POST" && !h["idempotency-key"]) h["idempotency-key"] = crypto.randomUUID();
  const res = await fetch(BASE + path, {
    method,
    headers: h,
    body: raw ?? (body === undefined ? undefined : JSON.stringify(body)),
    redirect: "manual",
  });
  const text = await res.text();
  let json;
  try {
    json = JSON.parse(text);
  } catch {}
  return { status: res.status, json, text, headers: res.headers };
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

// --- sign-in -----------------------------------------------------------------
const username = envLocal("ADMIN_USERNAME") || "admin";
const password = envLocal("ADMIN_PASSWORD") || envLocal("DASHBOARD_PASSWORD");
let r = await req("GET", "/");
check(r.status === 307 && r.headers.get("location")?.includes("/login"), "pages redirect to /login without a session", String(r.status));
r = await req("GET", "/api/v1/stats");
check(r.status === 401, "API refuses requests without a session", String(r.status));
r = await req("GET", "/api/recordings/00000000-0000-0000-0000-000000000000");
check(r.status === 401, "recordings need a session", String(r.status));
r = await req("GET", "/api/kb-files/00000000-0000-0000-0000-000000000000/00000000-0000-0000-0000-000000000000");
check(r.status === 401, "knowledge files need a session", String(r.status));
r = await req("GET", "/api/v1/stats", { headers: { cookie: "vd_session=eyJ0b2tlbiI6InhzIn0.forged" } });
check(r.status === 401, "a forged session cookie is refused", String(r.status));
r = await req("POST", "/api/auth/login", { body: { username, password: "wrong-password" } });
check(r.status === 401, "wrong password is rejected", String(r.status));
check(Boolean(password), "ADMIN_PASSWORD (or DASHBOARD_PASSWORD) is available to the test");
r = await req("POST", "/api/auth/login", { body: { username, password } });
check(r.status === 200, "username and password sign in", String(r.status));
cookie = (r.headers.get("set-cookie") ?? "").split(";")[0];
check(cookie.startsWith("vd_session="), "session cookie is set");
check(/httponly/i.test(r.headers.get("set-cookie") ?? ""), "session cookie is HttpOnly");
check(!JSON.stringify(r.json ?? {}).includes("vs_"), "the backend token is not given to the browser");
r = await req("GET", "/api/v1/me");
check(r.status === 200 && r.json?.platform === true && Array.isArray(r.json?.orgs), "signed in as the platform admin", JSON.stringify(r.json?.role));
const signedIn = cookie;

// --- pages ---------------------------------------------------------------------
for (const p of ["/", "/calls", "/calls/new", "/agents", "/agents/new", "/agents/import", "/knowledge", "/team", "/settings/api", "/admin/orgs", "/billing", "/admin/billing", "/ivr", "/numbers", "/admin/numbers", "/live"]) {
  r = await req("GET", p);
  check(r.status === 200, `page ${p} renders`, String(r.status));
}

// --- read endpoints -------------------------------------------------------------
r = await req("GET", "/api/v1/stats?days=30");
check(r.status === 200 && Array.isArray(r.json?.daily) && r.json.daily.length === 30, "stats: 30 daily points");
check(typeof r.json?.cost?.total_incl_gst === "number", "stats: total spend incl. GST");
r = await req("GET", "/api/v1/options");
check(r.status === 200 && r.json.personas.length > 0 && r.json.languages.length > 0, "options: personas and languages");
r = await req("GET", "/api/v1/calls?limit=5");
check(r.status === 200 && Array.isArray(r.json?.calls), "calls list");
check(r.json.calls.every((c) => /^\*+\d{4}$/.test(c.to)), "calls list masks phone numbers to the last 4 digits");
if (r.json.calls[0]) {
  const id = r.json.calls[0].call_id;
  const d = await req("GET", `/api/v1/calls/${id}`);
  check(d.status === 200 && Array.isArray(d.json?.transcript), "call detail with transcript");
  check(Array.isArray(d.json.lessons) && "review" in d.json && "rating" in d.json, "call detail has review, lessons and rating");
  if (d.json.recording_url) {
    const rec = await req("GET", `/api/recordings/${id}`);
    check(rec.status === 302 && Boolean(rec.headers.get("location")), "recording link redirects to a fresh signed URL", String(rec.status));
    const dl = await req("GET", `/api/recordings/${id}?download=1`);
    check(dl.status === 200 && /attachment/.test(dl.headers.get("content-disposition") ?? ""), "recording downloads as a file", String(dl.status));
  }
  const page = await req("GET", `/calls/${id}`);
  check(page.status === 200, "call detail page renders");
}
r = await req("POST", "/api/v1/agents", { body: { name: "x", prompt: "y" }, headers: { origin: "https://evil.example" } });
check(r.status === 403, "cross-site writes are refused");

// --- knowledge base: upload -> embed -> search -> delete --------------------------
r = await req("POST", "/api/v1/knowledge-bases", { body: { name: `e2e ${new Date().toISOString()}` } });
check(r.status === 201, "knowledge base created", r.text);
const kb = r.json.id;
const doc = `# Sunrise Dental FAQ

## Timings
We are open Monday to Saturday, 9 AM to 8 PM. On Sundays we open only from 10 AM to 1 PM.

## Root canal
A root canal costs between 4,500 and 7,000 rupees depending on the tooth. It takes two visits.

## Parking
Free parking is available in the basement for two hours.
`;
const form = new FormData();
form.append("file", new Blob([doc], { type: "text/markdown" }), "sunrise-faq.md");
r = await req("POST", `/api/v1/knowledge-bases/${kb}/documents`, { raw: form });
check(r.status === 202 && r.json?.status === "pending", "document upload accepted", r.text);
let docs;
for (let i = 0; i < 60; i++) {
  docs = (await req("GET", `/api/v1/knowledge-bases/${kb}/documents`)).json.documents;
  if (docs[0] && ["ready", "failed"].includes(docs[0].status)) break;
  await sleep(1000);
}
check(docs[0]?.status === "ready", "document embedded and ready", JSON.stringify(docs[0]));
check(docs[0].chunks >= 1, `document split into ${docs[0].chunks} chunk(s)`);
r = await req("GET", `/api/v1/knowledge-bases/${kb}/documents/${docs[0].id}`);
check(r.status === 200 && /root canal/i.test(r.json?.text ?? "") && r.json.chunks.length === docs[0].chunks, "document opens with its text and chunks", r.text.slice(0, 200));
check(typeof r.json.file_url === "string", "document has a link to the original file");
r = await req("POST", `/api/v1/knowledge-bases/${kb}/search`, { body: { query: "how much is a root canal?", top_k: 3 } });
check(r.status === 200 && r.json.results.length > 0, "vector search returns results");
check(/root canal/i.test(r.json.results[0].content), "best match is the root-canal passage", r.json.results[0]?.content?.slice(0, 80));
const kbs = (await req("GET", "/api/v1/knowledge-bases")).json.knowledge_bases;
check(kbs.find((k) => k.id === kb)?.chunks === docs[0].chunks, "knowledge base list counts the chunks");
r = await req("GET", `/knowledge/${kb}`);
check(r.status === 200, "knowledge base page renders");

// --- agents -------------------------------------------------------------------------
const agentBody = {
  name: "E2E dental agent",
  description: "created by scripts/e2e.mjs",
  prompt: "You are Priya from Sunrise Dental. Book check-ups.",
  greeting: "I'm calling from Sunrise Dental about your check-up. Is now a good time?",
  knowledge_base_id: kb,
  language: "en-IN",
  booking: false,
  max_duration_secs: 120,
  fields: [
    { key: "insurance", label: "Has dental insurance", type: "boolean", required: true },
    { key: "pain_level", label: "Pain level", type: "choice", options: ["none", "mild", "severe"], description: "" },
  ],
};
r = await req("POST", "/api/v1/agents", { body: agentBody });
check(r.status === 201 && r.json.fields.length === 2, "agent created with fields", r.text);
const agent = r.json.id;
r = await req("POST", "/api/v1/agents", { body: { ...agentBody, fields: [{ key: "Bad Key", label: "x" }] } });
check(r.status === 400, "invalid field key is rejected");
r = await req("PUT", `/api/v1/agents/${agent}`, { body: { ...agentBody, name: "E2E dental agent v2" } });
check(r.status === 200 && r.json.name === "E2E dental agent v2", "agent updated");
r = await req("GET", "/api/v1/agents");
check(r.json.agents.some((a) => a.id === agent && a.knowledge_base_id === kb), "agent listed with its knowledge base");
r = await req("GET", `/agents/${agent}`);
check(r.status === 200, "agent edit page renders");

// --- training -------------------------------------------------------------------------
r = await req("GET", `/api/v1/agents/${agent}/training`);
check(r.status === 200 && r.json.training_notes === "" && r.json.max_chars === 8000, "new agent has empty training notes", r.text);
const notes = "## Lessons from calls\n\n- Ask for the budget before ending the call.\n";
r = await req("PUT", `/api/v1/agents/${agent}/training`, { body: { training_notes: notes, auto_apply_lessons: true } });
check(r.status === 200 && r.json.training_notes.includes("budget") && r.json.auto_apply_lessons === true, "training notes and auto-apply saved", r.text);
r = await req("PUT", `/api/v1/agents/${agent}/training`, { body: { training_notes: "x".repeat(8001) } });
check(r.status === 400, "training notes over 8000 characters are refused", String(r.status));
r = await req("GET", `/api/v1/agents/${agent}/train.md`);
check(r.status === 200 && r.text.includes("budget") && /markdown/.test(r.headers.get("content-type") ?? ""), "train.md downloads as Markdown");
r = await req("GET", `/api/v1/agents/${agent}/lessons`);
check(r.status === 200 && Array.isArray(r.json.lessons) && r.json.lessons.length === 0, "new agent has no lessons");
r = await req("GET", `/api/v1/agents/${agent}/lessons?status=bogus`);
check(r.status === 400, "unknown lesson status is refused");
r = await req("GET", "/api/v1/agents");
check(r.json.agents.find((a) => a.id === agent)?.suggested_lessons === 0, "agent list counts lessons to review");
r = await req("POST", "/api/v1/agents/prompt-edit", { body: { prompt: "You are Priya.", instruction: "" } });
check(r.status === 400, "AI prompt edit refuses an empty instruction", String(r.status));

// --- clean up -----------------------------------------------------------------------
r = await req("DELETE", `/api/v1/agents/${agent}`);
check(r.status === 204, "agent deleted");
r = await req("DELETE", `/api/v1/knowledge-bases/${kb}/documents/${docs[0].id}`);
check(r.status === 204, "document deleted");
r = await req("DELETE", `/api/v1/knowledge-bases/${kb}`);
check(r.status === 204, "knowledge base deleted");

// --- organisations, people and keys -----------------------------------------------
r = await req("GET", "/api/v1/admin/orgs");
check(r.status === 200 && r.json.orgs.length >= 1, "platform admin lists organisations");
r = await req("GET", "/api/v1/users");
check(r.status === 200 && Array.isArray(r.json?.users), "team list");
r = await req("POST", "/api/v1/users", { body: { username: "e2e-abroad", display_name: "Abroad", password: "abroad-pass-1", role: "staff", phone: "+15551234567" } });
check(r.status === 400 && /\+91/.test(r.json?.error?.message ?? ""), "a staff mobile outside the allowed countries is refused", r.text);
r = await req("GET", "/api/v1/options");
check(r.status === 200 && typeof r.json?.booking_available === "boolean", "options say whether booking is available");
r = await req("GET", "/api/v1/metrics");
check(r.status === 200 && Array.isArray(r.json?.org?.samples) && r.json.org.samples.length > 0, "metrics: organisation history", r.text.slice(0, 200));
check(r.json?.server?.limits?.cpu_cores > 0 && r.json.server.samples.at(-1)?.memory_bytes > 0, "metrics: server CPU and memory for the platform admin");
const lastT = r.json?.org?.samples.at(-1)?.t ?? 0;
r = await req("GET", `/api/v1/metrics?since=${lastT}`);
check(r.status === 200 && r.json.org.samples.every((x) => x.t > lastT), "metrics: only newer samples when asked");
r = await req("GET", "/api/v1/hold-sound");
check(r.status === 200 && ["music", "ringing"].includes(r.json?.hold_sound), "hold sound: the organisation's choice", r.text);
const holdBefore = r.json?.hold_sound;
for (const s of ["ringing", "music"]) {
  r = await req("PUT", "/api/v1/hold-sound", { body: { hold_sound: s } });
  check(r.status === 200 && r.json?.hold_sound === s, `hold sound: set to ${s}`, r.text);
}
if (holdBefore) await req("PUT", "/api/v1/hold-sound", { body: { hold_sound: holdBefore } });
r = await req("PUT", "/api/v1/hold-sound", { body: { hold_sound: "jazz" } });
check(r.status === 400, "hold sound: an unknown sound is refused", r.text);
r = await fetch(BASE + "/api/v1/hold-sound/preview/music", { headers: { cookie } });
const holdWav = new Uint8Array(await r.arrayBuffer());
check(r.status === 200 && r.headers.get("content-type") === "audio/wav" && holdWav.length > 100_000, "hold sound: music preview is a WAV", `${r.status} ${holdWav.length} bytes`);
r = await req("GET", "/api/v1/hold-sound/preview/jazz");
check(r.status === 404, "hold sound: unknown preview not found", String(r.status));
// Only the refusal is tested: a valid PUT would overwrite the admin's real mobile.
r = await req("PUT", "/api/v1/me/phone", { body: { phone: "12345" } });
check(r.status === 400 && /E\.164/.test(r.json?.error?.message ?? ""), "my mobile number: an invalid number is refused", r.text);
r = await req("GET", "/api/v1/me");
check(r.status === 200 && "phone" in (r.json?.user ?? {}), "my mobile number is part of /me", r.text.slice(0, 200));
r = await req("POST", "/api/v1/api-keys", { body: { name: "e2e", scopes: ["read"] } });
check(r.status === 201 && r.json.key?.startsWith("vk_"), "API key created and shown once");
const keyId = r.json.id;
const readKey = r.json.key;
r = await req("GET", "/api/v1/api-keys");
check(r.json.keys.every((k) => !("key" in k)), "listed keys never include the secret");
const BACKEND = process.env.BACKEND_URL ?? "http://127.0.0.1:8080";
const mcp = async (key, method, params = {}) => {
  const res = await fetch(`${BACKEND}/mcp`, {
    method: "POST",
    headers: { authorization: `Bearer ${key}`, "content-type": "application/json", accept: "application/json, text/event-stream" },
    body: JSON.stringify({ jsonrpc: "2.0", id: 1, method, params }),
  });
  return { status: res.status, json: await res.json().catch(() => null) };
};
let m = await mcp(readKey, "initialize", { protocolVersion: "2025-06-18", capabilities: {}, clientInfo: { name: "e2e", version: "1" } });
check(m.status === 200 && m.json?.result?.serverInfo?.name === "voice-agents", "MCP initialize with an API key", JSON.stringify(m.json));
m = await mcp(readKey, "tools/list");
const toolNames = m.json?.result?.tools?.map((t) => t.name) ?? [];
check(toolNames.includes("get_call") && !toolNames.includes("place_call"), "MCP lists only read tools for a read key", toolNames.join(","));
m = await mcp(readKey, "tools/call", { name: "list_agents", arguments: {} });
check(m.json?.result?.isError === false && Array.isArray(m.json.result.structuredContent?.agents), "MCP list_agents tool");
r = await req("DELETE", `/api/v1/api-keys/${keyId}`);
check(r.status === 204, "API key revoked");
m = await mcp(readKey, "ping");
check(m.status === 401, "MCP refuses a revoked key", String(m.status));

// --- billing ---------------------------------------------------------------------
r = await req("GET", "/api/v1/billing");
check(r.status === 200 && typeof r.json?.balance === "number" && Array.isArray(r.json?.this_month?.by_kind), "billing summary", r.text?.slice(0, 200));
check(typeof r.json?.rates?.ai_per_min === "number", "billing shows the rates");
check(r.json?.held === 0, "billing shows money set aside for calls in progress (none now)", String(r.json?.held));
r = await req("GET", "/api/v1/billing/ledger?limit=5");
check(r.status === 200 && Array.isArray(r.json?.entries), "billing ledger");
r = await req("GET", "/api/v1/billing/statement.csv");
check(r.status === 200 && /attachment/.test(r.headers.get("content-disposition") ?? "") && r.text.startsWith("date (IST)"), "statement downloads as CSV", String(r.status));
r = await req("GET", "/api/v1/admin/billing/overview");
check(r.status === 200 && Array.isArray(r.json?.orgs) && typeof r.json?.totals?.margin_excl_gst === "number", "platform billing overview with margins");
r = await req("GET", "/api/v1/me");
check(typeof r.json?.billing?.mode === "string", "me includes the billing state");

// --- numbers and IVR menus -----------------------------------------------------------
r = await req("POST", "/api/v1/ivr-menus", {
  body: { name: "e2e menu", prompt: "Press 1 to hear our hours.", options: [{ digit: "1", label: "Hours", action: { type: "message", text: "Nine to five." } }] },
});
check(r.status === 201 && r.json.options.length === 1, "IVR menu created", r.text);
const menu = r.json.id;
r = await req("POST", "/api/v1/ivr-menus", { body: { name: "bad", prompt: "x", options: [{ digit: "12", label: "x", action: { type: "hangup" } }] } });
check(r.status === 400, "an IVR menu with a bad key is refused");
r = await req("POST", "/api/v1/ivr-menus/preview", { body: { text: "Welcome" } });
check(r.status === 200 && r.headers.get("content-type") === "audio/wav", "IVR prompt preview returns audio", String(r.status));
r = await req("GET", "/api/v1/me");
const orgId = r.json.org.id;
const testNumber = "+919999000111";
r = await req("POST", "/api/v1/admin/numbers", { body: { number: testNumber, label: "e2e", org_id: orgId } });
check(r.status === 201 && r.json.org_id === orgId, "platform admin adds and assigns a number", r.text);
const numberId = r.json.id;
r = await req("GET", "/api/v1/admin/numbers");
check(r.status === 200 && r.json.answer_url.endsWith("/plivo/inbound"), "admin numbers list shows the inbound URLs");
r = await req("PUT", `/api/v1/numbers/${numberId}`, { body: { route: { type: "menu", id: menu } } });
check(r.status === 200 && r.json.route?.id === menu, "organisation routes its number to the menu", r.text);
r = await req("PUT", `/api/v1/numbers/${numberId}`, { body: { route: { type: "menu", id: "00000000-0000-7000-8000-000000000000" } } });
check(r.status === 400, "a route to an unknown menu is refused");
r = await req("DELETE", `/api/v1/ivr-menus/${menu}`);
check(r.status === 409, "a menu in use cannot be deleted");

// --- staff calling: teams, desk presence, live board ----------------------------------
r = await req("GET", "/api/v1/users");
const someone = r.json.users.find((u) => u.active);
r = await req("POST", "/api/v1/teams", {
  body: { name: "e2e team", offer_secs: 5, member_ids: someone ? [someone.id] : [], fallback: { type: "message", text: "Sorry, everyone is busy." } },
});
check(r.status === 201 && r.json.strategy === "least_calls" && r.json.offer_secs === 5, "call team created with defaults", r.text);
const team = r.json.id;
check(r.json.members.length === (someone ? 1 : 0), "team members saved");
r = await req("POST", "/api/v1/teams", { body: { name: "bad", fallback: { type: "team", id: team } } });
check(r.status === 400, "a team cannot fall back to another team");
r = await req("POST", "/api/v1/teams", { body: { name: "bad", offer_secs: 1 } });
check(r.status === 400, "offer time below 3 s is refused");
r = await req("PUT", `/api/v1/teams/${team}`, { body: { name: "e2e team", strategy: "ring_all", offer_secs: 8, member_ids: [] } });
check(r.status === 200 && r.json.strategy === "ring_all" && r.json.members.length === 0, "team updated", r.text);
r = await req("GET", "/api/v1/teams");
check(r.status === 200 && r.json.teams.some((t) => t.id === team), "teams list");
r = await req("PUT", `/api/v1/numbers/${numberId}`, { body: { route: { type: "team", id: team } } });
check(r.status === 200 && r.json.route?.type === "team", "number routed to the team", r.text);
r = await req("DELETE", `/api/v1/teams/${team}`);
check(r.status === 409, "a team in use cannot be deleted");
r = await req("PUT", `/api/v1/numbers/${numberId}`, { body: { route: { type: "menu", id: menu } } });

r = await req("POST", "/api/v1/desk/ticket");
check(r.status === 200 && typeof r.json?.ticket === "string" && r.json.url.includes("/desk/ws?ticket="), "desk ticket issued", r.text);
const wsUrl = new URL(r.json.url);
const wsBase = process.env.DESK_WS_BASE ?? "ws://127.0.0.1:8080";
const desk = await new Promise((resolve) => {
  const seen = [];
  const ws = new WebSocket(`${wsBase}${wsUrl.pathname}${wsUrl.search}`);
  const done = (ok) => {
    clearTimeout(t);
    resolve({ ok, seen, ws });
  };
  const t = setTimeout(() => done(false), 5000);
  ws.onmessage = (ev) => {
    const m = JSON.parse(String(ev.data));
    seen.push(m.type);
    if (m.type === "hello") ws.send(JSON.stringify({ type: "online", online: true }));
    if (m.type === "state" && m.online) done(true);
  };
  ws.onerror = () => done(false);
});
check(desk.ok && desk.seen[0] === "hello", "desk WebSocket: hello, then Online", desk.seen.join(","));
r = await req("GET", "/api/v1/live");
const me2 = (await req("GET", "/api/v1/me")).json;
check(r.status === 200 && Array.isArray(r.json?.calls) && r.json.staff.some((s) => s.user_id === me2.user?.id && s.online), "live board shows this person Online", r.text?.slice(0, 200));
desk.ws.close();
r = await req("POST", "/api/v1/desk/ticket");
const reused = await new Promise((resolve) => {
  const ws = new WebSocket(`${wsBase}${wsUrl.pathname}${wsUrl.search}`);
  ws.onopen = () => resolve("opened");
  ws.onerror = () => resolve("refused");
  setTimeout(() => resolve("timeout"), 5000);
});
check(reused !== "opened", "a desk ticket works only once", reused);
r = await req("DELETE", `/api/v1/teams/${team}`);
check(r.status === 204, "team deleted");

r = await req("GET", "/api/v1/calls?direction=inbound&limit=5");
check(r.status === 200 && r.json.calls.every((c) => c.direction === "inbound"), "calls filter by direction");
r = await req("DELETE", `/api/v1/admin/numbers/${numberId}`);
check(r.status === 204, "number removed");
r = await req("DELETE", `/api/v1/ivr-menus/${menu}`);
check(r.status === 204, "menu deleted");

r = await req("POST", "/api/auth/logout");
check(r.status === 200, "sign out");
cookie = signedIn;
r = await req("GET", "/api/v1/me");
check(r.status === 401, "the old session no longer works after sign-out", String(r.status));
console.log(`\n${passed} checks passed against ${BASE}`);
