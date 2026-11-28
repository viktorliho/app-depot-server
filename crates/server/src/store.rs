use crate::auth::{authorize, ApiError, AuthState};
use app_depot_infrastructure::catalog::CatalogError;
use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
    routing::{get, post},
    Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    io::Read,
    process::{Command, Stdio},
    sync::Arc,
};
use tokio::sync::Semaphore;

const OFFICIAL: &str =
    "https://raw.githubusercontent.com/viktorliho/app-depot-server/main/store/v2";
const OFFICIAL_PUBLICATION: &str =
    "https://raw.githubusercontent.com/viktorliho/app-depot-server/main/store/v3";

fn publication(source: &str) -> &str {
    if source == OFFICIAL {
        OFFICIAL_PUBLICATION
    } else {
        source
    }
}
const LIMIT: usize = 256 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Index {
    schema: String,
    generation: i64,
    recipes: Vec<Entry>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    id: String,
    sha256: String,
}

fn invalid() -> ApiError {
    ApiError::problem(
        StatusCode::UNPROCESSABLE_ENTITY,
        "invalid_store_catalog",
        "Invalid or incompatible Store catalog",
    )
}

fn fetch(url: &str) -> Result<Vec<u8>, ApiError> {
    bounded_curl(&["--max-filesize", &LIMIT.to_string(), "--", url])
}

fn bounded_curl(args: &[&str]) -> Result<Vec<u8>, ApiError> {
    let mut child = Command::new("curl")
        .args([
            "--disable",
            "--fail",
            "--silent",
            "--proto",
            "=https",
            "--max-time",
            "20",
        ])
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|_| ApiError::server())?;
    let mut bytes = Vec::new();
    let read = child
        .stdout
        .take()
        .unwrap()
        .take((LIMIT + 1) as u64)
        .read_to_end(&mut bytes);
    let ok = child.wait().map_err(|_| ApiError::server())?.success();
    if !ok || read.is_err() || bytes.len() > LIMIT {
        return Err(ApiError::problem(
            StatusCode::BAD_GATEWAY,
            "store_source_unavailable",
            "Catalog download failed",
        ));
    }
    Ok(bytes)
}

fn digest(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Product {
    schema: String,
    id: String,
    revision: u64,
    title: String,
    summary: String,
    publisher: String,
    upstream: String,
    availability: String,
    rights: String,
    steam_id: Option<u32>,
    user_data: Option<Value>,
    #[serde(default)]
    aliases: Vec<String>,
    components: Vec<crate::store_prepare::Component>,
    builds: Vec<Build>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Build {
    platform: String,
    version: String,
    components: Vec<String>,
    prepare: Vec<crate::store_prepare::Step>,
    required: Vec<String>,
    launch: crate::store_prepare::Launch,
    #[serde(default)]
    verify_native: bool,
    #[serde(default)]
    unresolved: Vec<String>,
}
impl Product {
    fn parse(value: &Value) -> Result<Self, ApiError> {
        let p: Self = serde_json::from_value(value.clone()).map_err(|_| invalid())?;
        if let Some(data) = &p.user_data {
            app_depot_infrastructure::user_data::Manifest::parse(data)?;
        }
        let unique: HashSet<_> = p.components.iter().map(|c| &c.name).collect();
        let platforms: HashSet<_> = p.builds.iter().map(|b| &b.platform).collect();
        if p.schema != "StoreRecipeV2"
            || p.builds.is_empty()
            || p.builds.len() > 16
            || unique.len() != p.components.len()
            || unique.len() > 64
            || platforms.len() != p.builds.len()
            || p.summary.trim().is_empty()
            || p.summary.len() > 2048
            || p.publisher.trim().is_empty()
            || p.publisher.len() > 160
            || p.aliases.len() > 16
            || p.aliases
                .iter()
                .any(|v| v.trim().is_empty() || v.len() > 160 || v.chars().any(char::is_control))
            || p.steam_id == Some(0)
        {
            return Err(invalid());
        }
        for b in &p.builds {
            p.build(b)?.validate().map_err(|_| invalid())?;
        }
        if unique
            .iter()
            .any(|n| !p.builds.iter().any(|b| b.components.contains(n)))
        {
            return Err(invalid());
        }
        Ok(p)
    }
    fn build(&self, b: &Build) -> Result<Recipe, ApiError> {
        let components = b
            .components
            .iter()
            .map(|id| {
                self.components
                    .iter()
                    .find(|c| c.name == *id)
                    .cloned()
                    .ok_or_else(invalid)
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Recipe {
            schema: self.schema.clone(),
            id: self.id.clone(),
            revision: self.revision,
            title: self.title.clone(),
            upstream: self.upstream.clone(),
            availability: self.availability.clone(),
            rights: self.rights.clone(),
            platform: b.platform.clone(),
            version: b.version.clone(),
            components,
            prepare: b.prepare.clone(),
            required: b.required.clone(),
            launch: b.launch.clone(),
            verify_native: b.verify_native,
            unresolved: b.unresolved.clone(),
        })
    }
}
#[cfg(test)]
pub(super) fn verification_build(raw: &[u8], target: &str) -> Result<Recipe, ApiError> {
    let product = Product::parse(&serde_json::from_slice(raw).map_err(|_| invalid())?)?;
    product.build(
        product
            .builds
            .iter()
            .find(|b| b.platform == target)
            .ok_or_else(invalid)?,
    )
}

fn snapshot(
    base: &str,
    read: impl Fn(&str) -> Result<Vec<u8>, ApiError>,
) -> Result<(i64, String, Vec<Value>), ApiError> {
    let raw = read(&format!("{base}/catalog.json"))?;
    let index: Index = serde_json::from_slice(&raw).map_err(|_| invalid())?;
    if index.schema != "StoreCatalogV1" || index.generation < 1 || index.recipes.len() > 128 {
        return Err(invalid());
    }
    let mut ids = HashSet::new();
    let mut recipes = Vec::new();
    let mut total = 0;
    for entry in index.recipes {
        if entry.id.is_empty()
            || entry.id.len() > 128
            || !entry
                .id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-')
            || !ids.insert(entry.id.clone())
        {
            return Err(invalid());
        }
        let bytes = read(&format!("{base}/recipes/{}.json", entry.id))?;
        total += bytes.len();
        if total > 4 * 1024 * 1024 || digest(&bytes) != entry.sha256 {
            return Err(invalid());
        }
        let recipe: Value = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
        if recipe["id"] != entry.id
            || recipe["schema"] != "StoreRecipeV2"
            || recipe["revision"].as_u64().unwrap_or(0) == 0
            || !matches!(
                recipe["availability"].as_str(),
                Some("available" | "reviewRequired")
            )
        {
            return Err(invalid());
        }
        Product::parse(&recipe)?;
        recipes.push(recipe);
    }
    Ok((index.generation, digest(&raw), recipes))
}

pub(super) fn validate_local(directory: &str) -> std::io::Result<()> {
    let (generation, _, recipes) = snapshot(directory, |path| {
        let file = std::fs::File::open(path).map_err(|_| invalid())?;
        let mut bytes = Vec::new();
        file.take((LIMIT + 1) as u64)
            .read_to_end(&mut bytes)
            .map_err(|_| invalid())?;
        if bytes.len() > LIMIT {
            return Err(invalid());
        }
        Ok(bytes)
    })
    .map_err(|_| std::io::Error::other("Invalid, incompatible or unreadable Store catalog"))?;
    println!(
        "Store generation {generation}: {} compatible recipes",
        recipes.len()
    );
    Ok(())
}

#[derive(Clone)]
pub(crate) struct Store {
    auth: AuthState,
    import: crate::server_import::ImportState,
    scratch: Arc<tempfile::TempDir>,
    refresh: Arc<Semaphore>,
    base: String,
    providers: crate::enrichment::Providers,
}

async fn admin(state: &Store, headers: &HeaderMap, write: bool) -> Result<(), ApiError> {
    if !authorize(&state.auth, headers, write).await?.server_admin {
        return Err(CatalogError::Forbidden.into());
    }
    Ok(())
}

async fn list(State(state): State<Store>, headers: HeaderMap) -> Result<Json<Value>, ApiError> {
    admin(&state, &headers, false).await?;
    let cached: Option<(i64, String, Option<i64>)> =
        sqlx::query_as("SELECT generation,recipes,refreshed_at FROM store_catalogs WHERE source=?")
            .bind(&state.base)
            .fetch_optional(&state.auth.pool)
            .await
            .map_err(CatalogError::Sql)?;
    let (generation, recipes, refreshed_at) = cached.unwrap_or((0, "[]".into(), None));
    let recipes: Value = serde_json::from_str(&recipes).map_err(|_| ApiError::server())?;
    Ok(Json(
        json!({"generation":generation,"recipes":recipes,"source":publication(&state.base),"refreshedAt":refreshed_at}),
    ))
}

async fn refresh(State(state): State<Store>, headers: HeaderMap) -> Result<Json<Value>, ApiError> {
    admin(&state, &headers, true).await?;
    let permit = state.refresh.clone().try_acquire_owned().map_err(|_| {
        ApiError::problem(
            StatusCode::CONFLICT,
            "refresh_running",
            "Catalog refresh is running",
        )
    })?;
    let base = state.base.clone();
    let (generation, hash, recipes) = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        snapshot(publication(&base), fetch)
    })
    .await
    .map_err(|_| ApiError::server())??;
    let mut tx = state
        .auth
        .pool
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(CatalogError::Sql)?;
    let prior: Option<(i64, String, String)> =
        sqlx::query_as("SELECT generation,digest,recipes FROM store_catalogs WHERE source=?")
            .bind(&state.base)
            .fetch_optional(&mut *tx)
            .await
            .map_err(CatalogError::Sql)?;
    if let Some((old_generation, old_digest, old_entries)) = prior {
        if generation < old_generation || (generation == old_generation && old_digest != hash) {
            return Err(invalid());
        }
        let old: Vec<Value> = serde_json::from_str(&old_entries).map_err(|_| ApiError::server())?;
        for candidate in &recipes {
            if let Some(previous) = old.iter().find(|r| r["id"] == candidate["id"]) {
                if previous != candidate
                    && candidate["revision"].as_u64() <= previous["revision"].as_u64()
                {
                    return Err(invalid());
                }
            }
        }
    }
    sqlx::query("INSERT INTO store_catalogs(source,generation,digest,recipes,refreshed_at) VALUES(?,?,?,?,unixepoch()) ON CONFLICT(source) DO UPDATE SET generation=excluded.generation,digest=excluded.digest,recipes=excluded.recipes,refreshed_at=unixepoch()")
        .bind(&state.base).bind(generation).bind(hash).bind(json!(recipes).to_string()).execute(&mut *tx).await.map_err(CatalogError::Sql)?;
    tx.commit().await.map_err(CatalogError::Sql)?;
    list(State(state), headers).await
}

use crate::{
    import_source::ImportRoot,
    server_import::{import_store_tree, ImportState},
    store_prepare::{prepare, Recipe},
};
use app_depot_application::{upload::Target, Principal};
use app_depot_infrastructure::{catalog, installation};
use axum::extract::Path;
use sqlx::Row;

async fn cached_recipe(state: &Store, id: &str) -> Result<Value, ApiError> {
    let value:Option<String>=sqlx::query_scalar("SELECT json_each.value FROM store_catalogs,json_each(store_catalogs.recipes) WHERE source=? AND json_extract(json_each.value,'$.id')=?").bind(&state.base).bind(id).fetch_optional(&state.auth.pool).await.map_err(CatalogError::Sql)?;
    let recipe: Value =
        serde_json::from_str(&value.ok_or(CatalogError::NotFound)?).map_err(|_| invalid())?;
    if recipe["availability"] != "available" {
        return Err(ApiError::problem(
            StatusCode::CONFLICT,
            "store_rights_review",
            "Acquisition is unavailable pending recipe review",
        ));
    }
    Ok(recipe)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    platforms: Vec<String>,
}
async fn add(
    State(s): State<Store>,
    Path(id): Path<String>,
    h: HeaderMap,
    body: axum::body::Bytes,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let actor = authorize(&s.auth, &h, true).await?;
    if !actor.server_admin {
        return Err(CatalogError::Forbidden.into());
    }
    let product = Product::parse(&cached_recipe(&s, &id).await?)?;
    let selected = if body.is_empty() {
        product.builds.iter().map(|b| b.platform.clone()).collect()
    } else {
        if body.len() > 4096 {
            return Err(invalid());
        }
        serde_json::from_slice::<Selection>(&body)
            .map_err(|_| invalid())?
            .platforms
    };
    if selected.is_empty()
        || selected.len() > product.builds.len()
        || selected.iter().collect::<HashSet<_>>().len() != selected.len()
    {
        return Err(invalid());
    }
    let mut tx = s
        .auth
        .pool
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(CatalogError::Sql)?;
    let existing: Option<String> =
        sqlx::query_scalar("SELECT app FROM store_products WHERE source=? AND id=?")
            .bind(&s.base)
            .bind(&id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(CatalogError::Sql)?;
    let new = existing.is_none();
    let app = if let Some(app) = existing {
        app
    } else {
        let app = catalog::insert_app(
            &mut tx,
            &actor,
            &product.title,
            app_depot_domain::AppKind::Standard,
        )
        .await?;
        sqlx::query("INSERT INTO store_products(source,id,app) VALUES(?,?,?)")
            .bind(&s.base)
            .bind(&id)
            .bind(&app.id)
            .execute(&mut *tx)
            .await
            .map_err(CatalogError::Sql)?;
        if let Some(template) = &product.user_data {
            let provenance = json!({"source":publication(&s.base),"recipeId":id,"revision":product.revision,"digest":digest(template.to_string().as_bytes())});
            let doc = json!({"appDepot":{"userData":template,"userDataSource":provenance}});
            app_depot_infrastructure::declarations::append(&mut tx, "App", &app.id, &doc).await?;
        }
        app.id
    };
    let (enabled, automatic, hours): (bool,bool,i64) = sqlx::query_as("SELECT enabled,automatic,hours FROM store_observations WHERE source=? AND product=? ORDER BY id LIMIT 1")
        .bind(&s.base).bind(&id).fetch_optional(&mut *tx).await.map_err(CatalogError::Sql)?.unwrap_or((true,false,24));
    for target in selected {
        let build = product.build(
            product
                .builds
                .iter()
                .find(|b| b.platform == target)
                .ok_or_else(invalid)?,
        )?;
        let key = format!("{}@{}", id, target.replace('/', "-"));
        sqlx::query("INSERT INTO store_observations(source,id,product,platform,owner,recipe,app,enabled,automatic,hours) VALUES(?,?,?,?,?,?,?,?,?,?) ON CONFLICT(source,id) DO NOTHING").bind(&s.base).bind(key).bind(&id).bind(target).bind(&actor.id).bind(json!(build).to_string()).bind(&app).bind(enabled).bind(automatic).bind(hours).execute(&mut *tx).await.map_err(CatalogError::Sql)?;
    }
    tx.commit().await.map_err(CatalogError::Sql)?;
    if new {
        let service = s.providers.clone();
        let app = app.clone();
        tokio::spawn(async move {
            service
                .fill(
                    &actor,
                    &app,
                    product.steam_id,
                    &product.summary,
                    &product.publisher,
                )
                .await;
        });
    }
    Ok((StatusCode::ACCEPTED, Json(json!({"id":id,"app":app}))))
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AdoptKnowledge {
    recipe_revision: u64,
    app_revision: String,
}
async fn knowledge(
    State(s): State<Store>,
    Path(app): Path<String>,
    h: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    admin(&s, &h, false).await?;
    let row=sqlx::query("SELECT p.id,j.value FROM store_products p JOIN store_catalogs c ON c.source=p.source JOIN json_each(c.recipes) j ON json_extract(j.value,'$.id')=p.id WHERE p.app=? AND p.source=?").bind(app).bind(&s.base).fetch_optional(&s.auth.pool).await?;
    let Some(row) = row else {
        return Ok(Json(Value::Null));
    };
    let r: Value = serde_json::from_str(row.get("value")).map_err(|_| invalid())?;
    Ok(Json(if r.get("userData").is_some() {
        json!({"recipeId":row.get::<String,_>("id"),"recipeRevision":r["revision"],"source":publication(&s.base),"userData":r["userData"]})
    } else {
        Value::Null
    }))
}
async fn adopt_knowledge(
    State(s): State<Store>,
    Path(id): Path<String>,
    h: HeaderMap,
    Json(input): Json<AdoptKnowledge>,
) -> Result<Json<Value>, ApiError> {
    let actor = authorize(&s.auth, &h, true).await?;
    if !actor.server_admin {
        return Err(CatalogError::Forbidden.into());
    }
    let mut tx = s.auth.pool.begin_with("BEGIN IMMEDIATE").await?;
    crate::auth::check_current_credential(&mut tx, &s.auth, &h, &actor.id).await?;
    let row=sqlx::query("SELECT p.app,j.value,d.revision_id,v.data_json FROM store_products p JOIN store_catalogs c ON c.source=p.source JOIN json_each(c.recipes) j ON json_extract(j.value,'$.id')=p.id JOIN declaration_documents d ON d.resource_id=p.app AND d.scope='App' JOIN declaration_revisions v ON v.id=d.revision_id JOIN users u ON u.id=? AND u.status='active' AND u.server_admin WHERE p.source=? AND p.id=?").bind(&actor.id).bind(&s.base).bind(&id).fetch_optional(&mut *tx).await?.ok_or(CatalogError::NotFound)?;
    let recipe: Value = serde_json::from_str(row.get("value")).map_err(|_| invalid())?;
    let template = recipe.get("userData").ok_or(CatalogError::NotFound)?;
    app_depot_infrastructure::user_data::Manifest::parse(template)?;
    if recipe["revision"] != input.recipe_revision {
        return Err(CatalogError::StaleEtag.into());
    }
    let mut doc: Value = serde_json::from_str(row.get("data_json")).map_err(|_| invalid())?;
    let provenance = json!({"source":publication(&s.base),"recipeId":id,"revision":input.recipe_revision,"digest":digest(template.to_string().as_bytes())});
    let prior = row.get::<String, _>("revision_id");
    if doc.pointer("/appDepot/userData") == Some(template)
        && doc.pointer("/appDepot/userDataSource") == Some(&provenance)
    {
        return Ok(Json(json!({"revisionId":prior})));
    }
    if prior != input.app_revision {
        return Err(CatalogError::StaleEtag.into());
    }
    if !doc.is_object() || doc.get("appDepot").is_some_and(|v| !v.is_object()) {
        return Err(CatalogError::Conflict.into());
    }
    doc["appDepot"]["userData"] = template.clone();
    doc["appDepot"]["userDataSource"] = provenance;
    let rev = app_depot_infrastructure::declarations::append(&mut tx, "App", row.get("app"), &doc)
        .await?;
    tx.commit().await?;
    Ok(Json(json!({"revisionId":rev})))
}
async fn adopt(
    State(s): State<Store>,
    Path(id): Path<String>,
    h: HeaderMap,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    admin(&s, &h, true).await?;
    let (product, platform): (String, String) =
        sqlx::query_as("SELECT product,platform FROM store_observations WHERE source=? AND id=?")
            .bind(&s.base)
            .bind(&id)
            .fetch_optional(&s.auth.pool)
            .await
            .map_err(CatalogError::Sql)?
            .ok_or(CatalogError::NotFound)?;
    let p = Product::parse(&cached_recipe(&s, &product).await?)?;
    let recipe = json!(p.build(
        p.builds
            .iter()
            .find(|b| b.platform == platform)
            .ok_or_else(invalid)?
    )?);
    let result=sqlx::query("UPDATE store_observations SET recipe=?,pending=NULL,apply_once=0,status='Queued' WHERE source=? AND id=? AND json_extract(recipe,'$.revision')<? AND status IN ('Current','Failed','Update available')").bind(recipe.to_string()).bind(&s.base).bind(&id).bind(recipe["revision"].as_i64().ok_or_else(invalid)?).execute(&s.auth.pool).await.map_err(CatalogError::Sql)?;
    if result.rows_affected() == 0 {
        return Err(CatalogError::Conflict.into());
    }
    Ok((StatusCode::ACCEPTED, Json(json!({"id":id}))))
}
#[derive(serde::Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
struct Observation {
    id: String,
    title: String,
    product: String,
    platform: String,
    current_version: Option<String>,
    successful_check: Option<i64>,
    #[serde(serialize_with = "serialize_progress")]
    progress: Option<String>,
    revision: i64,
    app: Option<String>,
    release: Option<String>,
    enabled: bool,
    automatic: bool,
    hours: i64,
    status: String,
    last_check: Option<i64>,
    detected: Option<String>,
    error: Option<String>,
    files_done: i64,
    files_total: i64,
    bytes_done: i64,
    bytes_total: i64,
}
fn serialize_progress<S: serde::Serializer>(
    raw: &Option<String>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    let value = raw
        .as_deref()
        .map(serde_json::from_str::<Value>)
        .transpose()
        .map_err(serde::ser::Error::custom)?;
    serde::Serialize::serialize(&value, serializer)
}

async fn activity(State(state): State<Store>, headers: HeaderMap) -> Result<Json<Value>, ApiError> {
    admin(&state, &headers, false).await?;
    let rows=sqlx::query("SELECT build,title,platform,status,error,finished FROM store_activity WHERE source=? ORDER BY sequence DESC LIMIT 64").bind(&state.base).fetch_all(&state.auth.pool).await.map_err(CatalogError::Sql)?;
    Ok(Json(json!(rows.into_iter().map(|r|json!({"id":r.get::<String,_>("build"),"title":r.get::<String,_>("title"),"platform":r.get::<String,_>("platform"),"status":r.get::<String,_>("status"),"error":r.get::<Option<String>,_>("error"),"finished":r.get::<i64,_>("finished")})).collect::<Vec<_>>())))
}
async fn observed(
    State(state): State<Store>,
    headers: HeaderMap,
) -> Result<Json<Vec<Observation>>, ApiError> {
    admin(&state, &headers, false).await?;
    let rows = sqlx::query_as(
        "SELECT id,product,platform,progress,successful_check,(SELECT version FROM releases WHERE id=store_observations.release) current_version,json_extract(recipe,'$.title') title,json_extract(recipe,'$.revision') revision,
                app,release,enabled,automatic,hours,status,last_check,detected,error,files_done,files_total,bytes_done,bytes_total
                FROM store_observations WHERE source=? ORDER BY title",
    )
    .bind(&state.base)
    .fetch_all(&state.auth.pool)
    .await
    .map_err(CatalogError::Sql)?;
    Ok(Json(rows))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    enabled: bool,
    automatic: bool,
    hours: i64,
}
async fn settings(
    State(s): State<Store>,
    Path(id): Path<String>,
    h: HeaderMap,
    Json(input): Json<Settings>,
) -> Result<StatusCode, ApiError> {
    admin(&s, &h, true).await?;
    if !(1..=8760).contains(&input.hours) {
        return Err(invalid());
    }
    let result = sqlx::query(
        "UPDATE store_observations SET enabled=?,automatic=?,hours=? WHERE source=? AND (id=? OR product=?)",
    )
    .bind(input.enabled)
    .bind(input.automatic)
    .bind(input.hours)
    .bind(&s.base)
    .bind(&id)
    .bind(&id)
    .execute(&s.auth.pool)
    .await
    .map_err(CatalogError::Sql)?;
    if result.rows_affected() == 0 {
        return Err(CatalogError::NotFound.into());
    }
    Ok(StatusCode::NO_CONTENT)
}
async fn check(
    State(s): State<Store>,
    Path(id): Path<String>,
    h: HeaderMap,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    admin(&s, &h, true).await?;
    let result=sqlx::query("UPDATE store_observations SET status='Queued' WHERE source=? AND id=? AND status IN ('Queued','Current','Failed','Update available')").bind(&s.base).bind(&id).execute(&s.auth.pool).await.map_err(CatalogError::Sql)?;
    if result.rows_affected() == 0 {
        return Err(CatalogError::Conflict.into());
    }
    Ok((StatusCode::ACCEPTED, Json(json!({"id":id}))))
}
async fn apply_update(
    State(s): State<Store>,
    Path(id): Path<String>,
    h: HeaderMap,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    admin(&s, &h, true).await?;
    let result=sqlx::query("UPDATE store_observations SET status='Queued',apply_once=1 WHERE source=? AND id=? AND status='Update available'")
        .bind(&s.base).bind(&id).execute(&s.auth.pool).await.map_err(CatalogError::Sql)?;
    if result.rows_affected() == 0 {
        return Err(CatalogError::Conflict.into());
    }
    Ok((StatusCode::ACCEPTED, Json(json!({"id":id}))))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Version {
    version: String,
    sha256: String,
    bytes: u64,
}
fn github_release(selector: &crate::store_prepare::ReleaseAsset) -> Result<Value, &'static str> {
    let base = format!(
        "https://api.github.com/repos/{}/releases",
        selector.repository
    );
    for page in 1..=4 {
        let url = if selector.previews {
            format!("{base}/latest")
        } else {
            format!("{base}?per_page=8&page={page}")
        };
        let raw = fetch(&url).map_err(|_| "GitHub release discovery failed")?;
        let document: Value =
            serde_json::from_slice(&raw).map_err(|_| "Invalid GitHub release response")?;
        let releases = if selector.previews {
            vec![document]
        } else {
            document
                .as_array()
                .cloned()
                .ok_or("Invalid GitHub release list")?
        };
        let page_size = releases.len();
        for release in releases {
            let tag = release["tag_name"]
                .as_str()
                .filter(|v| !v.is_empty() && v.len() <= 80)
                .ok_or("Invalid GitHub release tag")?
                .to_ascii_lowercase();
            let preview = release["prerelease"] == true
                || ["-rc", "preview", "beta", "alpha"]
                    .iter()
                    .any(|marker| tag.contains(marker));
            if release["draft"] != true && (selector.previews || !preview) {
                return Ok(release);
            }
        }
        if page_size < 8 || selector.previews {
            break;
        }
    }
    Err("No compatible upstream release in the discovery window")
}

fn discover(
    mut recipe: Recipe,
    previous: Option<Value>,
    scratch: &std::path::Path,
) -> Result<(Recipe, Value), &'static str> {
    let mut validators = json!({});
    let mut versions = Vec::new();
    for component in &mut recipe.components {
        if component.discovery.is_none() && component.github.is_none() {
            let head = bounded_curl(&[
                "--head",
                "--location",
                "--max-redirs",
                "5",
                "--proto-redir",
                "=https",
                "--output",
                "/dev/null",
                "--write-out",
                "%header{etag}",
                "--",
                &component.url,
            ])
            .map_err(|_| "Pinned resource unavailable")?;
            let etag = std::str::from_utf8(&head)
                .map_err(|_| "Invalid upstream validator")?
                .trim();
            let identity = json!([component.url, component.sha256, etag]);
            if previous
                .as_ref()
                .is_some_and(|v| v[&component.name] != identity || !etag.starts_with('"'))
            {
                let temp = tempfile::tempdir_in(scratch)
                    .map_err(|_| "Verification staging unavailable")?;
                crate::store_prepare::download(component, &temp.path().join("verify"), |_| {})
                    .map_err(|_| "Pinned resource changed or download failed")?;
            }
            validators[&component.name] = identity;
        }
        if let Some(selector) = &component.github {
            let release = github_release(selector)?;
            let tag = release["tag_name"]
                .as_str()
                .ok_or("Missing GitHub release tag")?;
            let assets = release["assets"]
                .as_array()
                .ok_or("Missing GitHub release assets")?;
            let mut matches = assets.iter().filter(|asset| {
                asset["name"].as_str().is_some_and(|n| {
                    n.starts_with(&selector.prefix)
                        && n.ends_with(&selector.suffix)
                        && selector
                            .exclude
                            .as_ref()
                            .is_none_or(|pattern| !n.contains(pattern))
                })
            });
            let asset = matches.next().ok_or("Patch asset unavailable")?;
            if matches.next().is_some() {
                return Err("Ambiguous patch asset");
            }
            let url = asset["browser_download_url"]
                .as_str()
                .ok_or("Missing patch URL")?;
            if !url.starts_with(&format!(
                "https://github.com/{}/releases/download/",
                selector.repository
            )) {
                return Err("Unexpected patch source");
            }
            component.url = url.into();
            component.sha256 = asset["digest"]
                .as_str()
                .and_then(|v| v.strip_prefix("sha256:"))
                .ok_or("Missing upstream SHA-256")?
                .into();
            component.bytes = asset["size"].as_u64().ok_or("Missing upstream size")?;
            versions.push(tag.to_owned());
        }
        if let Some(url) = &component.discovery {
            let bytes = fetch(url).map_err(|_| "Upstream version discovery failed")?;
            let current: Version = serde_json::from_slice(&bytes)
                .map_err(|_| "Invalid upstream version descriptor")?;
            if current.version.is_empty() || current.version.len() > 80 {
                return Err("Invalid upstream version");
            }
            versions.push(current.version);
            component.sha256 = current.sha256;
            component.bytes = current.bytes;
        }
    }
    if !versions.is_empty() {
        recipe.version = versions.join("+");
    }
    recipe
        .validate()
        .map_err(|_| "Invalid upstream component")?;
    Ok((recipe, validators))
}

pub(super) fn association_metadata(source: &str, recipe: &Recipe) -> Value {
    json!({
        "appDepot": {
            "store": {
                "source": source, "recipeId": recipe.id, "revision": recipe.revision,
                "version": recipe.version, "components": recipe.components,
                "rights": recipe.rights, "upstream": recipe.upstream,"unresolved":recipe.unresolved
            },
            "entryPoints": [{
                "id":"store-launch", "target":{"type":"TreeFile","path":recipe.launch.path},
                "platforms":[recipe.platform],
                "launch":{"method":"NativePortableV1","arguments":recipe.launch.args,"workingDirectory":recipe.launch.cwd}
            }]
        }
    })
}

async fn run(s: &Store, r: sqlx::sqlite::SqliteRow) -> Result<(), String> {
    const DB: &str = "Store database operation failed";
    let id: String = r.get("id");
    let pool = &s.auth.pool;
    let actor = Principal {
        id: r.get("owner"),
        username: r.get("username"),
        server_admin: r.get("server_admin"),
        publish_permission: false,
    };
    if !actor.server_admin {
        return Err("Store owner requires Server Admin permission".into());
    }
    let recipe: Recipe =
        serde_json::from_str(&r.get::<String, _>("recipe")).map_err(|_| "Invalid stored recipe")?;
    let previous = r
        .get::<Option<String>, _>("validators")
        .map(|v| serde_json::from_str(&v))
        .transpose()
        .map_err(|_| DB)?;
    let scratch = s.scratch.clone();
    cached_recipe(s, r.get("product"))
        .await
        .map_err(|_| "Catalog entry unavailable or pending recipe review")?;
    let (recipe, validators) = if let Some(pending) = r.get::<Option<String>, _>("pending") {
        serde_json::from_str(&pending).map_err(|_| DB)?
    } else {
        tokio::task::spawn_blocking(move || discover(recipe, previous, scratch.path()))
            .await
            .map_err(|_| "Discovery worker failed")??
    };
    // A catalog description, source URL or tag can change while the pinned
    // bytes and preparation rules still describe the current installation.
    let components: Vec<_> = recipe
        .components
        .iter()
        .map(|c| (&c.name, &c.format, &c.subtree, c.bytes, &c.sha256))
        .collect();
    let inputs = (
        &recipe.platform,
        components,
        &recipe.prepare,
        &recipe.required,
        &recipe.launch,
        recipe.verify_native,
        &recipe.unresolved,
    );
    let fingerprint = digest(&serde_json::to_vec(&inputs).map_err(|_| "Invalid build inputs")?);
    let app: Option<String> = r.get("app");
    let status = if r.get::<Option<String>, _>("release").is_some()
        && r.get::<Option<String>, _>("fingerprint").as_ref() == Some(&fingerprint)
    {
        "Current"
    } else if r.get::<Option<String>, _>("release").is_some()
        && !r.get::<bool, _>("automatic")
        && !r.get::<bool, _>("apply_once")
    {
        "Update available"
    } else {
        "Preparing"
    };
    sqlx::query(
        "UPDATE store_observations SET detected=?,status=?,pending=? WHERE source=? AND id=?",
    )
    .bind(&recipe.version)
    .bind(status)
    .bind((status == "Preparing").then(|| json!([recipe, validators]).to_string()))
    .bind(&s.base)
    .bind(&id)
    .execute(pool)
    .await
    .map_err(|_| DB)?;
    if status == "Current" {
        sqlx::query(
            "UPDATE store_observations SET successful_check=unixepoch(),progress=NULL,apply_once=0,validators=? WHERE source=? AND id=?",
        )
        .bind(validators.to_string())
        .bind(&s.base)
        .bind(&id)
        .execute(pool)
        .await
        .map_err(|_| DB)?;
    }
    if status != "Preparing" {
        return Ok(());
    }
    let recipe_copy = recipe.clone();
    let scratch = s.scratch.clone();
    let progress_pool = pool.clone();
    let source = s.base.clone();
    let row_id = id.clone();
    let (_work, output) =tokio::task::spawn_blocking(move || {
        let mut previous=String::new();
        let mut phase_start=std::time::Instant::now();
        let mut last=std::time::Instant::now();
        prepare(&recipe_copy,scratch.path(),|stage,component,index,done,total|{
            if previous==stage && last.elapsed()<std::time::Duration::from_millis(750){return;}
            if previous!=stage || done==0 {phase_start=std::time::Instant::now();}
            previous=stage.to_owned();
            last=std::time::Instant::now();
            let seconds=phase_start.elapsed().as_secs_f64();
            let rate=(stage=="Downloading and verifying" && seconds>=1.0 && done>0).then(||(done as f64/seconds) as u64);
            let progress=json!({"bytesPerSecond":rate,"stage":stage,"component":component,"componentsDone":index,"componentsTotal":recipe_copy.components.len(),"done":done,"total":total});
            let _=tokio::runtime::Handle::current().block_on(sqlx::query("UPDATE store_observations SET progress=? WHERE source=? AND id=?").bind(progress.to_string()).bind(&source).bind(&row_id).execute(&progress_pool));
        })
    })
            .await
            .map_err(|_| "Preparation worker failed")?
            .map_err(|error| error.to_string())?;
    let root = ImportRoot::private_staging(output).map_err(|_| "Prepared tree unavailable")?;
    let key = digest(
        &serde_json::to_vec(&json!([
            s.base,
            id,
            r.get::<Option<String>, _>("release"),
            recipe.revision,
            fingerprint
        ]))
        .unwrap(),
    );
    let target = match app {
        Some(app_id) => Target::NewRelease {
            app_id,
            create_release: true,
        },
        None => Target::NewApp {
            new_app_name: recipe.title.clone(),
        },
    };
    let metadata = association_metadata(&s.base, &recipe);
    sqlx::query(
        "UPDATE store_observations SET progress=NULL,status='Importing' WHERE source=? AND id=?",
    )
    .bind(&s.base)
    .bind(&id)
    .execute(pool)
    .await
    .map_err(|_| DB)?;
    let (tx, mut rx) = tokio::sync::mpsc::channel::<String>(16);
    let import = async {
        let result = import_store_tree(&s.import, &actor, root, target, &key, metadata, &tx).await;
        drop(tx);
        result
    };
    let monitor = async {
        let mut last = std::time::Instant::now()
            .checked_sub(std::time::Duration::from_secs(1))
            .unwrap();
        while let Some(event) = rx.recv().await {
            let Some(data) = event.strip_prefix("data: ") else {
                continue;
            };
            let Ok(value) = serde_json::from_str::<Value>(data.trim()) else {
                continue;
            };
            if last.elapsed() < std::time::Duration::from_millis(500)
                || value["bytesTotal"].is_null()
            {
                continue;
            }
            last = std::time::Instant::now();
            let _=sqlx::query("UPDATE store_observations SET files_done=?,files_total=?,bytes_done=?,bytes_total=? WHERE source=? AND id=?")
                .bind(value["filesProcessed"].as_i64().unwrap_or(0)).bind(value["filesTotal"].as_i64().unwrap_or(0))
                .bind(value["bytesProcessed"].as_i64().unwrap_or(0)).bind(value["bytesTotal"].as_i64().unwrap_or(0))
                .bind(&s.base).bind(&id).execute(pool).await;
        }
    };
    let (result, ()) = tokio::join!(import, monitor);
    let result = result.map_err(|_| "Tree import failed")?;
    let release = result.release_id.ok_or("Missing release")?;
    let (record, etag) = catalog::get_release(pool, Some(&actor), &release)
        .await
        .map_err(|_| "Release unavailable")?;
    if record.state == "Draft" {
        cached_recipe(s, r.get("product"))
            .await
            .map_err(|_| "Catalog entry unavailable or pending recipe review")?;
        sqlx::query("UPDATE store_observations SET progress=? WHERE source=? AND id=?")
            .bind(json!({"stage":"Validating installation declaration"}).to_string())
            .bind(&s.base)
            .bind(&id)
            .execute(pool)
            .await
            .map_err(|_| DB)?;
        installation::resolve(
            pool,
            Some(&actor),
            &release,
            &installation::Request {
                platform: recipe.platform.clone(),
                selections: Default::default(),
                revision_id: None,
                manifest: None,
            },
        )
        .await
        .map_err(|_| "Installation declaration validation failed")?;
        let (_, etag) = catalog::patch_release(
            pool,
            &actor,
            &release,
            Some(&catalog::etag("release", &release, etag)),
            Some(Some(&recipe.version)),
        )
        .await
        .map_err(|_| "Release version update failed")?;
        sqlx::query("UPDATE store_observations SET progress=? WHERE source=? AND id=?")
            .bind(json!({"stage":"Publishing release"}).to_string())
            .bind(&s.base)
            .bind(&id)
            .execute(pool)
            .await
            .map_err(|_| DB)?;
        catalog::publish_store_release(
            pool,
            &actor,
            &key,
            &release,
            Some(&catalog::etag("release", &release, etag)),
        )
        .await
        .map_err(|_| "Release publication failed")?;
    }
    sqlx::query("UPDATE store_observations SET successful_check=unixepoch(),progress=NULL,status='Current',apply_once=0,pending=NULL,validators=?,fingerprint=?,app=?,release=? WHERE source=? AND id=?").bind(validators.to_string()).bind(fingerprint).bind(result.app_id).bind(release).bind(&s.base).bind(id).execute(pool).await.map_err(|_|DB)?;
    Ok(())
}

pub(crate) async fn worker(s: Store, boundary: Arc<tokio::sync::RwLock<()>>) {
    let pool = &s.auth.pool;
    loop {
        let _guard = boundary.read().await;
        // Claim and read the same row atomically, including its pinned pending
        // inputs. A settings change or catalog adoption cannot race a stale SELECT.
        let next=sqlx::query("UPDATE store_observations SET status='Checking',files_done=0,files_total=0,bytes_done=0,bytes_total=0,last_check=unixepoch(),error=NULL
            WHERE (source,id)=(SELECT source,id FROM store_observations WHERE source=? AND
                (status IN ('Queued','Checking','Preparing','Importing') OR (enabled AND last_check+3600*hours<=unixepoch()))
                ORDER BY coalesce(last_check,0),id LIMIT 1)
            RETURNING *, (SELECT username FROM users WHERE users.id=store_observations.owner) username,
                         (SELECT server_admin AND status='active' FROM users WHERE users.id=store_observations.owner) server_admin")
            .bind(&s.base).fetch_optional(pool).await;
        if let Ok(Some(row)) = next {
            let id: String = row.get("id");
            if let Err(error) = run(&s, row).await {
                let _=sqlx::query("UPDATE store_observations SET status='Failed',apply_once=0,pending=CASE WHEN status='Importing' THEN pending END,error=? WHERE source=? AND id=?")
                    .bind(error).bind(&s.base).bind(id).execute(pool).await;
            }
        }
        drop(_guard);
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    }
}

pub fn router(
    import: ImportState,
    work: &std::path::Path,
    providers: crate::enrichment::Providers,
) -> std::io::Result<(Router, Store)> {
    let scratch = Arc::new(
        tempfile::Builder::new()
            .prefix("store-worker-")
            .tempdir_in(work)?,
    );
    let state = Store {
        providers,
        auth: import.auth.clone(),
        import,
        scratch,
        refresh: Arc::new(Semaphore::new(1)),
        base: std::env::var("APP_DEPOT_STORE_SOURCE")
            .ok()
            .filter(|v| v != OFFICIAL_PUBLICATION)
            .unwrap_or_else(|| OFFICIAL.into()),
    };
    let router = Router::new()
        .route("/admin/store", get(list))
        .route("/admin/store/activity", get(activity))
        .route("/admin/store/refresh", post(refresh))
        .route("/admin/store/{id}/add", post(add))
        .route("/admin/store/observations", get(observed))
        .route(
            "/admin/store/{id}/observation",
            axum::routing::put(settings),
        )
        .route("/admin/store/{id}/check", post(check))
        .route("/admin/store/apps/{app}/user-data", get(knowledge))
        .route("/admin/store/{id}/user-data", post(adopt_knowledge))
        .route("/admin/store/{id}/adopt", post(adopt))
        .route("/admin/store/{id}/update", post(apply_update))
        .route_layer(axum::middleware::from_fn(
            |request: axum::extract::Request, next: axum::middleware::Next| async move {
                let mut response = next.run(request).await;
                response.headers_mut().insert(
                    axum::http::header::CACHE_CONTROL,
                    axum::http::HeaderValue::from_static("no-store"),
                );
                response
            },
        ))
        .with_state(state.clone());
    Ok((router, state))
}
