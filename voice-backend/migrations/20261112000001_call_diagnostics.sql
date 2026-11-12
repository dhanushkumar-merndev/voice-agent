-- The provider's own words when a call could not be placed (e.g. Plivo
-- refusing a caller ID). Shown to the platform admin on the call page.
ALTER TABLE calls ADD COLUMN error_detail text;

-- How audio flowed through the relay on a staff call (lost frames, gaps),
-- so audio quality can be checked without reading logs.
ALTER TABLE calls ADD COLUMN relay_stats jsonb;
