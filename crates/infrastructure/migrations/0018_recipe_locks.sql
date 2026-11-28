-- The absence of a snapshot on a historical publication preserves its dynamic semantics.
CREATE TABLE publication_locks (
    release_id TEXT NOT NULL REFERENCES releases(id) ON DELETE CASCADE,
    platform TEXT NOT NULL,
    origin TEXT NOT NULL CHECK(origin IN ('publication','operator-pin','candidate')),
    actor_id TEXT NOT NULL,
    captured_at INTEGER NOT NULL DEFAULT(unixepoch()),
    definition_json TEXT NOT NULL,
    lock_json TEXT NOT NULL,
    provenance_json TEXT NOT NULL,
    PRIMARY KEY(release_id, platform)
);
CREATE TABLE publication_dependencies (
    owner_release TEXT NOT NULL REFERENCES releases(id) ON DELETE CASCADE,
    dependency_release TEXT NOT NULL REFERENCES releases(id) ON DELETE RESTRICT,
    PRIMARY KEY(owner_release, dependency_release)
);
CREATE INDEX publication_dependency_retention ON publication_dependencies(dependency_release);

CREATE TABLE derived_candidates (
    release_id TEXT PRIMARY KEY REFERENCES releases(id) ON DELETE CASCADE,
    app_id TEXT NOT NULL,
    template_id TEXT NOT NULL,
    platform TEXT NOT NULL,
    fingerprint TEXT NOT NULL,
    UNIQUE(template_id, platform, fingerprint)
);

CREATE TABLE derived_tracking (
    release_id TEXT NOT NULL REFERENCES releases(id) ON DELETE CASCADE,
    platform TEXT NOT NULL,
    actor TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    automatic INTEGER NOT NULL CHECK(automatic IN (0,1)),
    next_check INTEGER NOT NULL DEFAULT 0,
    status TEXT NOT NULL DEFAULT 'queued',
    PRIMARY KEY(release_id,platform)
);
