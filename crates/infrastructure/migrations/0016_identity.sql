-- Old keys remain consumed. A retry cannot recreate an account after a rename.
UPDATE idempotency_bindings SET input_hash='retired-before-m16' WHERE action='CreateUser';
UPDATE idempotency_tombstones SET input_hash='retired-before-m16' WHERE action='CreateUser';

INSERT INTO instance_meta(key,value) VALUES ('server_id',
 lower(hex(randomblob(4))||'-'||hex(randomblob(2))||'-4'||substr(hex(randomblob(2)),2)||'-'||
 substr('89ab',1+(random() & 3),1)||substr(hex(randomblob(2)),2)||'-'||hex(randomblob(6))));

ALTER TABLE users ADD COLUMN username_key TEXT;
ALTER TABLE users ADD COLUMN display_name TEXT NOT NULL DEFAULT '';
ALTER TABLE users ADD COLUMN status TEXT NOT NULL DEFAULT 'active' CHECK(status IN ('active','disabled','deleted'));
ALTER TABLE users ADD COLUMN created_at INTEGER;
ALTER TABLE users ADD COLUMN modified_at INTEGER;
UPDATE users SET display_name=username, modified_at=unixepoch();
-- Ambiguous legacy names retain exact-case login until an administrator renames them.
CREATE TEMP TABLE normalized_users AS
 SELECT id, lower(trim(username, char(9,10,11,12,13,32,133,160,5760,
 8192,8193,8194,8195,8196,8197,8198,8199,8200,8201,8202,8232,8233,8239,8287,12288))) AS name_key
 FROM users;
CREATE INDEX temp.normalized_names ON normalized_users(name_key);
UPDATE users SET username_key=(SELECT name_key FROM normalized_users WHERE id=users.id)
 WHERE id IN (SELECT min(id) FROM normalized_users WHERE length(name_key) BETWEEN 1 AND 64
 AND name_key NOT GLOB '*[^A-Za-z0-9_.-]*' GROUP BY name_key HAVING count(*)=1);
DROP TABLE normalized_users;
CREATE UNIQUE INDEX users_normalized ON users(username_key);

ALTER TABLE browser_sessions ADD COLUMN session_id TEXT;
ALTER TABLE browser_sessions ADD COLUMN created_at INTEGER;
ALTER TABLE browser_sessions ADD COLUMN last_seen INTEGER;
UPDATE browser_sessions SET session_id=lower(hex(randomblob(16))),created_at=expires_at-43200,last_seen=expires_at-43200;
CREATE UNIQUE INDEX browser_session_public_id ON browser_sessions(session_id);
CREATE TABLE device_sessions(
 id TEXT PRIMARY KEY, verifier TEXT NOT NULL UNIQUE, user_id TEXT NOT NULL REFERENCES users(id),
 device_id TEXT NOT NULL, name TEXT NOT NULL, client TEXT NOT NULL, platform TEXT NOT NULL,
 created_at INTEGER NOT NULL, last_seen INTEGER NOT NULL, expires_at INTEGER NOT NULL
);
CREATE INDEX device_sessions_owner ON device_sessions(user_id);
CREATE TABLE device_authorizations(
 device_id TEXT NOT NULL, verifier TEXT PRIMARY KEY, code_verifier TEXT NOT NULL UNIQUE, name TEXT NOT NULL, client TEXT NOT NULL, platform TEXT NOT NULL,
 state TEXT NOT NULL CHECK(state IN ('pending','approved','denied','used')), user_id TEXT REFERENCES users(id),
 expires_at INTEGER NOT NULL, next_poll INTEGER NOT NULL
);
CREATE TABLE security_events(id INTEGER PRIMARY KEY AUTOINCREMENT, at INTEGER NOT NULL DEFAULT(unixepoch()), event TEXT NOT NULL, actor TEXT, subject TEXT);
CREATE TRIGGER bound_security_events AFTER INSERT ON security_events BEGIN
 DELETE FROM security_events WHERE id <= NEW.id-2048;
END;
CREATE TRIGGER users_keep_admin BEFORE UPDATE OF status,server_admin ON users
 WHEN OLD.status='active' AND OLD.server_admin AND (NEW.status!='active' OR NOT NEW.server_admin)
 AND NOT EXISTS(SELECT 1 FROM users WHERE id!=OLD.id AND server_admin AND status='active')
 BEGIN SELECT RAISE(ABORT,'last_active_admin'); END;
CREATE TRIGGER users_keep_identity BEFORE DELETE ON users BEGIN SELECT RAISE(ABORT,'retain_user_uuid'); END;
CREATE TRIGGER users_revoke_credentials AFTER UPDATE OF status,password_hash ON users
 WHEN NEW.status!='active' OR OLD.password_hash!=NEW.password_hash BEGIN
 DELETE FROM browser_sessions WHERE user_id=NEW.id;
 DELETE FROM device_sessions WHERE user_id=NEW.id;
 DELETE FROM device_authorizations WHERE user_id=NEW.id;
 UPDATE users SET token_hash=NULL,token_issued_at=NULL WHERE id=NEW.id;
END;

CREATE TABLE library_preferences (
 user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
 app_id TEXT NOT NULL REFERENCES apps(id) ON DELETE CASCADE,
 favorite INTEGER NOT NULL CHECK(favorite IN (0,1)),
 hidden INTEGER NOT NULL CHECK(hidden IN (0,1)),
 PRIMARY KEY(user_id,app_id),
 CHECK(favorite OR hidden)
) WITHOUT ROWID;
