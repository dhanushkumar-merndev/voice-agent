//! MCP server at `/mcp` (Model Context Protocol, streamable HTTP).
//!
//! Stateless: every POST carries one JSON-RPC message (or a batch) and gets
//! a plain JSON reply, which the transport allows; no SSE stream and no
//! session id are needed because no tool pushes messages later. The caller
//! authenticates exactly like the REST API (`Authorization: Bearer vk_…`),
//! and every tool runs the same handler as its REST route, so tenant
//! scoping, validation, billing gates and redaction are identical.
//!
//! Setup in Claude Code:
//! `claude mcp add --transport http voice https://<host>/mcp --header "Authorization: Bearer vk_…"`

use axum::{
    body::{to_bytes, Bytes},
    extract::{Path, Query, State},
    http::{HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use common::ids::{AgentId, CallId, KbId};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::{
    routes::{agents, billing, calls, desk, ivr, kb},
    services::auth::{Perm, Principal},
    state::AppState,
};

/// Protocol revisions this server speaks, newest first.
const VERSIONS: [&str; 3] = ["2025-11-25", "2025-06-18", "2025-03-26"];
/// Largest tool result passed back (bytes of JSON).
const MAX_RESULT: usize = 1024 * 1024;

const INSTRUCTIONS: &str = "Voice calling platform for one organisation. \
Use list_agents to find an agent, then place_call to have it phone someone; \
the call runs on its own and get_call returns its status, transcript, \
summary, extracted fields and charge once it ends (usually 20-60 s after \
hang-up). Phone numbers are E.164 (+91…). live_status shows calls in \
progress and which staff are free.";

/// A tool: name, who may use it, description and input schema.
struct Tool {
    name: &'static str,
    perm: Perm,
    description: &'static str,
    schema: fn() -> Value,
}

fn obj(props: Value, required: &[&str]) -> Value {
    json!({ "type": "object", "properties": props, "required": required, "additionalProperties": false })
}

const TOOLS: &[Tool] = &[
    Tool {
        name: "list_agents",
        perm: Perm::Read,
        description: "List the organisation's AI agents (id, name, language, purpose).",
        schema: || obj(json!({}), &[]),
    },
    Tool {
        name: "place_call",
        perm: Perm::Call,
        description: "Have an AI agent phone someone now. Returns call_id at once; the call \
            proceeds on its own. Poll get_call for the result. Charged to the organisation.",
        schema: || {
            obj(
                json!({
                    "to": { "type": "string", "description": "Number to call, E.164, e.g. +919876543210" },
                    "lead_name": { "type": "string", "description": "Name of the person being called" },
                    "agent_id": { "type": "string", "description": "Agent to use (from list_agents)" },
                    "language": { "type": "string", "description": "auto or a BCP-47 code such as hi-IN; default is the agent's" },
                    "greeting": { "type": "string", "maxLength": 100, "description": "Optional first words after the fixed disclosure" },
                    "system_prompt": { "type": "string", "description": "Extra instructions for this call only" },
                    "idempotency_key": { "type": "string", "description": "Same key = same call; safe to retry" }
                }),
                &["to", "lead_name", "agent_id"],
            )
        },
    },
    Tool {
        name: "get_call",
        perm: Perm::Read,
        description: "One call: status, duration, who handled it, transcript, summary, \
            extracted fields, recording link and charge.",
        schema: || obj(json!({ "call_id": { "type": "string" } }), &["call_id"]),
    },
    Tool {
        name: "list_calls",
        perm: Perm::Read,
        description: "Recent calls, newest first (phone numbers masked to the last 4 digits).",
        schema: || {
            obj(
                json!({
                    "limit": { "type": "integer", "minimum": 1, "maximum": 200, "default": 20 },
                    "offset": { "type": "integer", "minimum": 0 },
                    "status": { "type": "string", "enum": ["queued", "ringing", "in_progress", "completed", "failed", "no_answer", "busy", "canceled"] },
                    "direction": { "type": "string", "enum": ["inbound", "outbound"] },
                    "agent_id": { "type": "string" }
                }),
                &[],
            )
        },
    },
    Tool {
        name: "hangup_call",
        perm: Perm::Call,
        description: "End a call that is still in progress.",
        schema: || obj(json!({ "call_id": { "type": "string" } }), &["call_id"]),
    },
    Tool {
        name: "list_knowledge_bases",
        perm: Perm::Read,
        description: "List the organisation's knowledge bases (id, name, document count).",
        schema: || obj(json!({}), &[]),
    },
    Tool {
        name: "search_knowledge",
        perm: Perm::Read,
        description: "Search a knowledge base; returns the best matching passages.",
        schema: || {
            obj(
                json!({
                    "knowledge_base_id": { "type": "string" },
                    "query": { "type": "string" },
                    "top_k": { "type": "integer", "minimum": 1, "maximum": 10, "default": 3 }
                }),
                &["knowledge_base_id", "query"],
            )
        },
    },
    Tool {
        name: "live_status",
        perm: Perm::Read,
        description: "Calls in progress right now (in a menu, waiting, talking to staff or AI) \
            and each staff member's state and calls today.",
        schema: || obj(json!({}), &[]),
    },
    Tool {
        name: "list_ivr_menus",
        perm: Perm::Read,
        description: "The organisation's phone menus (press 1/2/3) and where each key goes.",
        schema: || obj(json!({}), &[]),
    },
    Tool {
        name: "get_usage",
        perm: Perm::Manage,
        description: "Wallet balance or credit, rates, and this month's charges by call type.",
        schema: || obj(json!({}), &[]),
    },
];

/// JSON-RPC error codes.
const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;

fn rpc_ok(id: &Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn rpc_err(id: &Value, code: i64, message: impl Into<String>) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message.into() } })
}

/// `POST /mcp`.
pub async fn post(
    State(state): State<AppState>,
    p: Principal,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !origin_ok(&state, &headers) {
        return (StatusCode::FORBIDDEN, "origin not allowed").into_response();
    }
    let msg: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => {
            return Json(rpc_err(
                &Value::Null,
                PARSE_ERROR,
                format!("invalid JSON: {e}"),
            ))
            .into_response()
        }
    };
    match msg {
        Value::Array(items) if !items.is_empty() => {
            let mut out = Vec::new();
            for m in items {
                if let Some(r) = handle(&state, &p, m).await {
                    out.push(r);
                }
            }
            if out.is_empty() {
                StatusCode::ACCEPTED.into_response()
            } else {
                Json(Value::Array(out)).into_response()
            }
        }
        m => match handle(&state, &p, m).await {
            Some(r) => Json(r).into_response(),
            // A notification or a response: nothing to send back.
            None => StatusCode::ACCEPTED.into_response(),
        },
    }
}

/// `GET /mcp` and `DELETE /mcp`: no server stream and no sessions here.
pub async fn not_allowed() -> Response {
    let mut r = StatusCode::METHOD_NOT_ALLOWED.into_response();
    r.headers_mut()
        .insert("allow", HeaderValue::from_static("POST"));
    r
}

/// Browsers send `Origin`; only our own pages may (DNS-rebinding guard).
fn origin_ok(state: &AppState, headers: &HeaderMap) -> bool {
    match headers.get("origin").and_then(|v| v.to_str().ok()) {
        None => true,
        Some(o) => {
            let base = state.config.public_base_url.trim_end_matches('/');
            o == base || base.starts_with(&format!("{o}/"))
        }
    }
}

/// One JSON-RPC message. `None` for notifications and responses.
async fn handle(state: &AppState, p: &Principal, msg: Value) -> Option<Value> {
    let Some(m) = msg.as_object() else {
        return Some(rpc_err(
            &Value::Null,
            INVALID_REQUEST,
            "expected a JSON-RPC object",
        ));
    };
    let id = m.get("id").cloned();
    let Some(method) = m.get("method").and_then(Value::as_str) else {
        // A response to something we never asked: ignore.
        return id
            .is_none()
            .then(|| rpc_err(&Value::Null, INVALID_REQUEST, "missing method"));
    };
    let id = id?; // notifications (initialized, cancelled) need no reply
    let params = m.get("params").cloned().unwrap_or(Value::Null);
    Some(match method {
        "initialize" => {
            let asked = params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or("");
            let version = VERSIONS
                .iter()
                .find(|v| **v == asked)
                .unwrap_or(&VERSIONS[0]);
            rpc_ok(
                &id,
                json!({
                    "protocolVersion": version,
                    "capabilities": { "tools": { "listChanged": false } },
                    "serverInfo": { "name": "voice-agents", "title": "Voice Agents", "version": env!("CARGO_PKG_VERSION") },
                    "instructions": INSTRUCTIONS,
                }),
            )
        }
        "ping" => rpc_ok(&id, json!({})),
        "tools/list" => {
            let tools: Vec<Value> = TOOLS
                .iter()
                .filter(|t| p.can(t.perm))
                .map(|t| json!({ "name": t.name, "description": t.description, "inputSchema": (t.schema)() }))
                .collect();
            rpc_ok(&id, json!({ "tools": tools }))
        }
        "tools/call" => {
            let Some(name) = params.get("name").and_then(Value::as_str) else {
                return Some(rpc_err(&id, INVALID_PARAMS, "missing tool name"));
            };
            let Some(tool) = TOOLS.iter().find(|t| t.name == name) else {
                return Some(rpc_err(
                    &id,
                    INVALID_PARAMS,
                    format!("unknown tool: {name}"),
                ));
            };
            let args = match params.get("arguments") {
                None | Some(Value::Null) => Map::new(),
                Some(Value::Object(a)) => a.clone(),
                Some(_) => {
                    return Some(rpc_err(&id, INVALID_PARAMS, "arguments must be an object"))
                }
            };
            let result = if p.can(tool.perm) {
                call_tool(state, p, name, args).await
            } else {
                Err(format!(
                    "this key may not use {name}; it needs the {:?} scope",
                    tool.perm
                )
                .to_lowercase())
            };
            rpc_ok(&id, tool_result(result))
        }
        "resources/list" => rpc_ok(&id, json!({ "resources": [] })),
        "prompts/list" => rpc_ok(&id, json!({ "prompts": [] })),
        _ => rpc_err(&id, METHOD_NOT_FOUND, format!("unknown method: {method}")),
    })
}

/// A tool's outcome as MCP content: errors go back to the model, not as
/// protocol errors, so it can correct itself.
fn tool_result(r: Result<Value, String>) -> Value {
    match r {
        Ok(v) => {
            let mut text = serde_json::to_string_pretty(&v).unwrap_or_default();
            if text.len() > MAX_RESULT {
                let mut cut = MAX_RESULT;
                while !text.is_char_boundary(cut) {
                    cut -= 1;
                }
                text.truncate(cut);
                text.push_str("\n… (truncated)");
            }
            let structured = if v.is_object() {
                v
            } else {
                json!({ "result": v })
            };
            json!({ "content": [{ "type": "text", "text": text }], "structuredContent": structured, "isError": false })
        }
        Err(e) => json!({ "content": [{ "type": "text", "text": e }], "isError": true }),
    }
}

fn arg_str<'a>(a: &'a Map<String, Value>, k: &str) -> Result<&'a str, String> {
    a.get(k)
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| format!("`{k}` is required"))
}

fn arg_uuid(a: &Map<String, Value>, k: &str) -> Result<Uuid, String> {
    arg_str(a, k)?
        .trim()
        .parse()
        .map_err(|_| format!("`{k}` must be an id (UUID)"))
}

/// The JSON a REST handler produced, or its error message.
async fn body_of(r: impl IntoResponse) -> Result<Value, String> {
    let r = r.into_response();
    let status = r.status();
    let bytes = to_bytes(r.into_body(), 8 * 1024 * 1024)
        .await
        .map_err(|e| e.to_string())?;
    let v: Value = if bytes.is_empty() {
        json!({})
    } else {
        serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| json!({ "text": String::from_utf8_lossy(&bytes) }))
    };
    if status.is_success() {
        Ok(v)
    } else {
        let msg = v
            .pointer("/error/message")
            .and_then(Value::as_str)
            .unwrap_or("request failed");
        let code = v
            .pointer("/error/code")
            .and_then(Value::as_str)
            .unwrap_or("error");
        Err(format!("{msg} ({code}, HTTP {})", status.as_u16()))
    }
}

async fn call_tool(
    state: &AppState,
    p: &Principal,
    name: &str,
    args: Map<String, Value>,
) -> Result<Value, String> {
    let st = || State(state.clone());
    let p = || p.clone();
    match name {
        "list_agents" => body_of(agents::list_agents(st(), p()).await).await,
        "place_call" => {
            let mut headers = HeaderMap::new();
            let mut body = args.clone();
            if let Some(k) = body.remove("idempotency_key") {
                let k = k
                    .as_str()
                    .ok_or("`idempotency_key` must be a string")?
                    .to_owned();
                headers.insert(
                    "idempotency-key",
                    HeaderValue::from_str(&k).map_err(|_| "`idempotency_key` must be ASCII")?,
                );
            }
            // Only the documented fields: the REST body takes more (models,
            // voices) that an assistant should not be choosing.
            let allowed = [
                "to",
                "lead_name",
                "agent_id",
                "language",
                "greeting",
                "system_prompt",
            ];
            if let Some(k) = body.keys().find(|k| !allowed.contains(&k.as_str())) {
                return Err(format!("unknown argument `{k}`"));
            }
            let _: AgentId = AgentId(arg_uuid(&body, "agent_id")?);
            let bytes = Bytes::from(serde_json::to_vec(&body).map_err(|e| e.to_string())?);
            body_of(calls::create_call(st(), p(), headers, bytes).await).await
        }
        "get_call" => {
            let id = CallId(arg_uuid(&args, "call_id")?);
            let mut v = body_of(calls::get_call(st(), p(), Path(id)).await).await?;
            // Per-turn timings are for the dashboard's charts.
            if let Some(o) = v.as_object_mut() {
                o.remove("latency");
            }
            Ok(v)
        }
        "list_calls" => {
            let mut q = args.clone();
            q.entry("limit").or_insert(json!(20));
            let q: calls::ListQuery = serde_json::from_value(Value::Object(q))
                .map_err(|e| format!("bad arguments: {e}"))?;
            body_of(calls::list_calls(st(), p(), Query(q)).await).await
        }
        "hangup_call" => {
            let id = CallId(arg_uuid(&args, "call_id")?);
            body_of(calls::hangup_call(st(), p(), Path(id)).await).await
        }
        "list_knowledge_bases" => body_of(kb::list_kbs(st(), p()).await).await,
        "search_knowledge" => {
            let id = KbId(arg_uuid(&args, "knowledge_base_id")?);
            let top_k = args
                .get("top_k")
                .and_then(Value::as_i64)
                .unwrap_or(3)
                .clamp(1, 10);
            let body = json!({ "query": arg_str(&args, "query")?, "top_k": top_k });
            body_of(kb::search(st(), p(), Path(id), Bytes::from(body.to_string())).await).await
        }
        "live_status" => body_of(desk::live(st(), p()).await).await,
        "list_ivr_menus" => body_of(ivr::list_menus(st(), p()).await).await,
        "get_usage" => body_of(billing::summary(st(), p()).await).await,
        _ => Err(format!("unknown tool: {name}")),
    }
}
