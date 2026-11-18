-- Last progress of a website import: one silent for minutes belongs to a
-- server that stopped, and is closed so a new import can start.
ALTER TABLE kb_crawls ADD COLUMN updated_at TIMESTAMPTZ NOT NULL DEFAULT now();
