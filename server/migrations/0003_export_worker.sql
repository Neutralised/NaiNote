ALTER TABLE exports
    ADD COLUMN lease_id UUID,
    ADD COLUMN lease_until TIMESTAMPTZ,
    ADD COLUMN attempts INTEGER NOT NULL DEFAULT 0,
    ADD COLUMN retry_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    ADD COLUMN last_error TEXT;

CREATE INDEX exports_claim_idx ON exports (format, retry_at, id)
    WHERE status IN ('queued', 'running');
