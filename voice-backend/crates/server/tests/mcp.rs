//! MCP server at `/mcp`: handshake, tool list by key scope, tool calls
//! scoped to the key's organisation, and protocol edge cases.
//! Requires Docker (or TEST_DATABASE_URL). No provider or Plivo calls.

#![allow(clippy::unwrap_used, clippy::expect_used, missing_docs)]

mod support;

use axum::{http::StatusCode, Router};
use serde_json::{json, Value};
use support::{call, login, start};

async fn rpc(app: &Router, key: &str, method: &str, params: Value) -> Value {
    let (status, body) = call(
        app,
        "POST",
        "/mcp",
        Some(key),
        &[("accept", "application/json, text/event-stream")],
        Some(json!({ "jsonrpc": "2.0", "id": 7, "method": method, "params": params })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{method}: {body}");
    assert_eq!(body["id"], 7);
    body
}

async fn tool(app: &Router, key: &str, name: &str, args: Value) -> (bool, Value, String) {
    let body = rpc(
        app,
        key,
        "tools/call",
        json!({ "name": name, "arguments": args }),
    )
    .await;
    let r = &body["result"];
    let text = r["content"][0]["text"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    (
        r["isError"].as_bool().unwrap(),
        r["structuredContent"].clone(),
        text,
    )
}

async fn org(app: &Router, owner: &str, slug: &str) -> String {
    let (status, body) = call(
        app,
        "POST",
        "/v1/admin/orgs",
        Some(owner),
        &[],
        Some(json!({
            "name": slug,
            "slug": slug,
            "admin": { "username": format!("{slug}-admin"), "display_name": slug, "password": "org-pass-123" }
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let (_, body) = login(app, &format!("{slug}-admin"), "org-pass-123").await;
    body["token"].as_str().unwrap().to_owned()
}

async fn key(app: &Router, admin: &str, scopes: Value) -> String {
    let (status, body) = call(
        app,
        "POST",
        "/v1/api-keys",
        Some(admin),
        &[],
        Some(json!({ "name": "mcp", "scopes": scopes })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    body["key"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn mcp_tools_scoped_by_key_and_org() {
    let h = start().await;
    let app = &h.app;
    let (_, body) = login(app, "owner", "owner-pass-1").await;
    let owner = body["token"].as_str().unwrap().to_owned();
    let acme = org(app, &owner, "acme").await;
    let beta = org(app, &owner, "beta").await;
    let reader = key(app, &acme, json!(["read"])).await;
    let caller = key(app, &acme, json!(["read", "call"])).await;
    let manager = key(app, &acme, json!(["read", "call", "manage"])).await;
    let outsider = key(app, &beta, json!(["read", "call"])).await;

    let (status, agent) = call(
        app,
        "POST",
        "/v1/agents",
        Some(&acme),
        &[],
        Some(json!({ "name": "Front desk", "prompt": "You answer questions." })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{agent}");
    let agent_id = agent["id"].as_str().unwrap().to_owned();
    let (status, kb) = call(
        app,
        "POST",
        "/v1/knowledge-bases",
        Some(&acme),
        &[],
        Some(json!({ "name": "FAQ" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{kb}");
    let kb_id = kb["id"].as_str().unwrap().to_owned();

    // --- handshake ------------------------------------------------------------
    let init = rpc(
        app,
        &reader,
        "initialize",
        json!({ "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "test", "version": "1" } }),
    )
    .await;
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
    assert!(init["result"]["capabilities"]["tools"].is_object());
    assert_eq!(init["result"]["serverInfo"]["name"], "voice-agents");
    let unknown_version = rpc(
        app,
        &reader,
        "initialize",
        json!({ "protocolVersion": "1999-01-01" }),
    )
    .await;
    assert_eq!(unknown_version["result"]["protocolVersion"], "2025-11-25");

    let (status, _) = call(
        app,
        "POST",
        "/mcp",
        Some(&reader),
        &[],
        Some(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "notifications get 202");
    assert_eq!(
        rpc(app, &reader, "ping", json!({})).await["result"],
        json!({})
    );
    assert_eq!(
        rpc(app, &reader, "nope", json!({})).await["error"]["code"],
        -32601
    );

    // --- tools offered depend on the key's scopes -----------------------------
    let names = |b: &Value| -> Vec<String> {
        b["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_owned())
            .collect()
    };
    let read_tools = names(&rpc(app, &reader, "tools/list", json!({})).await);
    assert!(read_tools.contains(&"get_call".to_owned()));
    assert!(!read_tools.contains(&"place_call".to_owned()));
    assert!(!read_tools.contains(&"get_usage".to_owned()));
    let call_tools = names(&rpc(app, &caller, "tools/list", json!({})).await);
    assert!(call_tools.contains(&"place_call".to_owned()));
    assert!(
        names(&rpc(app, &manager, "tools/list", json!({})).await).contains(&"get_usage".to_owned())
    );
    let list = rpc(app, &caller, "tools/list", json!({})).await;
    for t in list["result"]["tools"].as_array().unwrap() {
        assert_eq!(t["inputSchema"]["type"], "object", "{t}");
    }

    // --- reads, scoped to the organisation ------------------------------------
    let (err, agents, _) = tool(app, &reader, "list_agents", json!({})).await;
    assert!(!err);
    assert_eq!(agents["agents"][0]["id"], agent_id.as_str());
    let (err, other, _) = tool(app, &outsider, "list_agents", json!({})).await;
    assert!(!err);
    assert_eq!(
        other["agents"].as_array().map(Vec::len),
        Some(0),
        "beta sees no acme agents"
    );

    let (err, _, text) = tool(
        app,
        &outsider,
        "search_knowledge",
        json!({ "knowledge_base_id": kb_id, "query": "hours" }),
    )
    .await;
    assert!(
        err,
        "another organisation's knowledge base is not found: {text}"
    );
    let (err, kbs, _) = tool(app, &reader, "list_knowledge_bases", json!({})).await;
    assert!(!err);
    assert_eq!(kbs["knowledge_bases"][0]["id"], kb_id.as_str());

    let (err, calls, _) = tool(
        app,
        &reader,
        "list_calls",
        json!({ "direction": "inbound" }),
    )
    .await;
    assert!(!err);
    assert!(calls["calls"].is_array());
    let (err, _, text) = tool(app, &reader, "list_calls", json!({ "limit": "many" })).await;
    assert!(err, "bad arguments come back as a tool error: {text}");
    let (err, _, text) = tool(
        app,
        &reader,
        "get_call",
        json!({ "call_id": "00000000-0000-7000-8000-000000000000" }),
    )
    .await;
    assert!(err && text.contains("404"), "{text}");
    let (err, _, text) = tool(app, &reader, "get_call", json!({})).await;
    assert!(err && text.contains("call_id"), "{text}");
    let (err, live, _) = tool(app, &reader, "live_status", json!({})).await;
    assert!(!err && live["calls"].is_array() && live["staff"].is_array());
    let (err, menus, _) = tool(app, &reader, "list_ivr_menus", json!({})).await;
    assert!(!err && menus["menus"].is_array());
    let (err, usage, _) = tool(app, &manager, "get_usage", json!({})).await;
    assert!(!err && usage["rates"].is_object(), "{usage}");

    // --- permissions per tool -------------------------------------------------
    let place = json!({ "to": "+919800000123", "lead_name": "Ravi", "agent_id": agent_id });
    let (err, _, text) = tool(app, &reader, "place_call", place.clone()).await;
    assert!(err && text.contains("may not use place_call"), "{text}");
    let (err, _, text) = tool(app, &reader, "get_usage", json!({})).await;
    assert!(err, "{text}");
    let (err, _, text) = tool(
        app,
        &caller,
        "place_call",
        json!({ "to": "+919800000123", "lead_name": "R", "agent_id": agent_id, "llm_model": "x" }),
    )
    .await;
    assert!(
        err && text.contains("llm_model"),
        "only documented arguments: {text}"
    );
    // No Plivo in tests: the call is refused before anything is spent.
    let (err, _, text) = tool(app, &caller, "place_call", place).await;
    assert!(err, "{text}");
    let (err, _, text) = tool(
        app,
        &outsider,
        "place_call",
        json!({ "to": "+919800000123", "lead_name": "R", "agent_id": agent_id }),
    )
    .await;
    assert!(err, "another organisation's agent cannot be used: {text}");

    // --- transport edges ------------------------------------------------------
    let (status, _) = call(
        app,
        "POST",
        "/mcp",
        None,
        &[],
        Some(json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" })),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = call(app, "GET", "/mcp", Some(&reader), &[], None).await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    let (status, _) = call(
        app,
        "POST",
        "/mcp",
        Some(&reader),
        &[("origin", "https://evil.example")],
        Some(json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, batch) = call(
        app,
        "POST",
        "/mcp",
        Some(&reader),
        &[],
        Some(json!([
            { "jsonrpc": "2.0", "id": 1, "method": "ping" },
            { "jsonrpc": "2.0", "method": "notifications/initialized" },
            { "jsonrpc": "2.0", "id": 2, "method": "tools/list" }
        ])),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(batch.as_array().map(Vec::len), Some(2), "{batch}");
}
