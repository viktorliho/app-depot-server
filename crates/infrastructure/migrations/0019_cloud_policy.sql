ALTER TABLE server_settings ADD COLUMN cloud_enabled INTEGER NOT NULL DEFAULT 1 CHECK(cloud_enabled IN (0,1));
ALTER TABLE apps ADD COLUMN cloud_enabled INTEGER NOT NULL DEFAULT 1 CHECK(cloud_enabled IN (0,1));
CREATE TABLE save_app_optouts (
 owner TEXT NOT NULL REFERENCES users(id), app TEXT NOT NULL REFERENCES apps(id) ON DELETE CASCADE,
 PRIMARY KEY(owner,app)
);
CREATE TABLE save_group_optouts (
 owner TEXT NOT NULL REFERENCES users(id), app TEXT NOT NULL REFERENCES apps(id) ON DELETE CASCADE,
 group_id TEXT NOT NULL, PRIMARY KEY(owner,app,group_id)
);
