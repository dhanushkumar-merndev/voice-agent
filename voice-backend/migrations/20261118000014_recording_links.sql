-- How long a call recording link in a shared lead PDF keeps working, per
-- organisation (0 = no links). Links are signed, not stored: shortening
-- this also ends links already handed out.
ALTER TABLE tenants
    ADD COLUMN recording_link_hours INTEGER NOT NULL DEFAULT 24
        CHECK (recording_link_hours BETWEEN 0 AND 720);
