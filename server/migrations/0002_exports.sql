-- A full unique index can also back the export foreign key. Workspace rows
-- have a NULL doc_id and retain their own partial uniqueness constraint.
CREATE UNIQUE INDEX replicas_user_doc_idx ON replicas (user_id, doc_id);
DROP INDEX replicas_user_note_idx;

CREATE TABLE exports (
    id UUID PRIMARY KEY,
    user_id UUID NOT NULL,
    doc_id UUID NOT NULL,
    format TEXT NOT NULL CHECK (format IN ('pdf', 'markdown_zip')),
    status TEXT NOT NULL DEFAULT 'queued'
        CHECK (status IN ('queued', 'running', 'completed', 'failed', 'cancelled')),
    created_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    deadline TIMESTAMPTZ NOT NULL,
    title TEXT,
    version JSONB,
    snapshot BYTEA CHECK (octet_length(snapshot) > 0),
    error_code TEXT,
    object_key TEXT UNIQUE,
    size_bytes BIGINT CHECK (size_bytes > 0),
    sha256 BYTEA CHECK (octet_length(sha256) = 32),
    expires_at TIMESTAMPTZ,
    FOREIGN KEY (user_id, doc_id) REFERENCES replicas (user_id, doc_id) ON DELETE CASCADE,
    UNIQUE (user_id, id),
    CHECK (num_nonnulls(title, version, snapshot) =
        CASE WHEN status IN ('queued', 'running') THEN 3 ELSE 0 END),
    CHECK ((status = 'failed') = (error_code IS NOT NULL)),
    CHECK (num_nonnulls(size_bytes, sha256, expires_at) =
        CASE WHEN status = 'completed' THEN 3 ELSE 0 END),
    -- A completed job keeps its metadata after its file expires.
    CONSTRAINT exports_object_key_status_check
        CHECK (object_key IS NULL OR status IN ('running', 'completed'))
);

CREATE INDEX exports_note_idx ON exports (user_id, doc_id);
CREATE INDEX exports_deadline_idx ON exports (deadline) WHERE status IN ('queued', 'running');
CREATE INDEX exports_expiry_idx ON exports (expires_at)
    WHERE status = 'completed' AND object_key IS NOT NULL;

CREATE TABLE export_asset_pins (
    export_id UUID NOT NULL,
    user_id UUID NOT NULL,
    hash BYTEA NOT NULL,
    object_key TEXT NOT NULL,
    PRIMARY KEY (export_id, hash),
    FOREIGN KEY (user_id, export_id) REFERENCES exports (user_id, id) ON DELETE CASCADE,
    -- Let account deletion cascade through replicas and exports before checking pins.
    FOREIGN KEY (user_id, hash) REFERENCES assets (user_id, hash)
        DEFERRABLE INITIALLY DEFERRED
);

CREATE INDEX export_asset_pins_asset_idx ON export_asset_pins (user_id, hash);

-- Both manual release and automatic collection must exclude active exports,
-- including after an edit removes the note's last reference to an original.
CREATE VIEW unpinned_assets AS
    SELECT a.* FROM assets a
    WHERE NOT EXISTS (
        SELECT 1 FROM export_asset_pins p WHERE p.user_id = a.user_id AND p.hash = a.hash
    );
