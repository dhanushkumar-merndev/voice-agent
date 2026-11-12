-- Charges are now real cost (phone + AI providers) plus a platform fee per
-- minute, plus GST. The seeded rate card (Rs 6 / 2.5 / 1 per minute) was a
-- full price; as a fee on top of cost it would be far too high. Lower it,
-- but only where nobody has changed the seed.
UPDATE platform_settings
SET value = value || '{"ai_per_min": 1.0, "staff_per_min": 1.0, "ivr_per_min": 0.5}'::jsonb
WHERE key = 'rates'
  AND (value->>'ai_per_min')::float8 = 6
  AND (value->>'staff_per_min')::float8 = 2.5
  AND (value->>'ivr_per_min')::float8 = 1;
