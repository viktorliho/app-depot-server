ALTER TABLE server_settings ADD COLUMN cloud_enabled INTEGER NOT NULL DEFAULT 1 CHECK(cloud_enabled IN (0,1));
ALTER TABLE apps ADD COLUMN cloud_enabled INTEGER NOT NULL DEFAULT 1 CHECK(cloud_enabled IN (0,1));
ALTER TABLE users ADD COLUMN legacy_cloud_account INTEGER NOT NULL DEFAULT 0;
UPDATE users SET legacy_cloud_account=1;
ALTER TABLE save_grants ADD COLUMN enabled INTEGER NOT NULL DEFAULT 1 CHECK(enabled IN (0,1));
CREATE TABLE save_app_optouts (
 owner TEXT NOT NULL REFERENCES users(id), app TEXT NOT NULL REFERENCES apps(id) ON DELETE CASCADE,
 PRIMARY KEY(owner,app)
);
-- Keep the original approved scope for implicit defaults. Older Servers erased
-- disabled grants, so old accounts need review for previously offered bindings.
CREATE TABLE cloud_default_scopes (
 app TEXT NOT NULL REFERENCES apps(id) ON DELETE CASCADE, group_id TEXT NOT NULL,
 binding TEXT NOT NULL, category TEXT NOT NULL, definition TEXT NOT NULL,
 legacy INTEGER NOT NULL, release_id TEXT NOT NULL, PRIMARY KEY(app,group_id,binding,release_id)
);
INSERT OR IGNORE INTO cloud_default_scopes
 SELECT r.resource_id,g.value->>'id',b.value->>'id',g.value->>'category',b.value,1,''
 FROM declaration_revisions r JOIN apps a ON a.id=r.resource_id,
 json_each(r.data_json,'$.appDepot.userData.groups') g,json_each(CASE g.type WHEN 'object' THEN g.value END,'$.bindings') b
 WHERE r.scope='App' AND CASE b.type WHEN 'object' THEN b.value->>'status' END='approved' ORDER BY r.rowid;
INSERT OR IGNORE INTO cloud_default_scopes
 SELECT rel.app_id,o.value->>'groupId',o.value->>'bindingId',g.value->>'category',o.value->'replacement',1,rel.id
 FROM declaration_revisions r JOIN releases rel ON rel.id=r.resource_id
 JOIN declaration_documents d ON d.scope='App' AND d.resource_id=rel.app_id
 JOIN declaration_revisions a ON a.id=d.revision_id,
 json_each(a.data_json,'$.appDepot.userData.groups') g, json_each(r.data_json,'$.appDepot.userDataOverrides') o
 WHERE r.scope='Release' AND CASE g.type WHEN 'object' THEN g.value->>'id' END=CASE o.type WHEN 'object' THEN o.value->>'groupId' END AND CASE o.type WHEN 'object' THEN o.value->>'$.replacement.status' END='approved' ORDER BY r.rowid;
CREATE TRIGGER cloud_default_scope_insert AFTER INSERT ON declaration_revisions
 WHEN NEW.scope='App' BEGIN
 INSERT OR IGNORE INTO cloud_default_scopes
 SELECT NEW.resource_id,g.value->>'id',b.value->>'id',g.value->>'category',b.value,0,''
 FROM json_each(NEW.data_json,'$.appDepot.userData.groups') g,json_each(CASE g.type WHEN 'object' THEN g.value END,'$.bindings') b
 WHERE CASE b.type WHEN 'object' THEN b.value->>'status' END='approved';
END;

-- A Release may be the first place a candidate is verified for an exact build.
CREATE TRIGGER cloud_release_scope_insert AFTER INSERT ON declaration_revisions
 WHEN NEW.scope='Release' BEGIN
 INSERT OR IGNORE INTO cloud_default_scopes
 SELECT rel.app_id,g.value->>'id',o.value->>'bindingId',g.value->>'category',o.value->'replacement',0,rel.id
 FROM releases rel JOIN declaration_documents d ON d.scope='App' AND d.resource_id=rel.app_id
 JOIN declaration_revisions a ON a.id=d.revision_id,
 json_each(a.data_json,'$.appDepot.userData.groups') g,
 json_each(NEW.data_json,'$.appDepot.userDataOverrides') o
 WHERE rel.id=NEW.resource_id AND CASE g.type WHEN 'object' THEN g.value->>'id' END=CASE o.type WHEN 'object' THEN o.value->>'groupId' END
 AND CASE o.type WHEN 'object' THEN o.value->>'$.replacement.status' END='approved';
END;
