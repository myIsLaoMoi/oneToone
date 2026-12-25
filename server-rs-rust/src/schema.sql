CREATE TABLE IF NOT EXISTS transfer (
    id             TEXT PRIMARY KEY,
    code           TEXT NOT NULL,
    token          TEXT NOT NULL UNIQUE,
    sender_key     TEXT NOT NULL,
    receiver_key   TEXT,
    transport      TEXT NOT NULL DEFAULT 'pending',
    status         TEXT NOT NULL DEFAULT 'waiting',
    created_at     REAL NOT NULL,
    code_expires_at REAL NOT NULL,
    expires_at     REAL NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_transfer_code ON transfer(code);
CREATE INDEX IF NOT EXISTS idx_transfer_expires ON transfer(expires_at);

CREATE TABLE IF NOT EXISTS file (
    transfer_id TEXT NOT NULL,
    idx         INTEGER NOT NULL,
    name        TEXT NOT NULL,
    size        INTEGER NOT NULL,
    mime        TEXT NOT NULL DEFAULT '',
    received    INTEGER NOT NULL DEFAULT 0,
    sha256      TEXT,
    status      TEXT NOT NULL DEFAULT 'pending',
    PRIMARY KEY (transfer_id, idx)
);
