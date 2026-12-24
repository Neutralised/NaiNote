-- NaiNote Server Schema v1 (PostgreSQL 18; cloud export tables deferred to dedicated export PR)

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

CREATE UNIQUE INDEX replicas_user_note_idx
    ON replicas (user_id, doc_id)
    WHERE kind = 'note';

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
