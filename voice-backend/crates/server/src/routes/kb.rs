//! `/v1/knowledge-bases`: create, upload documents, list, search.

use axum::{
    body::Bytes,
    extract::{Multipart, Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use chrono::{DateTime, Utc};
use common::{
    ids::{DocumentId, KbId, TenantId},
    AppError, ErrorCode,
};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::{
    error::{ApiError, ApiResult},
    services::auth::Principal,
    services::{
        idempotency::{self, Begin},
        kb_docs,
        util::sha256_hex,
    },
    state::AppState,
};

/// Largest accepted upload.
pub const MAX_UPLOAD_BYTES: usize = 20 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateKb {
    name: String,
}

/// `POST /v1/knowledge-bases`.
pub async fn create_kb(
    State(state): State<AppState>,
    p: Principal,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Response> {
    let req: CreateKb = serde_json::from_slice(&body)
        .map_err(|e| AppError::bad_request(format!("invalid JSON body: {e}")))?;
    let name = req.name.trim();
    if name.is_empty() || name.chars().count() > 200 {
        return Err(ApiError(AppError::bad_request(
            "`name` must be 1-200 characters",
        )));
    }
    let claimed = match idempotency::begin(
        &state.db,
        p.tenant,
        "POST /v1/knowledge-bases",
        idempotency::header(&headers)?,
        &sha256_hex(&body),
    )
    .await?
    {
        Begin::Replay(status, body) => return Ok((status, Json(body)).into_response()),
        Begin::Fresh(k) => k,
    };
    let id = KbId::new();
    let result: Result<(DateTime<Utc>,), sqlx::Error> = sqlx::query_as(
        "INSERT INTO knowledge_bases (id, tenant_id, name) VALUES ($1, $2, $3) RETURNING created_at",
    )
    .bind(id.0)
    .bind(p.tenant.0)
    .bind(name)
    .fetch_one(&state.db)
    .await;
    match result {
        Ok((created_at,)) => {
            let body = json!({ "id": id, "name": name, "created_at": created_at });
            idempotency::finish(&state.db, claimed, StatusCode::CREATED, &body).await;
            Ok((StatusCode::CREATED, Json(body)).into_response())
        }
        Err(e) => {
            idempotency::abandon(&state.db, claimed).await;
            Err(ApiError(e.into()))
        }
    }
}

/// `GET /v1/knowledge-bases`: every knowledge base with document and chunk counts.
pub async fn list_kbs(State(state): State<AppState>, p: Principal) -> ApiResult<Json<Value>> {
    #[allow(clippy::type_complexity)]
    let rows: Vec<(uuid::Uuid, String, DateTime<Utc>, i64, i64, i64, i64, f64)> = sqlx::query_as(
        "SELECT k.id, k.name, k.created_at, \
           (SELECT count(*) FROM kb_documents d WHERE d.kb_id = k.id), \
           (SELECT count(*) FROM kb_documents d WHERE d.kb_id = k.id AND d.status = 'ready'), \
           (SELECT count(*) FROM kb_chunks c WHERE c.kb_id = k.id), \
           (SELECT COALESCE(sum(d.size_bytes), 0)::int8 FROM kb_documents d WHERE d.kb_id = k.id), \
           (SELECT COALESCE(sum(c.ai_cost_inr), 0)::float8 FROM kb_crawls c WHERE c.kb_id = k.id) \
             + (SELECT COALESCE(sum(r.cost_inr), 0)::float8 FROM kb_ai_runs r WHERE r.kb_id = k.id) \
         FROM knowledge_bases k WHERE k.tenant_id = $1 ORDER BY k.created_at DESC",
    )
    .bind(p.tenant.0)
    .fetch_all(&state.db)
    .await
    .map_err(AppError::from)?;
    Ok(Json(json!({
        "embedding_model_ready": state.kb.available(),
        "knowledge_bases": rows.iter().map(|(id, name, created, docs, ready, chunks, bytes, ai)| json!({
            "id": id, "name": name, "created_at": created, "documents": docs,
            "ready_documents": ready, "chunks": chunks, "size_bytes": bytes, "ai_cost_inr": ai,
        })).collect::<Vec<_>>(),
    })))
}

/// `DELETE /v1/knowledge-bases/{id}`: removes it with its documents, chunks
/// and stored files. Calls that used it keep their transcripts.
pub async fn delete_kb(
    State(state): State<AppState>,
    p: Principal,
    Path(kb): Path<KbId>,
) -> ApiResult<StatusCode> {
    ensure_kb(&state, p.tenant, kb).await?;
    let keys: Vec<(Option<String>,)> =
        sqlx::query_as("SELECT storage_key FROM kb_documents WHERE kb_id = $1")
            .bind(kb.0)
            .fetch_all(&state.db)
            .await
            .map_err(AppError::from)?;
    sqlx::query("DELETE FROM knowledge_bases WHERE id = $1 AND tenant_id = $2")
        .bind(kb.0)
        .bind(p.tenant.0)
        .execute(&state.db)
        .await
        .map_err(AppError::from)?;
    for (key,) in keys {
        remove_file(&state, key.as_deref()).await;
    }
    Ok(StatusCode::NO_CONTENT)
}

/// `DELETE /v1/knowledge-bases/{id}/documents/{doc}`: removes one document
/// and its chunks.
pub async fn delete_document(
    State(state): State<AppState>,
    p: Principal,
    Path((kb, doc)): Path<(KbId, DocumentId)>,
) -> ApiResult<StatusCode> {
    let key: Option<(Option<String>,)> = sqlx::query_as(
        "DELETE FROM kb_documents WHERE id = $1 AND kb_id = $2 AND tenant_id = $3 RETURNING storage_key",
    )
    .bind(doc.0)
    .bind(kb.0)
    .bind(p.tenant.0)
    .fetch_optional(&state.db)
    .await
    .map_err(AppError::from)?;
    let Some((key,)) = key else {
        return Err(ApiError(AppError::not_found("document not found")));
    };
    remove_file(&state, key.as_deref()).await;
    Ok(StatusCode::NO_CONTENT)
}

async fn remove_file(state: &AppState, key: Option<&str>) {
    kb_docs::remove_file(state, key).await;
}

pub(crate) async fn ensure_kb(
    state: &AppState,
    tenant: TenantId,
    kb: KbId,
) -> Result<(), AppError> {
    let row: Option<(uuid::Uuid,)> =
        sqlx::query_as("SELECT id FROM knowledge_bases WHERE id = $1 AND tenant_id = $2")
            .bind(kb.0)
            .bind(tenant.0)
            .fetch_optional(&state.db)
            .await?;
    row.map(|_| ())
        .ok_or_else(|| AppError::not_found("knowledge base not found"))
}

/// `POST /v1/knowledge-bases/{id}/documents` (multipart field `file`).
pub async fn upload_document(
    State(state): State<AppState>,
    p: Principal,
    Path(kb): Path<KbId>,
    headers: HeaderMap,
    mut multipart: Multipart,
) -> ApiResult<Response> {
    ensure_kb(&state, p.tenant, kb).await?;
    if !state.kb.available() {
        return Err(ApiError(AppError::new(
            ErrorCode::ProviderNotConfigured,
            "embedding model missing: run scripts/download_models.sh",
        )));
    }
    let mut file: Option<(String, Option<String>, Bytes)> = None;
    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|e| AppError::bad_request(format!("invalid multipart body: {e}")))?
    {
        if field.name() != Some("file") {
            continue;
        }
        let filename = field
            .file_name()
            .map(|f| f.rsplit(['/', '\\']).next().unwrap_or(f).to_owned())
            .filter(|f| !f.is_empty())
            .ok_or_else(|| AppError::bad_request("the `file` field needs a filename"))?;
        let content_type = field.content_type().map(str::to_owned);
        let data = field.bytes().await.map_err(|e| {
            AppError::new(
                ErrorCode::PayloadTooLarge,
                format!("could not read upload: {e}"),
            )
        })?;
        file = Some((filename, content_type, data));
        break;
    }
    let Some((filename, content_type, data)) = file else {
        return Err(ApiError(AppError::bad_request(
            "multipart field `file` is required",
        )));
    };
    kb::parse::kind_for(&filename)
        .map_err(|_| AppError::bad_request("only .txt, .md and .pdf files are supported"))?;

    let mut hash_input = filename.as_bytes().to_vec();
    hash_input.extend_from_slice(&data);
    let claimed = match idempotency::begin(
        &state.db,
        p.tenant,
        "POST /v1/knowledge-bases/documents",
        idempotency::header(&headers)?,
        &sha256_hex(&hash_input),
    )
    .await?
    {
        Begin::Replay(status, body) => return Ok((status, Json(body)).into_response()),
        Begin::Fresh(k) => k,
    };

    let stored = kb_docs::store(
        &state,
        p.tenant,
        kb,
        kb_docs::NewDocument {
            filename: &filename,
            content_type: content_type.as_deref(),
            data: data.to_vec(),
            source_url: None,
        },
    )
    .await;
    let doc = match stored {
        Ok(doc) => doc,
        Err(e) => {
            idempotency::abandon(&state.db, claimed).await;
            return Err(ApiError(e));
        }
    };

    let service = state.kb.clone();
    let name = filename.clone();
    tokio::spawn(async move {
        let _ = service
            .ingest(p.tenant, kb, doc, &name, data.to_vec())
            .await;
    });
    let body = json!({ "document_id": doc, "filename": filename, "status": "pending" });
    idempotency::finish(&state.db, claimed, StatusCode::ACCEPTED, &body).await;
    Ok((StatusCode::ACCEPTED, Json(body)).into_response())
}

/// `GET /v1/knowledge-bases/{id}/documents`.
pub async fn list_documents(
    State(state): State<AppState>,
    p: Principal,
    Path(kb): Path<KbId>,
) -> ApiResult<Json<Value>> {
    ensure_kb(&state, p.tenant, kb).await?;
    #[allow(clippy::type_complexity)]
    let rows: Vec<(
        uuid::Uuid,
        String,
        String,
        Option<String>,
        Option<i64>,
        DateTime<Utc>,
        i64,
        Option<String>,
    )> = sqlx::query_as(
        "SELECT d.id, d.filename, d.status, d.error, d.size_bytes, d.created_at, \
             (SELECT count(*) FROM kb_chunks c WHERE c.document_id = d.id), d.source_url \
             FROM kb_documents d WHERE d.kb_id = $1 ORDER BY d.created_at DESC",
    )
    .bind(kb.0)
    .fetch_all(&state.db)
    .await
    .map_err(AppError::from)?;
    Ok(Json(json!({
        "documents": rows.iter().map(|(id, filename, status, error, size, created, chunks, source)| json!({
            "id": id, "filename": filename, "status": status, "error": error,
            "size_bytes": size, "chunks": chunks, "created_at": created, "source_url": source,
        })).collect::<Vec<_>>()
    })))
}

/// Largest original file returned inline as `text` by [`get_document`].
const MAX_INLINE_TEXT_BYTES: i64 = 1024 * 1024;

/// `GET /v1/knowledge-bases/{id}/documents/{doc}`: one document with the
/// chunks the agent searches, the original text for Markdown and plain-text
/// files, and a short-lived link to the uploaded file.
pub async fn get_document(
    State(state): State<AppState>,
    p: Principal,
    Path((kb, doc)): Path<(KbId, DocumentId)>,
) -> ApiResult<Json<Value>> {
    #[allow(clippy::type_complexity)]
    let row: Option<(
        String,
        String,
        Option<String>,
        Option<String>,
        Option<i64>,
        Option<String>,
        DateTime<Utc>,
        Option<String>,
    )> = sqlx::query_as(
        "SELECT filename, status, error, content_type, size_bytes, storage_key, created_at, source_url \
         FROM kb_documents WHERE id = $1 AND kb_id = $2 AND tenant_id = $3",
    )
    .bind(doc.0)
    .bind(kb.0)
    .bind(p.tenant.0)
    .fetch_optional(&state.db)
    .await
    .map_err(AppError::from)?;
    let Some((filename, status, error, content_type, size, key, created, source_url)) = row else {
        return Err(ApiError(AppError::not_found("document not found")));
    };
    let chunks: Vec<(i32, String, i32)> = sqlx::query_as(
        "SELECT seq, content, token_count FROM kb_chunks WHERE document_id = $1 ORDER BY seq",
    )
    .bind(doc.0)
    .fetch_all(&state.db)
    .await
    .map_err(AppError::from)?;

    let lower = filename.to_ascii_lowercase();
    let is_text = lower.ends_with(".md") || lower.ends_with(".markdown") || lower.ends_with(".txt");
    let mut text = None;
    let mut file_url = None;
    if let Some(key) = key.as_deref() {
        if is_text && size.is_some_and(|s| s <= MAX_INLINE_TEXT_BYTES) {
            match state.storage.get(key).await {
                Ok(bytes) => text = Some(String::from_utf8_lossy(&bytes).into_owned()),
                Err(e) => tracing::warn!(error = %e, "could not read knowledge base file"),
            }
        }
        match state
            .storage
            .presign_get(key, std::time::Duration::from_secs(300))
            .await
        {
            Ok(url) => file_url = Some(url),
            Err(e) => tracing::warn!(error = %e, "could not sign knowledge base file link"),
        }
    }
    Ok(Json(json!({
        "id": doc.0, "filename": filename, "status": status, "error": error,
        "content_type": content_type, "size_bytes": size, "created_at": created,
        "source_url": source_url,
        "text": text,
        "file_url": file_url,
        "file_url_expires_in_secs": 300,
        "chunks": chunks.iter().map(|(seq, content, tokens)| json!({
            "seq": seq, "content": content, "tokens": tokens,
        })).collect::<Vec<_>>(),
    })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SearchReq {
    query: String,
    #[serde(default)]
    top_k: Option<i64>,
}

/// `POST /v1/knowledge-bases/{id}/search` (debug).
pub async fn search(
    State(state): State<AppState>,
    p: Principal,
    Path(kb): Path<KbId>,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    let req: SearchReq = serde_json::from_slice(&body)
        .map_err(|e| AppError::bad_request(format!("invalid JSON body: {e}")))?;
    if req.query.trim().is_empty() {
        return Err(ApiError(AppError::bad_request("`query` is required")));
    }
    ensure_kb(&state, p.tenant, kb).await?;
    let started = std::time::Instant::now();
    let hits = state
        .kb
        .search(kb, &req.query, req.top_k.unwrap_or(3))
        .await
        .map_err(|e| AppError::new(ErrorCode::ProviderNotConfigured, e.to_string()))?;
    Ok(Json(json!({
        "results": hits,
        "took_ms": started.elapsed().as_millis() as u64,
    })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CrawlReq {
    url: String,
    #[serde(default)]
    max_pages: Option<u32>,
}

/// `POST /v1/knowledge-bases/{id}/crawl` `{url, max_pages?}`: imports a
/// website's pages into the knowledge base in the background. Progress is
/// on `GET /v1/knowledge-bases/{id}/crawls`.
pub async fn start_crawl(
    State(state): State<AppState>,
    p: Principal,
    Path(kb): Path<KbId>,
    body: Bytes,
) -> ApiResult<Response> {
    let req: CrawlReq = serde_json::from_slice(&body)
        .map_err(|e| AppError::bad_request(format!("invalid JSON body: {e}")))?;
    ensure_kb(&state, p.tenant, kb).await?;
    let raw = req.url.trim();
    if raw.is_empty() || raw.len() > 2000 {
        return Err(ApiError(AppError::bad_request(
            "`url` must be a website address",
        )));
    }
    let with_scheme = if raw.contains("://") {
        raw.to_owned()
    } else {
        format!("https://{raw}")
    };
    let start = reqwest::Url::parse(&with_scheme).map_err(|_| {
        AppError::bad_request("`url` must be a website address like https://example.com")
    })?;
    crate::services::crawl::check_url(&start, state.config.crawl_private_ok())
        .map_err(AppError::bad_request)?;
    let max_pages = req
        .max_pages
        .unwrap_or(crate::services::crawl::DEFAULT_PAGES);
    if !(1..=crate::services::crawl::MAX_PAGES).contains(&max_pages) {
        return Err(ApiError(AppError::bad_request(format!(
            "`max_pages` must be 1-{}",
            crate::services::crawl::MAX_PAGES
        ))));
    }
    if !state.kb.available() {
        return Err(ApiError(AppError::new(
            ErrorCode::ProviderNotConfigured,
            "embedding model missing: run scripts/download_models.sh",
        )));
    }
    let running: Option<(uuid::Uuid,)> = sqlx::query_as(
        "SELECT id FROM kb_crawls WHERE kb_id = $1 AND status IN ('crawling', 'optimising', 'saving') LIMIT 1",
    )
    .bind(kb.0)
    .fetch_optional(&state.db)
    .await
    .map_err(AppError::from)?;
    if running.is_some() {
        return Err(ApiError(AppError::new(
            ErrorCode::Conflict,
            "a website import is already running for this knowledge base",
        )));
    }
    let id = uuid::Uuid::now_v7();
    sqlx::query(
        "INSERT INTO kb_crawls (id, tenant_id, kb_id, url, max_pages) VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(id)
    .bind(p.tenant.0)
    .bind(kb.0)
    .bind(start.as_str())
    .bind(max_pages as i32)
    .execute(&state.db)
    .await
    .map_err(AppError::from)?;
    let job = crate::services::crawl::Job {
        id,
        tenant: p.tenant,
        kb,
        start: start.clone(),
        max_pages,
    };
    tokio::spawn(crate::services::crawl::run(state.clone(), job));
    Ok((
        StatusCode::ACCEPTED,
        Json(json!({ "crawl_id": id, "url": start.as_str(), "max_pages": max_pages, "status": "crawling" })),
    )
        .into_response())
}

/// `GET /v1/knowledge-bases/{id}/crawls`: the last 10 website imports.
pub async fn list_crawls(
    State(state): State<AppState>,
    p: Principal,
    Path(kb): Path<KbId>,
) -> ApiResult<Json<Value>> {
    ensure_kb(&state, p.tenant, kb).await?;
    #[allow(clippy::type_complexity)]
    let rows: Vec<(
        uuid::Uuid,
        String,
        i32,
        String,
        i32,
        i32,
        i32,
        Value,
        Option<String>,
        DateTime<Utc>,
        Option<DateTime<Utc>>,
        i32,
        f64,
        Value,
        Value,
        Option<Value>,
    )> = sqlx::query_as(
        "SELECT id, url, max_pages, status, pages_found, pages_saved, pages_skipped, skipped, error, \
           created_at, finished_at, pages_optimised, ai_cost_inr, ai_notes, ai_pages, missing FROM kb_crawls \
           WHERE kb_id = $1 ORDER BY created_at DESC LIMIT 10",
    )
    .bind(kb.0)
    .fetch_all(&state.db)
    .await
    .map_err(AppError::from)?;
    // Every import, not only the last 10 listed.
    let (ai_total,): (f64,) = sqlx::query_as(
        "SELECT (SELECT COALESCE(sum(ai_cost_inr), 0)::float8 FROM kb_crawls WHERE kb_id = $1) \
           + (SELECT COALESCE(sum(cost_inr), 0)::float8 FROM kb_ai_runs WHERE kb_id = $1)",
    )
    .bind(kb.0)
    .fetch_one(&state.db)
    .await
    .map_err(AppError::from)?;
    type RunRow = (String, String, Option<String>, f64, DateTime<Utc>);
    let runs: Vec<RunRow> = sqlx::query_as(
        "SELECT name, result, reason, cost_inr, created_at FROM kb_ai_runs WHERE kb_id = $1 \
         ORDER BY created_at DESC LIMIT 50",
    )
    .bind(kb.0)
    .fetch_all(&state.db)
    .await
    .map_err(AppError::from)?;
    Ok(Json(json!({
        "ai_cost_total_inr": ai_total,
        "document_runs": runs.into_iter().map(|r| json!({
            "name": r.0, "result": r.1, "reason": r.2, "cost_inr": r.3, "created_at": r.4,
        })).collect::<Vec<_>>(),
        "crawls": rows.into_iter().map(|r| json!({
            "id": r.0, "url": r.1, "max_pages": r.2, "status": r.3, "pages_found": r.4,
            "pages_saved": r.5, "pages_skipped": r.6, "skipped": r.7, "error": r.8,
            "created_at": r.9, "finished_at": r.10,
            "pages_optimised": r.11, "ai_cost_inr": r.12, "ai_notes": r.13, "ai_pages": r.14, "missing": r.15,
        })).collect::<Vec<_>>(),
    })))
}

/// Source of the "Business details" document (not a web page).
fn details_source(kb: KbId) -> String {
    format!("kb-details:{}", kb.0)
}

/// The "Business details" document from typed answers.
fn details_markdown(details: &serde_json::Map<String, Value>) -> String {
    let mut md = String::from(
        "# Business details\n\nFacts the business added itself (they are not on its website).\n",
    );
    for (item, answer) in details {
        if let Some(a) = answer.as_str().map(str::trim).filter(|a| !a.is_empty()) {
            md.push_str(&format!("\n## {item}\n\n{a}\n"));
        }
    }
    md
}

/// `GET /v1/knowledge-bases/{id}/details`: the key details the latest
/// website import found missing, and the answers typed for them.
pub async fn get_details(
    State(state): State<AppState>,
    p: Principal,
    Path(kb): Path<KbId>,
) -> ApiResult<Json<Value>> {
    ensure_kb(&state, p.tenant, kb).await?;
    let (details,): (Value,) = sqlx::query_as("SELECT details FROM knowledge_bases WHERE id = $1")
        .bind(kb.0)
        .fetch_one(&state.db)
        .await
        .map_err(AppError::from)?;
    let missing: Option<(Option<Value>,)> = sqlx::query_as(
        "SELECT missing FROM kb_crawls WHERE kb_id = $1 AND status = 'done' ORDER BY created_at DESC LIMIT 1",
    )
    .bind(kb.0)
    .fetch_optional(&state.db)
    .await
    .map_err(AppError::from)?;
    Ok(Json(json!({
        "checklist": crate::services::kb_optimise::KEY_DETAILS,
        "missing": missing.and_then(|m| m.0),
        "details": details,
    })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DetailsInput {
    details: serde_json::Map<String, Value>,
}

/// `PUT /v1/knowledge-bases/{id}/details` `{details: {"Working hours":
/// "9 AM to 9 PM, every day"}}`: saves the answers and replaces the
/// "Business details" document the agent searches (removed when empty).
pub async fn put_details(
    State(state): State<AppState>,
    p: Principal,
    Path(kb): Path<KbId>,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    ensure_kb(&state, p.tenant, kb).await?;
    let req: DetailsInput = serde_json::from_slice(&body)
        .map_err(|e| ApiError(AppError::bad_request(format!("invalid JSON body: {e}"))))?;
    if req.details.len() > 30 {
        return Err(ApiError(AppError::bad_request("at most 30 details")));
    }
    let mut clean = serde_json::Map::new();
    for (item, answer) in req.details {
        let item = item.trim().to_owned();
        let Some(answer) = answer.as_str().map(|a| a.trim().to_owned()) else {
            return Err(ApiError(AppError::bad_request(format!(
                "`{item}` must be text"
            ))));
        };
        if item.is_empty() || item.chars().count() > 60 || answer.chars().count() > 1000 {
            return Err(ApiError(AppError::bad_request(
                "each detail needs a name of 1-60 characters and an answer of at most 1000",
            )));
        }
        if item
            .chars()
            .chain(answer.chars())
            .any(|c| c.is_control() && c != '\n')
        {
            return Err(ApiError(AppError::bad_request(
                "details may not contain control characters",
            )));
        }
        if !answer.is_empty() {
            clean.insert(item, Value::String(answer));
        }
    }
    sqlx::query("UPDATE knowledge_bases SET details = $2 WHERE id = $1")
        .bind(kb.0)
        .bind(Value::Object(clean.clone()))
        .execute(&state.db)
        .await
        .map_err(AppError::from)?;
    let source = details_source(kb);
    if clean.is_empty() {
        kb_docs::remove_by_source(&state, kb, &source, None).await?;
    } else {
        let data = details_markdown(&clean).into_bytes();
        let doc = kb_docs::store(
            &state,
            p.tenant,
            kb,
            kb_docs::NewDocument {
                filename: "business-details.md",
                content_type: Some("text/markdown"),
                data: data.clone(),
                source_url: Some(&source),
            },
        )
        .await?;
        state
            .kb
            .ingest(p.tenant, kb, doc, "business-details.md", data)
            .await
            .map_err(|e| {
                ApiError(AppError::Internal(format!(
                    "could not add the details: {e}"
                )))
            })?;
        kb_docs::remove_by_source(&state, kb, &source, Some(doc)).await?;
    }
    Ok(Json(json!({ "details": clean })))
}

/// `POST /v1/knowledge-bases/{id}/documents/{doc}/optimise`: the AI
/// rewrites one uploaded document into a clean note (as website imports
/// are). When the rewrite keeps every price, phone number and email, it
/// replaces the document (as `<name>.md`); otherwise the document stays as
/// it is and `reason` says why. Either way the cost is recorded.
pub async fn optimise_document(
    State(state): State<AppState>,
    p: Principal,
    Path((kb, doc)): Path<(KbId, DocumentId)>,
) -> ApiResult<Json<Value>> {
    use crate::services::kb_optimise;
    type Row = (String, String, Option<String>, Option<String>);
    let row: Option<Row> = sqlx::query_as(
        "SELECT filename, status, storage_key, source_url FROM kb_documents \
         WHERE id = $1 AND kb_id = $2 AND tenant_id = $3",
    )
    .bind(doc.0)
    .bind(kb.0)
    .bind(p.tenant.0)
    .fetch_optional(&state.db)
    .await
    .map_err(AppError::from)?;
    let Some((filename, status, key, source_url)) = row else {
        return Err(ApiError(AppError::not_found("document not found")));
    };
    if status != "ready" {
        return Err(ApiError(AppError::new(
            ErrorCode::Conflict,
            "the document is not ready yet",
        )));
    }
    if source_url
        .as_deref()
        .is_some_and(|s| s.starts_with("kb-details:"))
    {
        return Err(ApiError(AppError::bad_request(
            "business details you typed are not optimised",
        )));
    }
    let lower = filename.to_lowercase();
    let is_text = lower.ends_with(".md") || lower.ends_with(".markdown") || lower.ends_with(".txt");
    // Text files as stored; PDFs and Word files as their extracted text.
    let original = match (is_text, key.as_deref()) {
        (true, Some(key)) => {
            String::from_utf8_lossy(&state.storage.get(key).await.map_err(|e| {
                ApiError(AppError::Internal(format!(
                    "could not read the document: {e}"
                )))
            })?)
            .into_owned()
        }
        _ => {
            let chunks: Vec<(String,)> =
                sqlx::query_as("SELECT content FROM kb_chunks WHERE document_id = $1 ORDER BY seq")
                    .bind(doc.0)
                    .fetch_all(&state.db)
                    .await
                    .map_err(AppError::from)?;
            chunks
                .into_iter()
                .map(|c| c.0)
                .collect::<Vec<_>>()
                .join("\n\n")
        }
    };
    if original.trim().is_empty() {
        return Err(ApiError(AppError::bad_request(
            "the document has no text to optimise",
        )));
    }
    if original.chars().count() > kb_optimise::MAX_PAGE_CHARS {
        return Err(ApiError(AppError::bad_request(format!(
            "the document is longer than {} characters; split it into smaller files first",
            kb_optimise::MAX_PAGE_CHARS
        ))));
    }
    let r = kb_optimise::page(&state, p.tenant, &original).await;
    let result = if r.text.is_some() {
        "optimised"
    } else {
        "kept"
    };
    sqlx::query(
        "INSERT INTO kb_ai_runs (id, tenant_id, kb_id, name, result, reason, cost_inr) \
         VALUES ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(uuid::Uuid::now_v7())
    .bind(p.tenant.0)
    .bind(kb.0)
    .bind(&filename)
    .bind(result)
    .bind(&r.note)
    .bind(r.cost_inr)
    .execute(&state.db)
    .await
    .map_err(AppError::from)?;
    let Some(text) = r.text else {
        return Ok(Json(json!({
            "optimised": false,
            "reason": r.note,
            "cost_inr": r.cost_inr,
            "document_id": doc.0,
        })));
    };
    // The clean note becomes `<name>.md`; the original goes once it is ready.
    let stem = filename
        .rsplit_once('.')
        .map_or(filename.as_str(), |(s, _)| s);
    let new_name = format!("{stem}.md");
    let data = text.into_bytes();
    let new_doc = kb_docs::store(
        &state,
        p.tenant,
        kb,
        kb_docs::NewDocument {
            filename: &new_name,
            content_type: Some("text/markdown"),
            data: data.clone(),
            source_url: source_url.as_deref(),
        },
    )
    .await?;
    state
        .kb
        .ingest(p.tenant, kb, new_doc, &new_name, data)
        .await
        .map_err(|e| {
            ApiError(AppError::Internal(format!(
                "could not add the optimised note: {e}"
            )))
        })?;
    let old: Option<(Option<String>,)> = sqlx::query_as(
        "DELETE FROM kb_documents WHERE id = $1 AND kb_id = $2 RETURNING storage_key",
    )
    .bind(doc.0)
    .bind(kb.0)
    .fetch_optional(&state.db)
    .await
    .map_err(AppError::from)?;
    if let Some((key,)) = old {
        remove_file(&state, key.as_deref()).await;
    }
    Ok(Json(json!({
        "optimised": true,
        "reason": null,
        "cost_inr": r.cost_inr,
        "document_id": new_doc.0,
        "filename": new_name,
    })))
}
