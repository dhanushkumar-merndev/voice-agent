//! Storing knowledge base documents: the original file in object storage and
//! its row in `kb_documents`. Shared by uploads and website imports.

use common::{
    ids::{DocumentId, KbId, TenantId},
    AppError,
};

use crate::state::AppState;

/// A document to store.
pub struct NewDocument<'a> {
    /// File name shown in the dashboard (decides how it is parsed).
    pub filename: &'a str,
    /// MIME type of the original.
    pub content_type: Option<&'a str>,
    /// The original bytes.
    pub data: Vec<u8>,
    /// The web page it came from (website imports).
    pub source_url: Option<&'a str>,
}

/// Stores the original and adds a `pending` row; the caller ingests it.
pub async fn store(
    state: &AppState,
    tenant: TenantId,
    kb: KbId,
    doc: NewDocument<'_>,
) -> Result<DocumentId, AppError> {
    let id = DocumentId::new();
    let key = format!("tenants/{tenant}/kb/{kb}/{id}/{}", doc.filename);
    let size = doc.data.len() as i64;
    state
        .storage
        .put(
            &key,
            doc.data,
            doc.content_type.unwrap_or("application/octet-stream"),
        )
        .await?;
    let inserted = sqlx::query(
        "INSERT INTO kb_documents (id, tenant_id, kb_id, filename, content_type, size_bytes, storage_key, status, source_url) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, 'pending', $8)",
    )
    .bind(id.0)
    .bind(tenant.0)
    .bind(kb.0)
    .bind(doc.filename)
    .bind(doc.content_type)
    .bind(size)
    .bind(&key)
    .bind(doc.source_url)
    .execute(&state.db)
    .await;
    if let Err(e) = inserted {
        remove_file(state, Some(&key)).await;
        return Err(e.into());
    }
    Ok(id)
}

/// A page address without `http(s)://` and `www.`: the same page is one
/// page whichever of those it was imported under.
pub fn same_page_key(url: &str) -> String {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or(url);
    rest.strip_prefix("www.").unwrap_or(rest).to_owned()
}

/// Deletes the documents imported from `source_url` into `kb`, ignoring
/// `http(s)` and `www.`, except `keep` (the fresh copy, removed only once
/// it is ready so a failed import never loses the old page). Returns how
/// many were removed.
pub async fn remove_by_source(
    state: &AppState,
    kb: KbId,
    source_url: &str,
    keep: Option<DocumentId>,
) -> Result<usize, AppError> {
    let keys: Vec<(Option<String>,)> = sqlx::query_as(
        "DELETE FROM kb_documents WHERE kb_id = $1 AND source_url IS NOT NULL \
           AND regexp_replace(source_url, '^https?://(www\\.)?', '') = $2 \
           AND ($3::uuid IS NULL OR id <> $3) RETURNING storage_key",
    )
    .bind(kb.0)
    .bind(same_page_key(source_url))
    .bind(keep.map(|k| k.0))
    .fetch_all(&state.db)
    .await?;
    for (key,) in &keys {
        remove_file(state, key.as_deref()).await;
    }
    Ok(keys.len())
}

/// Deletes a stored original; a failure only leaves an orphaned object.
pub async fn remove_file(state: &AppState, key: Option<&str>) {
    if let Some(key) = key {
        if let Err(e) = state.storage.delete(key).await {
            tracing::warn!(error = %e, "could not delete knowledge base file");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::same_page_key;

    #[test]
    fn one_page_under_any_scheme_or_www() {
        let k = same_page_key("https://chefpy.com/menus.php");
        for u in [
            "http://chefpy.com/menus.php",
            "https://www.chefpy.com/menus.php",
            "http://www.chefpy.com/menus.php",
        ] {
            assert_eq!(same_page_key(u), k, "{u}");
        }
        assert_ne!(same_page_key("https://chefpy.com/menus.php?x=1"), k);
        assert_ne!(same_page_key("https://shop.chefpy.com/menus.php"), k);
    }
}
