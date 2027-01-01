CREATE TABLE notes (
    id TEXT PRIMARY KEY,
    entry TEXT NOT NULL,
    pending INTEGER NOT NULL
);

CREATE TABLE records (
    id TEXT NOT NULL,
    pos INTEGER NOT NULL,
    data BLOB NOT NULL,
    size INTEGER NOT NULL,
    sha TEXT NOT NULL,
    PRIMARY KEY (id, pos)
);

CREATE TABLE workspace (
    id INTEGER PRIMARY KEY,
    data BLOB NOT NULL,
    pending INTEGER NOT NULL
);

CREATE TABLE initialized (id TEXT PRIMARY KEY);

CREATE TABLE assets (
    hash TEXT PRIMARY KEY,
    size INTEGER NOT NULL
);

CREATE TABLE asset_refs (
    id TEXT NOT NULL,
    hash TEXT NOT NULL,
    required INTEGER NOT NULL,
    PRIMARY KEY (id, hash)
);

CREATE TABLE asset_uploads (
    hash TEXT PRIMARY KEY,
    confirmed INTEGER NOT NULL DEFAULT 0,
    upload_id TEXT
);

CREATE TABLE recovery (
    id TEXT PRIMARY KEY,
    title TEXT NOT NULL,
    keep INTEGER NOT NULL
);

CREATE TABLE exports (
    id TEXT PRIMARY KEY,
    record TEXT NOT NULL
);

CREATE UNIQUE INDEX pending_export ON exports (
    json_extract(record, '$.docId'), json_extract(record, '$.format')
) WHERE json_extract(record, '$.requestId') IS NOT NULL;
