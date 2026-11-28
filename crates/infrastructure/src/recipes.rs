use crate::catalog::{etag, CatalogError};
use app_depot_application::{may_read_catalog, Principal};
use app_depot_domain::recipe::{self, Collision, Copy, Launch, RecipeError, RecipeV1, Selector};
use serde::{Deserialize, Serialize};
use sqlx::{Row, Sqlite, SqliteConnection, SqlitePool, Transaction};
use std::collections::{btree_map::Entry, BTreeMap, BTreeSet};

const MAX_ENTRIES: usize = 50_000;

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Lock {
    #[serde(skip)]
    pub captured_at: Option<i64>,
    #[serde(skip)]
    pub published: bool,
    #[serde(skip)]
    pub pinned: bool,
    #[serde(skip)]
    pub candidate: bool,
    version: u32,
    app_id: String,
    release_id: String,
    platform: String,
    releases: BTreeMap<String, LockedRelease>,
    files: BTreeMap<String, File>,
    directories: BTreeSet<String>,
    launch: Launch,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct LockedRelease {
    app_id: String,
    version: Option<String>,
    dependencies: BTreeMap<String, String>,
    artifacts: BTreeMap<String, String>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct File {
    pub(crate) association_id: String,
    pub(crate) artifact_id: String,
    pub(crate) file_id: Option<String>,
    pub(crate) sha256: String,
    pub(crate) size: i64,
    pub(crate) executable: bool,
}

#[derive(Default)]
pub(crate) struct Layout {
    pub(crate) entries: BTreeMap<String, Option<File>>,
}

impl Layout {
    fn insert(
        &mut self,
        path: String,
        file: Option<File>,
        collision: Collision,
    ) -> Result<(), RecipeError> {
        if !recipe::path(&path) {
            return Err(RecipeError::Source);
        }
        if let Some(prior) = self.entries.get(&path) {
            return if prior.is_some()
                && file.is_some()
                && matches!(collision, Collision::ReplaceFile)
            {
                self.entries.insert(path, file);
                Ok(())
            } else if prior.is_none() && file.is_none() {
                Ok(())
            } else {
                Err(RecipeError::Collision)
            };
        }
        if let Some((parent, _)) = path.rsplit_once('/') {
            self.insert(parent.to_owned(), None, Collision::Reject)?;
        }
        if self.entries.len() >= MAX_ENTRIES {
            return Err(RecipeError::Limit);
        }
        self.entries.insert(path, file);
        Ok(())
    }

    pub(crate) fn copy(&mut self, source: &Self, op: &Copy) -> Result<(), RecipeError> {
        if !op.source.is_empty() {
            match source.entries.get(&op.source) {
                Some(Some(file)) => return self.copy_file(file.clone(), op),
                Some(None) => {}
                None => return Err(RecipeError::Source),
            }
        }
        if op.executable {
            return Err(RecipeError::Source);
        }
        if !op.destination.is_empty() {
            self.insert(op.destination.clone(), None, Collision::Reject)?;
        }
        let prefix = if op.source.is_empty() {
            String::new()
        } else {
            format!("{}/", op.source)
        };
        for (path, entry) in source.entries.range(prefix.clone()..) {
            let Some(suffix) = path.strip_prefix(&prefix) else {
                break;
            };
            let destination = if op.destination.is_empty() {
                suffix.to_owned()
            } else {
                format!("{}/{suffix}", op.destination)
            };
            self.insert(destination, entry.clone(), op.collision)?;
        }
        Ok(())
    }

    pub(crate) fn copy_file(&mut self, mut file: File, op: &Copy) -> Result<(), RecipeError> {
        file.executable |= op.executable;
        self.insert(op.destination.clone(), Some(file), op.collision)
    }
}

struct ReleaseRow {
    build_platform: Option<String>,
    app_id: String,
    owner: String,
    public: bool,
    published: bool,
    derived: bool,
    version: Option<String>,
    etag_version: i64,
}

async fn release(
    conn: &mut SqliteConnection,
    id: &str,
) -> Result<Option<ReleaseRow>, CatalogError> {
    let row = sqlx::query("SELECT r.app_id, r.build_platform, r.state, r.version, r.etag_version, a.owner_id, a.visibility, a.kind FROM releases r JOIN apps a ON a.id=r.app_id WHERE r.id=?")
        .bind(id).fetch_optional(conn).await?;
    row.map(|row| {
        Ok(ReleaseRow {
            build_platform: row.try_get("build_platform")?,
            app_id: row.try_get("app_id")?,
            owner: row.try_get("owner_id")?,
            public: row.try_get::<&str, _>("visibility")? == "Public",
            published: row.try_get::<&str, _>("state")? == "Published",
            derived: row.try_get::<&str, _>("kind")? == "derived",
            version: row.try_get("version")?,
            etag_version: row.try_get("etag_version")?,
        })
    })
    .transpose()
}

async fn definition(
    conn: &mut SqliteConnection,
    id: &str,
) -> Result<Option<RecipeV1>, CatalogError> {
    let value: Option<String> =
        sqlx::query_scalar("SELECT definition_json FROM recipes WHERE release_id=?")
            .bind(id)
            .fetch_optional(conn)
            .await?;
    value
        .map(|value| Ok(serde_json::from_str(&value)?))
        .transpose()
}

async fn anonymous_enabled(
    conn: &mut SqliteConnection,
    actor: Option<&Principal>,
) -> Result<bool, CatalogError> {
    Ok(actor.is_none()
        && sqlx::query_scalar::<_, bool>(
            "SELECT anonymous_read_enabled FROM server_settings WHERE id=1",
        )
        .fetch_one(conn)
        .await?)
}

pub async fn get(
    pool: &SqlitePool,
    actor: Option<&Principal>,
    id: &str,
) -> Result<(Option<RecipeV1>, String, bool), CatalogError> {
    let mut tx = pool.begin().await?;
    let anonymous = anonymous_enabled(&mut tx, actor).await?;
    let root = release(&mut tx, id).await?.ok_or(CatalogError::NotFound)?;
    if !root.derived
        || !may_read_catalog(actor, &root.owner, root.public && root.published, anonymous)
    {
        return Err(CatalogError::NotFound);
    }
    let recipe = definition(&mut tx, id).await?;
    if !actor.is_some_and(|actor| actor.may_manage(&root.owner)) {
        let recipe = recipe.as_ref().ok_or(RecipeError::Required)?;
        for platform in recipe.targets.keys() {
            lock_in_tx(&mut tx, actor, id, platform).await?;
        }
    }
    let candidate = !root.published
        && sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM derived_candidates WHERE release_id=?)",
        )
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
    Ok((recipe, etag("release", id, root.etag_version), candidate))
}

pub async fn put(
    pool: &SqlitePool,
    actor: &Principal,
    id: &str,
    if_match: Option<&str>,
    recipe: &RecipeV1,
) -> Result<String, CatalogError> {
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    let root = release(&mut tx, id).await?.ok_or(CatalogError::NotFound)?;
    if !root.derived || !actor.may_manage(&root.owner) {
        return Err(CatalogError::NotFound);
    }
    if root.published
        || sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM derived_candidates WHERE release_id=?)",
        )
        .bind(id)
        .fetch_one(&mut *tx)
        .await?
    {
        return Err(CatalogError::ImmutableRelease);
    }
    if if_match.ok_or(CatalogError::PreconditionRequired)? != etag("release", id, root.etag_version)
    {
        return Err(CatalogError::StaleEtag);
    }
    recipe.validate()?;
    sqlx::query("INSERT INTO recipes(release_id, definition_json) VALUES(?, ?) ON CONFLICT(release_id) DO UPDATE SET definition_json=excluded.definition_json")
        .bind(id).bind(serde_json::to_string(recipe)?).execute(&mut *tx).await?;
    sqlx::query("UPDATE releases SET etag_version=etag_version+1 WHERE id=?")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(etag("release", id, root.etag_version + 1))
}

pub async fn provenance(
    pool: &SqlitePool,
    actor: Option<&Principal>,
    id: &str,
    platform: &str,
) -> Result<serde_json::Value, CatalogError> {
    let mut tx = pool.begin().await?;
    let lock = lock_in_tx(&mut tx, actor, id, platform).await?;
    if lock.captured_at.is_none() {
        return Ok(serde_json::json!({}));
    }
    let raw: String = sqlx::query_scalar(
        "SELECT provenance_json FROM publication_locks WHERE release_id=? AND platform=?",
    )
    .bind(id)
    .bind(platform)
    .fetch_one(&mut *tx)
    .await?;
    Ok(serde_json::from_str(&raw)?)
}

pub async fn lock(
    pool: &SqlitePool,
    actor: Option<&Principal>,
    id: &str,
    platform: &str,
) -> Result<Lock, CatalogError> {
    let mut tx = pool.begin().await?;
    lock_in_tx(&mut tx, actor, id, platform).await
}

pub(crate) async fn lock_in_tx(
    conn: &mut SqliteConnection,
    actor: Option<&Principal>,
    id: &str,
    platform: &str,
) -> Result<Lock, CatalogError> {
    let anonymous = anonymous_enabled(conn, actor).await?;
    let root = release(conn, id).await?.ok_or(CatalogError::NotFound)?;
    if !root.derived
        || !may_read_catalog(actor, &root.owner, root.public && root.published, anonymous)
    {
        return Err(CatalogError::NotFound);
    }
    if let Some(lock) = stored(conn, actor, anonymous, id, platform).await? {
        return Ok(lock);
    }
    let recipe = definition(conn, id).await?.ok_or(RecipeError::Required)?;
    let mut lock = resolve(conn, (actor, anonymous), id, &root, &recipe, platform, true).await?;
    lock.published = root.published;
    Ok(lock)
}

async fn stored(
    conn: &mut SqliteConnection,
    actor: Option<&Principal>,
    anonymous: bool,
    id: &str,
    platform: &str,
) -> Result<Option<Lock>, CatalogError> {
    let Some((data, captured, origin)) = sqlx::query_as::<_, (String, i64, String)>(
        "SELECT lock_json,captured_at,origin FROM publication_locks WHERE release_id=? AND platform=?",
    )
    .bind(id)
    .bind(platform)
    .fetch_optional(&mut *conn)
    .await?
    else {
        return Ok(None);
    };
    let mut lock: Lock = serde_json::from_str(&data)?;
    for dependency in lock.releases.keys().filter(|k| k.as_str() != id) {
        let row = release(conn, dependency)
            .await?
            .ok_or(RecipeError::Unavailable)?;
        if !row.published || !may_read_catalog(actor, &row.owner, row.public, anonymous) {
            return Err(RecipeError::Unavailable.into());
        }
    }
    lock.captured_at = Some(captured);
    lock.pinned = origin == "operator-pin";
    lock.candidate = origin == "candidate";
    lock.published = !lock.candidate;
    Ok(Some(lock))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Preview {
    files: BTreeSet<String>,
    launch_candidates: BTreeSet<String>,
    directories: BTreeSet<String>,
}

pub async fn preview(
    pool: &SqlitePool,
    actor: &Principal,
    id: &str,
    platform: &str,
    recipe: &RecipeV1,
) -> Result<Preview, CatalogError> {
    let mut tx = pool.begin().await?;
    let root = release(&mut tx, id).await?.ok_or(CatalogError::NotFound)?;
    if !root.derived || !actor.may_manage(&root.owner) {
        return Err(CatalogError::NotFound);
    }
    if root.published {
        return Err(CatalogError::ImmutableRelease);
    }
    let result = resolve(
        &mut tx,
        (Some(actor), false),
        id,
        &root,
        recipe,
        platform,
        false,
    )
    .await?;
    let launch_candidates = result
        .files
        .iter()
        .filter(|(_, file)| can_launch(platform, file))
        .map(|(path, _)| path.clone())
        .collect();
    Ok(Preview {
        launch_candidates,
        files: result.files.into_keys().collect(),
        directories: result.directories,
    })
}

// Exclude only the identity of the new root. All transitive dependency IDs, file
// identities, paths, modes and launch semantics participate in candidate review.
fn plan_fingerprint(lock: &Lock) -> Result<String, CatalogError> {
    use sha2::{Digest, Sha256};
    let dependencies: BTreeMap<_, _> = lock
        .releases
        .iter()
        .filter(|(id, _)| **id != lock.release_id)
        .map(|(id, node)| (id, (&node.app_id, &node.dependencies, &node.artifacts)))
        .collect();
    let content = (
        &lock.platform,
        &lock.releases[&lock.release_id].dependencies,
        dependencies,
        &lock.files,
        &lock.directories,
        &lock.launch,
    );
    Ok(format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&content)?)
    ))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Candidate {
    pub release_id: Option<String>,
    pub status: &'static str,
    pub lock: Lock,
}

pub async fn candidate(
    pool: &SqlitePool,
    actor: &Principal,
    source: &str,
    platform: &str,
    prepare: bool,
) -> Result<Candidate, CatalogError> {
    let mut tx = pool
        .begin_with(if prepare { "BEGIN IMMEDIATE" } else { "BEGIN" })
        .await?;
    let root = release(&mut tx, source)
        .await?
        .ok_or(CatalogError::NotFound)?;
    if !root.derived || !root.published || !actor.may_manage(&root.owner) {
        return Err(CatalogError::NotFound);
    }
    if prepare && !sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM users WHERE id=? AND status='active' AND (server_admin OR (publish_permission AND id=?)))")
        .bind(&actor.id).bind(&root.owner).fetch_one(&mut *tx).await? {return Err(CatalogError::Forbidden);}
    let recipe = definition(&mut tx, source)
        .await?
        .ok_or(RecipeError::Required)?;
    let lock = resolve(
        &mut tx,
        (Some(actor), false),
        source,
        &root,
        &recipe,
        platform,
        true,
    )
    .await?;
    let fingerprint = plan_fingerprint(&lock)?;
    let baseline = stored(&mut tx, Some(actor), false, source, platform)
        .await?
        .ok_or(CatalogError::Conflict)?;
    if plan_fingerprint(&baseline)? == fingerprint {
        return Ok(Candidate {
            release_id: Some(source.into()),
            status: "current",
            lock: baseline,
        });
    }
    let template: String =
        sqlx::query_scalar("SELECT template_id FROM derived_candidates WHERE release_id=?")
            .bind(source)
            .fetch_optional(&mut *tx)
            .await?
            .unwrap_or_else(|| source.into());
    if let Some((id,state)) = sqlx::query_as::<_,(String,String)>("SELECT r.id,r.state FROM derived_candidates c JOIN releases r ON r.id=c.release_id WHERE c.template_id=? AND c.platform=? AND c.fingerprint=?")
        .bind(&template).bind(platform).bind(&fingerprint).fetch_optional(&mut *tx).await? {
        let existing = lock_in_tx(&mut tx,Some(actor),&id,platform).await?;
        return Ok(Candidate{release_id:Some(id),status:if state=="Published" {"published"} else {"prepared"},lock:existing});
    }
    if !prepare {
        return Ok(Candidate {
            release_id: None,
            status: "available",
            lock,
        });
    }
    let id = uuid::Uuid::new_v4().to_string();
    let version = lock.releases[source]
        .dependencies
        .values()
        .filter_map(|dep| lock.releases[dep].version.as_deref())
        .collect::<Vec<_>>()
        .join(" + ");
    sqlx::query("INSERT INTO releases(id,app_id,build_platform,version) VALUES(?,?,?,?)")
        .bind(&id)
        .bind(&root.app_id)
        .bind(platform)
        .bind(version)
        .execute(&mut *tx)
        .await?;
    crate::catalog::create_initial_declaration(&mut tx, "Release", &id).await?;
    let data: String = sqlx::query_scalar("SELECT r.data_json FROM declaration_documents d JOIN declaration_revisions r ON r.id=d.revision_id WHERE d.scope='Release' AND d.resource_id=?").bind(source).fetch_one(&mut *tx).await?;
    let mut data: serde_json::Value = serde_json::from_str(&data)?;
    data["appDepot"]["platforms"] = serde_json::json!([platform]);
    crate::declarations::append(&mut tx, "Release", &id, &data).await?;
    let mut recipe = recipe;
    recipe.targets.retain(|p, _| p == platform);
    let used: BTreeSet<_> = recipe.targets[platform]
        .operations
        .iter()
        .map(|op| op.dependency.as_str())
        .collect();
    recipe
        .dependencies
        .retain(|name, _| used.contains(name.as_str()));
    sqlx::query("INSERT INTO recipes(release_id,definition_json) VALUES(?,?)")
        .bind(&id)
        .bind(serde_json::to_string(&recipe)?)
        .execute(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO derived_candidates(release_id,app_id,template_id,platform,fingerprint) VALUES(?,?,?,?,?)")
        .bind(&id).bind(&root.app_id).bind(template).bind(platform).bind(fingerprint).execute(&mut *tx).await?;
    persist_locks(&mut tx, actor, &id, "candidate").await?;
    let lock = lock_in_tx(&mut tx, Some(actor), &id, platform).await?;
    tx.commit().await?;
    Ok(Candidate {
        release_id: Some(id),
        status: "prepared",
        lock,
    })
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Tracking {
    pub enabled: bool,
    pub automatic_publication: bool,
}

pub async fn tracking(
    pool: &SqlitePool,
    actor: &Principal,
    id: &str,
    platform: &str,
    update: Option<Tracking>,
) -> Result<(Tracking, String), CatalogError> {
    let mut tx = pool
        .begin_with(if update.is_some() {
            "BEGIN IMMEDIATE"
        } else {
            "BEGIN"
        })
        .await?;
    let root = release(&mut tx, id).await?.ok_or(CatalogError::NotFound)?;
    if !root.derived || !root.published || !actor.may_publish(&root.owner) {
        return Err(CatalogError::NotFound);
    }
    if let Some(policy) = update {
        if policy.enabled {
            stored(&mut tx, Some(actor), false, id, platform)
                .await?
                .ok_or(CatalogError::Conflict)?;
            sqlx::query("INSERT INTO derived_tracking(release_id,platform,actor,automatic) VALUES(?,?,?,?) ON CONFLICT(release_id,platform) DO UPDATE SET actor=excluded.actor,automatic=excluded.automatic,next_check=0,status='queued'")
                .bind(id).bind(platform).bind(&actor.id).bind(policy.automatic_publication).execute(&mut *tx).await?;
        } else {
            sqlx::query("DELETE FROM derived_tracking WHERE release_id=? AND platform=?")
                .bind(id)
                .bind(platform)
                .execute(&mut *tx)
                .await?;
        }
    }
    let data = sqlx::query_as::<_, (bool, String)>(
        "SELECT automatic,status FROM derived_tracking WHERE release_id=? AND platform=?",
    )
    .bind(id)
    .bind(platform)
    .fetch_optional(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(match data {
        Some((automatic_publication, status)) => (
            Tracking {
                enabled: true,
                automatic_publication,
            },
            status,
        ),
        None => (
            Tracking {
                enabled: false,
                automatic_publication: false,
            },
            "disabled".into(),
        ),
    })
}

pub async fn observe_one(pool: &SqlitePool) -> Result<(), CatalogError> {
    let item=sqlx::query("SELECT t.release_id,t.platform,t.automatic,u.id,u.username,u.status,u.server_admin,u.publish_permission FROM derived_tracking t JOIN users u ON u.id=t.actor WHERE next_check<=unixepoch() ORDER BY next_check,t.release_id,t.platform LIMIT 1")
        .fetch_optional(pool).await?;
    let Some(item) = item else { return Ok(()) };
    let id: String = item.try_get("release_id")?;
    let target: String = item.try_get("platform")?;
    let actor = Principal {
        id: item.try_get("id")?,
        username: item.try_get("username")?,
        server_admin: item.try_get("server_admin")?,
        publish_permission: item.try_get("publish_permission")?,
    };
    let automatic: bool = item.try_get("automatic")?;
    let result: Result<&str, CatalogError> = async {
        if item.try_get::<&str, _>("status")? != "active" || !actor.may_create_app() {
            return Err(CatalogError::Forbidden);
        }
        let item = candidate(pool, &actor, &id, &target, automatic).await?;
        if automatic && item.status == "prepared" {
            let candidate_id = item.release_id.ok_or(CatalogError::Conflict)?;
            let (_, version) =
                crate::catalog::get_release(pool, Some(&actor), &candidate_id).await?;
            crate::catalog::publish_tracked(
                pool,
                &actor,
                &id,
                &target,
                &candidate_id,
                &etag("release", &candidate_id, version),
            )
            .await?;
            return Ok("published");
        }
        Ok(item.status)
    }
    .await;
    let status = match result {
        Ok(status) => status,
        Err(CatalogError::Forbidden | CatalogError::NotFound) => "permission required",
        Err(_) => "component check failed",
    };
    sqlx::query("UPDATE derived_tracking SET next_check=unixepoch()+86400,status=? WHERE release_id=? AND platform=? AND actor=? AND automatic=?")
        .bind(status).bind(id).bind(target).bind(actor.id).bind(automatic).execute(pool).await?;
    Ok(())
}

pub(crate) async fn validate_publication(
    tx: &mut Transaction<'_, Sqlite>,
    actor: &Principal,
    id: &str,
) -> Result<(), CatalogError> {
    if let Some(platform) = sqlx::query_scalar::<_, String>(
        "SELECT platform FROM derived_candidates WHERE release_id=?",
    )
    .bind(id)
    .fetch_optional(&mut **tx)
    .await?
    {
        let lock = stored(tx, Some(actor), false, id, &platform)
            .await?
            .ok_or(RecipeError::Required)?;
        if !lock.candidate {
            return Err(CatalogError::Conflict);
        }
        sqlx::query("UPDATE publication_locks SET origin='publication', captured_at=unixepoch(), actor_id=? WHERE release_id=? AND origin='candidate'")
            .bind(&actor.id).bind(id).execute(&mut **tx).await?;
        return Ok(());
    }
    persist_locks(tx, actor, id, "publication").await
}

pub async fn pin_legacy(
    pool: &SqlitePool,
    actor: &Principal,
    id: &str,
) -> Result<(), CatalogError> {
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    let root = release(&mut tx, id).await?.ok_or(CatalogError::NotFound)?;
    if !root.derived || !actor.may_publish(&root.owner) {
        return Err(CatalogError::NotFound);
    }
    if !root.published {
        return Err(CatalogError::Conflict);
    }
    let origin: Option<String> =
        sqlx::query_scalar("SELECT origin FROM publication_locks WHERE release_id=? LIMIT 1")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?;
    match origin.as_deref() {
        None => persist_locks(&mut tx, actor, id, "operator-pin").await?,
        Some("operator-pin") => (),
        _ => return Err(CatalogError::Conflict),
    }
    tx.commit().await?;
    Ok(())
}

async fn persist_locks(
    tx: &mut Transaction<'_, Sqlite>,
    actor: &Principal,
    id: &str,
    origin: &str,
) -> Result<(), CatalogError> {
    let root = release(tx, id).await?.ok_or(CatalogError::NotFound)?;
    let recipe = definition(tx, id).await?.ok_or(RecipeError::Required)?;
    recipe.validate()?;
    for platform in recipe.targets.keys() {
        let lock = resolve(tx, (Some(actor), false), id, &root, &recipe, platform, true).await?;
        let expected: Option<String> =
            sqlx::query_scalar("SELECT fingerprint FROM derived_candidates WHERE release_id=?")
                .bind(id)
                .fetch_optional(&mut **tx)
                .await?;
        if let Some(expected) = expected {
            if plan_fingerprint(&lock)? != expected {
                return Err(CatalogError::Conflict);
            }
        }
        let mut provenance = BTreeMap::new();
        for node in lock.releases.values() {
            for association in node.artifacts.keys() {
                let data: Option<String> = sqlx::query_scalar("SELECT json_extract(r.data_json,'$.appDepot.store') FROM declaration_documents d JOIN declaration_revisions r ON r.id=d.revision_id WHERE d.scope='Association' AND d.resource_id=?")
                    .bind(association).fetch_optional(&mut **tx).await?.flatten();
                if let Some(data) = data {
                    provenance.insert(
                        association,
                        serde_json::from_str::<serde_json::Value>(&data)?,
                    );
                }
            }
        }
        sqlx::query("INSERT INTO publication_locks(release_id,platform,definition_json,lock_json,origin,actor_id,provenance_json) VALUES(?,?,?,?,?,?,?)")
            .bind(id).bind(platform).bind(serde_json::to_string(&recipe)?).bind(serde_json::to_string(&lock)?).bind(origin).bind(&actor.id).bind(serde_json::to_string(&provenance)?).execute(&mut **tx).await?;
        for dep in lock.releases.keys().filter(|k| k.as_str() != id) {
            sqlx::query("INSERT OR IGNORE INTO publication_dependencies(owner_release,dependency_release) VALUES(?,?)")
                .bind(id).bind(dep).execute(&mut **tx).await?;
        }
    }
    Ok(())
}

async fn resolve(
    conn: &mut SqliteConnection,
    access: (Option<&Principal>, bool),
    id: &str,
    root: &ReleaseRow,
    definition: &RecipeV1,
    platform: &str,
    check_launch: bool,
) -> Result<Lock, CatalogError> {
    let (actor, anonymous) = access;
    let mut resolver = Resolver {
        conn,
        actor,
        anonymous,
        platform,
        active: BTreeSet::new(),
        selected: BTreeMap::new(),
        releases: BTreeMap::new(),
        work: 0,
    };
    let layout = resolver
        .assembly(id, root, definition, check_launch)
        .await?;
    let mut files = BTreeMap::new();
    let mut directories = BTreeSet::new();
    for (path, entry) in layout.entries {
        if let Some(file) = entry {
            files.insert(path, file);
        } else {
            directories.insert(path);
        }
    }
    Ok(Lock {
        captured_at: None,
        pinned: false,
        candidate: false,
        published: false,
        version: 1,
        app_id: root.app_id.clone(),
        release_id: id.to_owned(),
        platform: platform.to_owned(),
        releases: resolver.releases,
        files,
        directories,
        launch: definition.targets[platform].launch.clone(),
    })
}

// Calculate the number of active derived nodes along the deepest frozen branch.
// Memoization keeps shared subgraphs bounded by the lock graph size.
fn frozen_depth<'a>(
    id: &'a str,
    nodes: &'a BTreeMap<String, LockedRelease>,
    memo: &mut BTreeMap<&'a str, usize>,
    remaining: usize,
) -> Result<usize, RecipeError> {
    if let Some(depth) = memo.get(id) {
        return if *depth <= remaining {
            Ok(*depth)
        } else {
            Err(RecipeError::Limit)
        };
    }
    let node = nodes.get(id).ok_or(RecipeError::Unavailable)?;
    if node.dependencies.is_empty() {
        return Ok(0);
    }
    let budget = remaining.checked_sub(1).ok_or(RecipeError::Limit)?;
    let mut depth = 1;
    for dep in node.dependencies.values() {
        depth = depth.max(1 + frozen_depth(dep, nodes, memo, budget)?);
    }
    memo.insert(id, depth);
    Ok(depth)
}

struct Resolver<'a> {
    conn: &'a mut SqliteConnection,
    actor: Option<&'a Principal>,
    anonymous: bool,
    platform: &'a str,
    active: BTreeSet<String>,
    selected: BTreeMap<String, String>,
    releases: BTreeMap<String, LockedRelease>,
    work: usize,
}

impl Resolver<'_> {
    fn spend(&mut self, amount: usize) -> Result<(), RecipeError> {
        self.work += amount;
        if self.work > 4 * MAX_ENTRIES {
            return Err(RecipeError::Limit);
        }
        Ok(())
    }

    fn record_dependency(
        &mut self,
        app_id: &str,
        id: &str,
        row: &ReleaseRow,
    ) -> Result<(), RecipeError> {
        if self.selected.get(app_id).is_some_and(|prior| prior != id) {
            return Err(RecipeError::Conflict);
        }
        if self.selected.len() >= 128 && !self.selected.contains_key(app_id) {
            return Err(RecipeError::Limit);
        }
        self.selected.insert(app_id.to_owned(), id.to_owned());
        self.releases
            .entry(id.to_owned())
            .or_insert_with(|| LockedRelease {
                app_id: app_id.to_owned(),
                version: row.version.clone(),
                dependencies: BTreeMap::new(),
                artifacts: BTreeMap::new(),
            });
        Ok(())
    }

    async fn assembly(
        &mut self,
        id: &str,
        row: &ReleaseRow,
        recipe: &RecipeV1,
        check_launch: bool,
    ) -> Result<Layout, CatalogError> {
        recipe.validate()?;
        if row
            .build_platform
            .as_deref()
            .is_some_and(|p| p != self.platform)
        {
            return Err(RecipeError::Platform.into());
        }
        if self.active.len() >= 16 {
            return Err(RecipeError::Limit.into());
        }
        self.active.insert(row.app_id.clone());
        self.record_dependency(&row.app_id, id, row)?;
        let target = recipe
            .targets
            .get(self.platform)
            .ok_or(RecipeError::Platform)?;
        let mut layout = Layout::default();
        let mut sources = BTreeMap::new();
        self.spend(target.operations.len())?;
        for op in &target.operations {
            let key = (&op.dependency, &op.association_id, &op.association_label);
            if let Entry::Vacant(entry) = sources.entry(key) {
                let dep = &recipe.dependencies[&op.dependency];
                if self.active.contains(&dep.app_id) {
                    return Err(RecipeError::Cycle.into());
                }
                // Gate even channel lookup on the dependency App's ACL.
                let access = sqlx::query("SELECT owner_id, visibility, state FROM apps WHERE id=?")
                    .bind(&dep.app_id)
                    .fetch_optional(&mut *self.conn)
                    .await?
                    .ok_or(RecipeError::Unavailable)?;
                if !may_read_catalog(
                    self.actor,
                    access.try_get("owner_id")?,
                    access.try_get::<&str, _>("visibility")? == "Public"
                        && access.try_get::<&str, _>("state")? == "Published",
                    self.anonymous,
                ) {
                    return Err(RecipeError::Unavailable.into());
                }
                let selected = match &dep.selector {
                    Selector::Latest => sqlx::query_scalar(
                        "SELECT id FROM releases WHERE app_id=? AND state='Published' AND (build_platform IS NULL OR build_platform=?) ORDER BY publication_order DESC LIMIT 1",
                    ).bind(&dep.app_id).bind(self.platform).fetch_optional(&mut *self.conn).await?.ok_or(RecipeError::Unavailable)?,
                    Selector::Release { release_id } => release_id.clone(),
                    Selector::Channel { name } => sqlx::query_scalar("SELECT release_id FROM channels WHERE app_id=? AND name=?")
                        .bind(&dep.app_id).bind(name).fetch_optional(&mut *self.conn).await?.ok_or(RecipeError::Unavailable)?,
                };
                let dependency = release(self.conn, &selected)
                    .await?
                    .filter(|row| row.app_id == dep.app_id && row.published)
                    .ok_or(RecipeError::Unavailable)?;
                if dependency
                    .build_platform
                    .as_deref()
                    .is_some_and(|p| p != self.platform)
                {
                    return Err(RecipeError::Platform.into());
                }
                if dep
                    .platforms
                    .as_ref()
                    .is_some_and(|platforms| !platforms.iter().any(|p| p == self.platform))
                {
                    return Err(RecipeError::Platform.into());
                }
                self.record_dependency(&dep.app_id, &selected, &dependency)?;
                self.releases
                    .get_mut(id)
                    .expect("registered release")
                    .dependencies
                    .insert(op.dependency.clone(), selected.clone());
                let source = if dependency.derived {
                    if op.association_id.is_some() || op.association_label.is_some() {
                        return Err(RecipeError::Association.into());
                    }
                    if let Some(child) = stored(
                        self.conn,
                        self.actor,
                        self.anonymous,
                        &selected,
                        self.platform,
                    )
                    .await?
                    {
                        frozen_depth(
                            &selected,
                            &child.releases,
                            &mut BTreeMap::new(),
                            16 - self.active.len(),
                        )?;
                        self.spend(child.files.len() + child.directories.len())?;
                        for (rid, node) in child.releases {
                            if self.active.contains(&node.app_id) {
                                return Err(RecipeError::Cycle.into());
                            }
                            if self
                                .selected
                                .get(&node.app_id)
                                .is_some_and(|old| old != &rid)
                            {
                                return Err(RecipeError::Conflict.into());
                            }
                            self.selected.insert(node.app_id.clone(), rid.clone());
                            if self.selected.len() > 128 {
                                return Err(RecipeError::Limit.into());
                            }
                            let entry = self.releases.entry(rid).or_insert_with(|| LockedRelease {
                                app_id: node.app_id,
                                version: node.version,
                                dependencies: BTreeMap::new(),
                                artifacts: BTreeMap::new(),
                            });
                            entry.dependencies.extend(node.dependencies);
                            entry.artifacts.extend(node.artifacts);
                        }
                        Source::Tree(Layout {
                            entries: child
                                .directories
                                .into_iter()
                                .map(|p| (p, None))
                                .chain(child.files.into_iter().map(|(p, f)| (p, Some(f))))
                                .collect(),
                        })
                    } else {
                        let child = definition(self.conn, &selected)
                            .await?
                            .ok_or(RecipeError::Required)?;
                        Source::Tree(
                            Box::pin(self.assembly(&selected, &dependency, &child, true)).await?,
                        )
                    }
                } else {
                    self.artifact(&selected, op).await?
                };
                entry.insert(source);
            }
            match &sources[&key] {
                Source::File(file) if op.source.is_empty() => layout.copy_file(file.clone(), op)?,
                Source::File(_) => return Err(RecipeError::Source.into()),
                Source::Tree(source) => {
                    self.spend(source.entries.len())?;
                    layout.copy(source, op)?;
                }
            }
        }
        self.active.remove(&row.app_id);
        if self.platform.starts_with("windows/") {
            let mut paths = BTreeSet::new();
            for path in layout.entries.keys() {
                if !path.split('/').all(windows_component) {
                    return Err(RecipeError::Source.into());
                }
                if !paths.insert(path.to_lowercase()) {
                    return Err(RecipeError::Collision.into());
                }
            }
        }
        if !check_launch {
            return Ok(layout);
        }
        let launch = &target.launch;
        let entry = layout
            .entries
            .get(&launch.path)
            .and_then(Option::as_ref)
            .ok_or(RecipeError::Launch)?;
        if !can_launch(self.platform, entry)
            || (!launch.working_directory.is_empty()
                && !matches!(layout.entries.get(&launch.working_directory), Some(None)))
        {
            return Err(RecipeError::Launch.into());
        }
        Ok(layout)
    }

    async fn artifact(&mut self, release_id: &str, op: &Copy) -> Result<Source, CatalogError> {
        let rows = sqlx::query(
            "SELECT x.id, x.artifact_id, a.kind, a.digest, a.size
             FROM associations x JOIN artifacts a ON a.id=x.artifact_id
             LEFT JOIN declaration_documents doc ON doc.scope='Association' AND doc.resource_id=x.id
             LEFT JOIN declaration_revisions rev ON rev.id=doc.revision_id
             WHERE x.release_id=? AND (? IS NULL OR x.id=?)
             AND (? IS NULL OR (json_type(rev.data_json, '$.appDepot.label')='text'
                  AND json_extract(rev.data_json, '$.appDepot.label')=?))
             ORDER BY x.id LIMIT 2",
        )
        .bind(release_id)
        .bind(op.association_id.as_deref())
        .bind(op.association_id.as_deref())
        .bind(op.association_label.as_deref())
        .bind(op.association_label.as_deref())
        .fetch_all(&mut *self.conn)
        .await?;
        let [row] = rows.as_slice() else {
            return Err(RecipeError::Association.into());
        };
        let id: String = row.try_get("id")?;
        let artifact_id: String = row.try_get("artifact_id")?;
        self.releases
            .get_mut(release_id)
            .expect("registered release")
            .artifacts
            .insert(id.clone(), artifact_id.clone());
        let source = artifact_source(self.conn, row, id, artifact_id).await?;
        if let Source::Tree(layout) = &source {
            self.spend(layout.entries.len())?;
        }
        Ok(source)
    }
}

pub(crate) async fn artifact_source(
    conn: &mut SqliteConnection,
    row: &sqlx::sqlite::SqliteRow,
    id: String,
    artifact_id: String,
) -> Result<Source, CatalogError> {
    if row.try_get::<&str, _>("kind")? == "File" {
        return Ok(Source::File(File {
            association_id: id,
            artifact_id,
            file_id: None,
            sha256: row.try_get("digest")?,
            size: row.try_get("size")?,
            executable: false,
        }));
    }
    let mut layout = Layout::default();
    let rows = sqlx::query("SELECT path, file_id, sha256, size, executable FROM artifact_entries WHERE artifact_id=? ORDER BY path LIMIT ?")
            .bind(&artifact_id).bind((MAX_ENTRIES + 1) as i64).fetch_all(conn).await?;
    if rows.len() > MAX_ENTRIES {
        return Err(RecipeError::Limit.into());
    }
    for row in rows {
        let sha256: Option<String> = row.try_get("sha256")?;
        let file = if let Some(sha256) = sha256 {
            Some(File {
                association_id: id.clone(),
                artifact_id: artifact_id.clone(),
                file_id: Some(row.try_get("file_id")?),
                sha256,
                size: row.try_get("size")?,
                executable: row.try_get("executable")?,
            })
        } else {
            None
        };
        // Source Artifact paths follow Tree Identity v1. Validate only paths copied to the destination.
        layout.entries.insert(row.try_get("path")?, file);
    }
    Ok(Source::Tree(layout))
}

pub(crate) enum Source {
    File(File),
    Tree(Layout),
}

fn can_launch(platform: &str, file: &File) -> bool {
    platform.starts_with("windows/") || file.executable
}

pub(crate) fn windows_component(component: &str) -> bool {
    let stem = component
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    let device = matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
        .is_some_and(|suffix| {
            matches!(
                suffix,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        });
    !device
        && !component.contains(['<', '>', '"', '|', '?', '*'])
        && !component.ends_with([' ', '.'])
}
