-- What a caller or staff member hears while a call connects.
ALTER TABLE tenants
    ADD COLUMN hold_sound text NOT NULL DEFAULT 'music'
        CHECK (hold_sound IN ('music', 'ringing'));
