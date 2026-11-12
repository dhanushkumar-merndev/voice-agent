-- Set while a finished call's after-call work (transcription, lead
-- extraction, review) runs; the charge waits for it so it includes that cost.
ALTER TABLE calls ADD COLUMN postcall_pending BOOLEAN NOT NULL DEFAULT false;
