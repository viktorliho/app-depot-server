CREATE TABLE save_grants (
    owner TEXT NOT NULL REFERENCES users(id), app TEXT NOT NULL REFERENCES apps(id) ON DELETE CASCADE,
    group_id TEXT NOT NULL, binding TEXT NOT NULL, format TEXT NOT NULL, scope TEXT NOT NULL,
    PRIMARY KEY(owner,app,group_id,binding)
);
CREATE TABLE save_streams (
    id TEXT PRIMARY KEY, owner TEXT NOT NULL REFERENCES users(id), app TEXT NOT NULL REFERENCES apps(id) ON DELETE RESTRICT,
    group_id TEXT NOT NULL, format TEXT NOT NULL, head TEXT,
    UNIQUE(owner,app,group_id,format)
);
CREATE TABLE save_blobs (
    owner TEXT NOT NULL REFERENCES users(id), digest TEXT NOT NULL, bytes BLOB NOT NULL,
    PRIMARY KEY(owner,digest)
);
CREATE TABLE save_uploads (
    id TEXT PRIMARY KEY, stream TEXT NOT NULL REFERENCES save_streams(id) ON DELETE CASCADE,
    request_key TEXT NOT NULL, fingerprint TEXT NOT NULL, plan TEXT NOT NULL, inventory TEXT NOT NULL,
    deleted TEXT NOT NULL, base TEXT, device TEXT NOT NULL, reserved INTEGER NOT NULL,
    expires INTEGER NOT NULL, result TEXT, UNIQUE(stream,request_key)
);
CREATE TABLE save_revisions (
    id TEXT PRIMARY KEY, stream TEXT NOT NULL REFERENCES save_streams(id) ON DELETE CASCADE,
    parent TEXT, observed_head TEXT, restored_from TEXT, device TEXT, created INTEGER NOT NULL DEFAULT(unixepoch()),
    plan TEXT NOT NULL, inventory TEXT NOT NULL, deleted TEXT NOT NULL, snapshot TEXT NOT NULL,
    conflict INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX save_history ON save_revisions(stream,created);
CREATE TABLE save_receipts (
    stream TEXT NOT NULL REFERENCES save_streams(id) ON DELETE CASCADE,
    key TEXT NOT NULL, fingerprint TEXT NOT NULL, result TEXT NOT NULL, expires INTEGER NOT NULL,
    PRIMARY KEY(stream,key)
);
CREATE TRIGGER save_account_delete BEFORE UPDATE OF status ON users
WHEN NEW.status='deleted' AND EXISTS(SELECT 1 FROM save_streams WHERE owner=NEW.id)
BEGIN SELECT RAISE(ABORT,'delete personal cloud data first'); END;
