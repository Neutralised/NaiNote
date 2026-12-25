-- After retention ends, a completed job keeps its result metadata while the
-- object key moves to the deletion outbox. Only attached files need a sweep.
ALTER TABLE exports
    DROP CONSTRAINT exports_check3,
    ADD CONSTRAINT exports_object_key_status_check
        CHECK (object_key IS NULL OR status IN ('running', 'completed'));

DROP INDEX exports_expiry_idx;
CREATE INDEX exports_expiry_idx ON exports (expires_at)
    WHERE status = 'completed' AND object_key IS NOT NULL;
