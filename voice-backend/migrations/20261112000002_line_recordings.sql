-- Recorded audio for a line of text (an IVR greeting, the wrong-key line,
-- the voicemail prompt...). Whenever the system would speak a line that
-- has a recording, it plays the recording instead of synthesizing speech.
CREATE TABLE line_recordings (
    id           UUID PRIMARY KEY,
    tenant_id    UUID NOT NULL REFERENCES tenants (id) ON DELETE CASCADE,
    -- The text, lower-cased with spaces collapsed: what is matched.
    text_key     TEXT NOT NULL,
    text         TEXT NOT NULL CHECK (length(text) BETWEEN 1 AND 1000),
    -- 8 kHz μ-law (at most 120 s, under 1 MB).
    audio        BYTEA NOT NULL,
    duration_ms  INTEGER NOT NULL,
    created_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (tenant_id, text_key)
);
