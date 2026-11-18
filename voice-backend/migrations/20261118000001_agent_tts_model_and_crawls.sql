-- The TTS model an agent's chosen voice belongs to (speaker names differ
-- between models). NULL: each language's own model from voices.toml.
ALTER TABLE agents ADD COLUMN tts_model TEXT;

-- "Import from a website": one row per crawl of a site into a knowledge base.
CREATE TABLE kb_crawls (
    id             UUID PRIMARY KEY,
    tenant_id      UUID NOT NULL REFERENCES tenants (id),
    kb_id          UUID NOT NULL REFERENCES knowledge_bases (id) ON DELETE CASCADE,
    url            TEXT NOT NULL,
    max_pages      INTEGER NOT NULL CHECK (max_pages BETWEEN 1 AND 200),
    -- crawling → saving → done | failed
    status         TEXT NOT NULL DEFAULT 'crawling',
    pages_found    INTEGER NOT NULL DEFAULT 0,
    pages_saved    INTEGER NOT NULL DEFAULT 0,
    pages_skipped  INTEGER NOT NULL DEFAULT 0,
    -- [{url, reason}] for pages that were not saved (at most 50 kept)
    skipped        JSONB NOT NULL DEFAULT '[]'::jsonb,
    error          TEXT,
    created_at     TIMESTAMPTZ NOT NULL DEFAULT now(),
    finished_at    TIMESTAMPTZ
);
CREATE INDEX kb_crawls_kb_idx ON kb_crawls (kb_id, created_at DESC);

-- The web page a document was imported from; a later crawl of the same page
-- replaces it instead of adding a copy.
ALTER TABLE kb_documents ADD COLUMN source_url TEXT;
CREATE INDEX kb_documents_source_idx ON kb_documents (kb_id, source_url) WHERE source_url IS NOT NULL;

-- The TTS voice list read from Sarvam's public docs (refreshed daily), added
-- to config/tts_voices.toml so new voices appear without a code change.
CREATE TABLE tts_voice_sync (
    model       TEXT PRIMARY KEY,
    speakers    TEXT[] NOT NULL,
    fetched_at  TIMESTAMPTZ NOT NULL DEFAULT now()
);
