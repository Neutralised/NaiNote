-- NaiNote Server Schema v1 (PostgreSQL 18)

CREATE TABLE users (
    id UUID PRIMARY KEY,
    email TEXT NOT NULL UNIQUE,
    password_hash TEXT NOT NULL,
    quota_bytes BIGINT NOT NULL CHECK (quota_bytes >= 0),
    used_bytes BIGINT NOT NULL DEFAULT 0 CHECK (used_bytes >= 0),
    reserved_bytes BIGINT NOT NULL DEFAULT 0 CHECK (reserved_bytes >= 0),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    CHECK (used_bytes + reserved_bytes <= quota_bytes)
);

CREATE TABLE sessions (
    id UUID PRIMARY KEY,
    user_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    device_name TEXT NOT NULL,
    credential_delivery TEXT NOT NULL CHECK (credential_delivery IN ('cookie', 'token')),
    credential_hash BYTEA NOT NULL UNIQUE CHECK (octet_length(credential_hash) = 32),
    expires_at TIMESTAMPTZ NOT NULL,
    revoked_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX sessions_user_idx ON sessions (user_id);
CREATE INDEX sessions_expires_idx ON sessions (expires_at);

CREATE TABLE access_tokens (
    token_hash BYTEA PRIMARY KEY CHECK (octet_length(token_hash) = 32),
    session_id UUID NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    expires_at TIMESTAMPTZ NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX access_tokens_session_idx ON access_tokens (session_id);
CREATE INDEX access_tokens_expires_idx ON access_tokens (expires_at);

CREATE TABLE replicas (
    id UUID PRIMARY KEY,
    user_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK (kind IN ('workspace', 'note')),
    doc_id UUID,
    initialized BOOLEAN NOT NULL,
    paused BOOLEAN NOT NULL DEFAULT FALSE,
    head_position BIGINT NOT NULL DEFAULT 0 CHECK (head_position >= 0),
    version JSONB NOT NULL DEFAULT '{}'::jsonb,
    purged_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    CHECK (
        (kind = 'workspace' AND doc_id IS NULL AND purged_at IS NULL)
        OR (kind = 'note' AND doc_id IS NOT NULL)
    )
);

CREATE UNIQUE INDEX replicas_user_workspace_idx
    ON replicas (user_id)
    WHERE kind = 'workspace';

-- Also backs the exports foreign key. Workspace rows have a NULL doc_id.
CREATE UNIQUE INDEX replicas_user_doc_idx ON replicas (user_id, doc_id);

CREATE TABLE checkpoints (
    replica_id UUID PRIMARY KEY REFERENCES replicas(id) ON DELETE CASCADE,
    position BIGINT NOT NULL CHECK (position > 0),
    version JSONB NOT NULL,
    validator_version INTEGER NOT NULL,
    byte_length INTEGER NOT NULL CHECK (byte_length > 0 AND byte_length = octet_length(data)),
    sha256 BYTEA NOT NULL CHECK (octet_length(sha256) = 32),
    data BYTEA NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE updates (
    replica_id UUID NOT NULL REFERENCES replicas(id) ON DELETE CASCADE,
    position BIGINT NOT NULL CHECK (position > 0),
    byte_length INTEGER NOT NULL CHECK (byte_length > 0 AND byte_length = octet_length(data)),
    sha256 BYTEA NOT NULL CHECK (octet_length(sha256) = 32),
    data BYTEA NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (replica_id, position)
);

CREATE TABLE assets (
    user_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    hash BYTEA NOT NULL CHECK (octet_length(hash) = 32),
    object_key TEXT NOT NULL UNIQUE,
    size_bytes BIGINT NOT NULL CHECK (size_bytes > 0),
    media_type TEXT NOT NULL CHECK (
        media_type IN ('application/pdf', 'image/png', 'image/jpeg', 'image/webp')
    ),
    page_count INTEGER CHECK (page_count IS NULL OR page_count > 0),
    width INTEGER CHECK (width IS NULL OR width > 0),
    height INTEGER CHECK (height IS NULL OR height > 0),
    registered_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    protected_until TIMESTAMPTZ NOT NULL,
    PRIMARY KEY (user_id, hash)
);

CREATE INDEX assets_protected_idx ON assets (protected_until);

CREATE TABLE asset_refs (
    replica_id UUID NOT NULL REFERENCES replicas(id) ON DELETE CASCADE,
    hash BYTEA NOT NULL CHECK (octet_length(hash) = 32),
    required BOOLEAN NOT NULL,
    hidden_refs JSONB NOT NULL DEFAULT '[]'::jsonb,
    PRIMARY KEY (replica_id, hash)
);

CREATE INDEX asset_refs_hash_idx ON asset_refs (hash);

CREATE TABLE uploads (
    id UUID PRIMARY KEY,
    user_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    expected_hash BYTEA NOT NULL CHECK (octet_length(expected_hash) = 32),
    total_size BIGINT NOT NULL CHECK (total_size > 0),
    media_type TEXT NOT NULL CHECK (
        media_type IN ('application/pdf', 'image/png', 'image/jpeg', 'image/webp')
    ),
    part_size BIGINT NOT NULL CHECK (part_size > 0),
    part_count INTEGER NOT NULL CHECK (part_count > 0),
    status TEXT NOT NULL CHECK (
        status IN ('uploading', 'completing', 'verifying', 'ready', 'cancelled', 'expired', 'failed')
    ),
    staging_object_key TEXT NOT NULL,
    s3_upload_id TEXT,
    frozen_parts JSONB,
    error_code TEXT,
    error_message TEXT,
    lease_id UUID,
    lease_until TIMESTAMPTZ,
    attempt_count INTEGER NOT NULL DEFAULT 0,
    next_attempt_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    expires_at TIMESTAMPTZ NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE UNIQUE INDEX uploads_active_user_hash_idx
    ON uploads (user_id, expected_hash)
    WHERE status IN ('uploading', 'completing', 'verifying');

CREATE INDEX uploads_worker_idx
    ON uploads (status, next_attempt_at)
    WHERE status IN ('completing', 'verifying');

CREATE INDEX uploads_expires_idx
    ON uploads (expires_at)
    WHERE status IN ('uploading', 'completing', 'verifying');

CREATE TABLE upload_parts (
    upload_id UUID NOT NULL REFERENCES uploads(id) ON DELETE CASCADE,
    part_number INTEGER NOT NULL CHECK (part_number >= 1),
    expected_length BIGINT NOT NULL CHECK (expected_length > 0),
    sha256 BYTEA NOT NULL CHECK (octet_length(sha256) = 32),
    status TEXT NOT NULL CHECK (status IN ('writing', 'confirmed')),
    lease_id UUID,
    lease_until TIMESTAMPTZ,
    etag TEXT,
    attempt_object_key TEXT,
    PRIMARY KEY (upload_id, part_number)
);

CREATE TABLE idempotency_keys (
    user_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    request_id TEXT NOT NULL,
    operation TEXT NOT NULL,
    request_hash BYTEA NOT NULL CHECK (octet_length(request_hash) = 32),
    status_code SMALLINT NOT NULL,
    response_body JSONB NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    expires_at TIMESTAMPTZ NOT NULL,
    PRIMARY KEY (user_id, request_id)
);

CREATE INDEX idempotency_keys_expires_idx ON idempotency_keys (expires_at);

CREATE TABLE storage_meta (
    singleton BOOLEAN PRIMARY KEY DEFAULT TRUE CHECK (singleton),
    cluster_id UUID NOT NULL,
    bucket_id UUID,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE storage_deletions (
    id UUID PRIMARY KEY,
    user_id UUID NOT NULL,
    object_key TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('delete_object', 'abort_multipart')),
    s3_upload_id TEXT,
    upload_id UUID,
    status TEXT NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'done')),
    recheck_until TIMESTAMPTZ,
    lease_id UUID,
    lease_until TIMESTAMPTZ,
    attempt_count INTEGER NOT NULL DEFAULT 0,
    next_attempt_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    last_error TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX storage_deletions_worker_idx
    ON storage_deletions (status, next_attempt_at)
    WHERE status = 'pending';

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
    lease_id UUID,
    lease_until TIMESTAMPTZ,
    attempts INTEGER NOT NULL DEFAULT 0,
    retry_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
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
CREATE INDEX exports_claim_idx ON exports (format, retry_at, id)
    WHERE status IN ('queued', 'running');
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
