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
const GENERATION_4: &str =
    "https://raw.githubusercontent.com/viktorliho/app-depot-server/main/store/v3";

const OFFICIAL_PUBLICATION: &str =
    "https://raw.githubusercontent.com/viktorliho/app-depot-server/main/store/v4";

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
    curl_output(args, true)
}

fn curl_output(args: &[&str], fail_http: bool) -> Result<Vec<u8>, ApiError> {
    let mut command = Command::new("curl");
    command.arg("--disable");
    if fail_http {
        command.arg("--fail");
    }
    let mut child = command
        .args(["--silent", "--proto", "=https", "--max-time", "20"])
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
    let actor = authorize(&state.auth, &headers, true).await?;
    if !actor.server_admin {
        return Err(CatalogError::Forbidden.into());
    }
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
    crate::auth::check_current_credential(&mut tx, &state.auth, &headers, &actor.id).await?;
    if !sqlx::query_scalar::<_, bool>("SELECT server_admin FROM users WHERE id=?")
        .bind(&actor.id)
        .fetch_one(&mut *tx)
        .await?
    {
        return Err(CatalogError::Forbidden.into());
    }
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
    refresh_templates(&mut tx, &state.base, &recipes).await?;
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
// A refresh may change wording, but widening the set of default scopes
// requires an operator review. Compare with the actual managed document.
fn compatible_template(previous: &Value, next: &Value) -> bool {
    use app_depot_infrastructure::user_data::{within_scope, Manifest};
    let (Ok(old), Ok(new)) = (Manifest::parse(previous), Manifest::parse(next)) else {
        return false;
    };
    // Removing entire groups or bindings may strand Release refinements.
    old.groups.len() == new.groups.len()
        && new.groups.iter().all(|g| {
            old.groups.iter().any(|p| {
                p.id == g.id
                    && p.category == g.category
                    && (!g.recommended || p.recommended)
                    && g.bindings.len() == p.bindings.len()
                    && g.bindings
                        .iter()
                        .all(|b| p.bindings.iter().any(|o| within_scope(b, o)))
            })
        })
}
async fn refresh_templates(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    source: &str,
    recipes: &[Value],
) -> Result<(), ApiError> {
    for recipe in recipes {
        if recipe["availability"] == "available" && recipe.get("userData").is_some() {
            refresh_user_data(tx, source, recipe).await?;
        }
    }
    Ok(())
}
async fn adopt_cached_templates(s: &Store) -> Result<(), ApiError> {
    let mut tx = s.auth.pool.begin_with("BEGIN IMMEDIATE").await?;
    let saved: Option<String> =
        sqlx::query_scalar("SELECT recipes FROM store_catalogs WHERE source=?")
            .bind(&s.base)
            .fetch_optional(&mut *tx)
            .await?;
    if let Some(saved) = saved {
        let recipes: Vec<Value> = serde_json::from_str(&saved).map_err(|_| invalid())?;
        refresh_templates(&mut tx, &s.base, &recipes).await?;
    }
    tx.commit().await?;
    Ok(())
}
async fn refresh_user_data(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    source: &str,
    recipe: &Value,
) -> Result<(), ApiError> {
    let id = recipe["id"].as_str().ok_or_else(invalid)?;
    let template = &recipe["userData"];
    let manifest = app_depot_infrastructure::user_data::Manifest::parse(template)?;
    if !manifest
        .groups
        .iter()
        .flat_map(|g| &g.bindings)
        .any(|b| b.status == "approved")
    {
        return Ok(());
    }
    let managed = sqlx::query(
        "SELECT p.app,v.data_json FROM store_products p
         JOIN declaration_documents d ON d.resource_id=p.app AND d.scope='App'
         JOIN declaration_revisions v ON v.id=d.revision_id WHERE p.source=? AND p.id=?",
    )
    .bind(source)
    .bind(id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(row) = managed else { return Ok(()) };
    let app: &str = row.get("app");
    let mut doc: Value = serde_json::from_str(row.get("data_json")).map_err(|_| invalid())?;
    if !doc.is_object() || doc.get("appDepot").is_some_and(|d| !d.is_object()) {
        return Ok(());
    }
    let provenance = json!({"source":publication(source),"recipeId":id,"revision":recipe["revision"],"digest":digest(template.to_string().as_bytes())});
    if let Some(current) = doc.pointer("/appDepot/userData") {
        let prior = &doc["appDepot"]["userDataSource"];
        let previous_official = source == OFFICIAL && prior["source"] == GENERATION_4;
        if current == template
            && (prior == &provenance
                || (previous_official
                    && prior["recipeId"] == id
                    && prior["revision"] == recipe["revision"]
                    && prior["digest"] == provenance["digest"]))
        {
            return Ok(());
        }
        if (!previous_official && prior["source"] != publication(source))
            || prior["recipeId"] != id
            || prior["digest"] != digest(current.to_string().as_bytes())
            || !compatible_template(current, template)
        {
            return Ok(());
        }
    } else {
        let removed: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM declaration_revisions WHERE scope='App'
             AND resource_id=? AND json_type(data_json,'$.appDepot.userData') IS NOT NULL)",
        )
        .bind(app)
        .fetch_one(&mut **tx)
        .await?;
        if removed {
            return Ok(());
        }
    }
    doc["appDepot"]["userData"] = template.clone();
    doc["appDepot"]["userDataSource"] = provenance;
    app_depot_infrastructure::declarations::append(tx, "App", app, &doc).await?;
    Ok(())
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
    replaced_asset: bool,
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
                app,release,enabled,automatic,hours,status,last_check,detected,error,files_done,files_total,bytes_done,bytes_total,
                EXISTS(SELECT 1 FROM json_each(json_extract(pending,'$[1]')) n JOIN json_each(validators) o ON n.key=o.key
                    WHERE json_extract(n.value,'$.tag')=json_extract(o.value,'$.tag') AND
                    (json_extract(n.value,'$.assetId') IS NOT json_extract(o.value,'$.assetId') OR
                     json_extract(n.value,'$.sha256') IS NOT json_extract(o.value,'$.sha256') OR
                     json_extract(n.value,'$.releaseId') IS NOT json_extract(o.value,'$.releaseId'))) replaced_asset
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
    let result=sqlx::query("UPDATE store_observations SET status='Queued',pending=CASE WHEN status='Update available' THEN NULL ELSE pending END WHERE source=? AND id=? AND status IN ('Queued','Current','Failed','Update available')").bind(&s.base).bind(&id).execute(&s.auth.pool).await.map_err(CatalogError::Sql)?;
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
    fn read(url: &str) -> Result<Vec<u8>, &'static str> {
        let mut data = curl_output(
            &[
                "--max-filesize",
                &LIMIT.to_string(),
                "--write-out",
                "%{http_code}",
                "--",
                url,
            ],
            false,
        )
        .map_err(|_| "GitHub release discovery failed")?;
        let length = data.len().checked_sub(3).ok_or("Invalid GitHub response")?;
        match &data[length..] {
            b"200" => {
                data.truncate(length);
                Ok(data)
            }
            b"403" | b"429" => Err("GitHub access or rate limit reached; retry later"),
            b"404" => Err("GitHub release or repository unavailable"),
            _ => Err("GitHub release service unavailable"),
        }
    }
    let mut release = select_github_release(selector, read)?;
    if release["assets"].as_array().is_some_and(|a| a.len() >= 30) {
        let id = release["id"].as_u64().ok_or("Missing GitHub release ID")?;
        let mut assets = Vec::new();
        for page in 1..=5 {
            let items: Vec<Value> = serde_json::from_slice(&read(&format!(
                "https://api.github.com/repos/{}/releases/{id}/assets?per_page=100&page={page}",
                selector.repository
            ))?)
            .map_err(|_| "Invalid GitHub asset list")?;
            let complete = items.len() < 100;
            assets.extend(items);
            if complete {
                release["assets"] = Value::Array(assets);
                return Ok(release);
            }
        }
        return Err("Release asset inventory exceeds discovery limit");
    }
    Ok(release)
}

fn select_github_release(
    selector: &crate::store_prepare::ReleaseAsset,
    mut read: impl FnMut(&str) -> Result<Vec<u8>, &'static str>,
) -> Result<Value, &'static str> {
    let base = format!(
        "https://api.github.com/repos/{}/releases",
        selector.repository
    );
    let single =
        selector.tag.is_some() || (selector.previews && selector.include_prereleases.is_none());
    for page in 1..=4 {
        let url = match &selector.tag {
            Some(tag) => format!("{base}/tags/{tag}"),
            None if single => format!("{base}/latest"),
            None => format!("{base}?per_page=8&page={page}"),
        };
        let raw = read(&url)?;
        let releases: Vec<Value> = if single {
            vec![serde_json::from_slice(&raw).map_err(|_| "Invalid GitHub release response")?]
        } else {
            serde_json::from_slice(&raw).map_err(|_| "Invalid GitHub release list")?
        };
        let page_size = releases.len();
        for release in releases {
            let tag = release["tag_name"]
                .as_str()
                .filter(|v| !v.is_empty() && v.len() <= 80)
                .ok_or("Invalid GitHub release tag")?
                .to_ascii_lowercase();
            let preview = release["prerelease"] == true
                || ["-rc", "_rc", "preview", "beta", "alpha"]
                    .iter()
                    .any(|marker| tag.contains(marker));
            if selector
                .tag
                .as_ref()
                .is_some_and(|requested| release["tag_name"].as_str() != Some(requested))
            {
                return Err("Unexpected GitHub release tag");
            }
            if release["draft"] == false
                && (selector.include_prereleases.unwrap_or(selector.previews) || !preview)
            {
                return Ok(release);
            }
        }
        if page_size < 8 {
            break;
        }
    }
    Err("No compatible upstream release in the discovery window")
}

fn select_asset(
    component: &mut crate::store_prepare::Component,
    release: &Value,
) -> Result<(String, Value), &'static str> {
    let selector = component
        .github
        .as_ref()
        .ok_or("Missing GitHub asset selector")?;
    let tag = release["tag_name"]
        .as_str()
        .ok_or("Missing GitHub release tag")?;
    let assets = release["assets"]
        .as_array()
        .ok_or("Missing GitHub release assets")?;
    let mut matches = assets.iter().filter(|asset| {
        asset["name"].as_str().is_some_and(|n| {
            selector
                .asset_template
                .as_ref()
                .is_none_or(|t| t.replace("{tag}", tag) == n)
                && n.starts_with(&selector.prefix)
                && n.ends_with(&selector.suffix)
                && selector
                    .exclude
                    .as_ref()
                    .is_none_or(|pattern| !n.contains(pattern))
        })
    });
    let asset = matches.next().ok_or("Binary asset unavailable")?;
    if matches.next().is_some() {
        return Err("Ambiguous binary asset");
    }
    let url = asset["browser_download_url"]
        .as_str()
        .ok_or("Missing binary asset URL")?;
    if !url.starts_with(&format!(
        "https://github.com/{}/releases/download/",
        selector.repository
    )) {
        return Err("Unexpected binary asset source");
    }
    let size = asset["size"].as_u64().ok_or("Missing upstream size")?;
    let digest_source = match asset["digest"].as_str() {
        Some(value) => {
            component.sha256 = value
                .strip_prefix("sha256:")
                .ok_or("Unsupported upstream digest")?
                .into();
            "githubAssetDigest"
        }
        None if url == component.url && size == component.bytes => "catalogPin",
        None => return Err("Missing upstream SHA-256 for discovered asset"),
    };
    let identity = json!({
        "repository": selector.repository, "tag": tag,
        "releaseId": release["id"].as_u64().ok_or("Missing upstream release ID")?,
        "assetId": asset["id"].as_u64().ok_or("Missing upstream asset ID")?,
        "name": asset["name"], "url": url, "size": size,
        "sha256": component.sha256, "digestSource": digest_source,
    });
    component.url = url.into();
    component.bytes = size;
    Ok((tag.to_owned(), identity))
}

fn replaced_asset(old: &Value, new: &Value) -> bool {
    old["tag"].is_string()
        && old["tag"] == new["tag"]
        && (old["assetId"] != new["assetId"]
            || old["sha256"] != new["sha256"]
            || old["releaseId"] != new["releaseId"])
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
            let (tag, identity) = select_asset(component, &release)?;
            if identity["digestSource"] == "catalogPin"
                && previous
                    .as_ref()
                    .and_then(|p| p.get(&component.name))
                    .is_some_and(|old| replaced_asset(old, &identity))
            {
                let staging = tempfile::tempdir_in(scratch)
                    .map_err(|_| "Verification staging unavailable")?;
                crate::store_prepare::download(component, &staging.path().join("verify"), |_| {})
                    .map_err(|_| {
                    "Replacement asset does not match the approved catalog pin or download failed"
                })?;
            }
            validators[&component.name] = identity;
            versions.push(tag);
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
    let previous: Option<Value> = r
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
        let previous = previous.clone();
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
    let replacement = recipe.components.iter().any(|c| {
        previous
            .as_ref()
            .and_then(|p| p.get(&c.name))
            .is_some_and(|old| replaced_asset(old, &validators[&c.name]))
    });
    let status = if r.get::<Option<String>, _>("release").is_some()
        && (!replacement || r.get::<bool, _>("apply_once"))
        && r.get::<Option<String>, _>("fingerprint").as_ref() == Some(&fingerprint)
    {
        "Current"
    } else if r.get::<Option<String>, _>("release").is_some()
        && (replacement || !r.get::<bool, _>("automatic"))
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
    .bind((status != "Current").then(|| json!([recipe, validators]).to_string()))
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
    let mut metadata = association_metadata(&s.base, &recipe);
    metadata["appDepot"]["store"]["upstreamIdentities"] = validators.clone();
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
    {
        let _guard = boundary.read().await;
        if adopt_cached_templates(&s).await.is_err() {
            eprintln!("Could not adopt cached Store declarations; a catalog refresh will retry");
        }
    }
    loop {
        let _guard = boundary.read().await;
        // Claim and read the same row atomically, including its pinned pending
        // inputs. A settings change or catalog adoption cannot race a stale SELECT.
        let next=sqlx::query("UPDATE store_observations SET pending=CASE WHEN status='Update available' AND NOT apply_once THEN NULL ELSE pending END,status='Checking',files_done=0,files_total=0,bytes_done=0,bytes_total=0,last_check=unixepoch(),error=NULL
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
        let _ = app_depot_infrastructure::recipes::observe_one(pool).await;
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
            .filter(|v| v != OFFICIAL_PUBLICATION && v != GENERATION_4)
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

#[cfg(test)]
mod github_discovery_tests {
    use super::*;

    #[test]
    fn replacement_is_distinct_from_a_new_tag_or_unchanged_observation() {
        let old = json!({"tag":"1.0","assetId":11,"releaseId":22,"sha256":"old"});
        assert!(!replaced_asset(&old, &old));
        for (field, value) in [
            ("assetId", json!(12)),
            ("releaseId", json!(23)),
            ("sha256", json!("different")),
        ] {
            let mut changed = old.clone();
            changed[field] = value;
            assert!(replaced_asset(&old, &changed));
            changed["tag"] = json!("1.1");
            assert!(!replaced_asset(&old, &changed));
        }
    }
    #[test]
    #[ignore = "requires public GitHub Releases access; upstream may have moved since catalog review"]
    fn reviewed_candidate_assets_resolve_live() {
        for bytes in [
            include_bytes!("../../../store/candidates/org.dhewm3.engine.json").as_slice(),
            include_bytes!("../../../store/candidates/io.github.endless-sky.json").as_slice(),
            include_bytes!("../../../store/candidates/net.openra.red-alert.json").as_slice(),
        ] {
            let product: Product = serde_json::from_slice(bytes).unwrap();
            let mut component = product.components[0].clone();
            let expected = component.sha256.clone();
            let selector = component.github.as_mut().unwrap();
            selector.tag = Some(product.builds[0].version.clone());
            let release = github_release(selector).unwrap();
            let (tag, identity) = select_asset(&mut component, &release).unwrap();
            assert_eq!(component.sha256, expected);
            println!(
                "{} {tag}: asset {}, {}",
                product.id, identity["assetId"], identity["digestSource"]
            );
        }
    }

    #[test]
    fn asset_requires_unique_reviewed_binary_and_evidence_for_digest() {
        let product: Value = serde_json::from_slice(include_bytes!(
            "../../../store/candidates/org.dhewm3.engine.json"
        ))
        .unwrap();
        let component: crate::store_prepare::Component =
            serde_json::from_value(product["components"][0].clone()).unwrap();
        let asset = json!({"id":123,"name":"dhewm3-1.5.5_Linux_amd64.tar.gz","browser_download_url":component.url,"size":component.bytes,"digest":null});
        let mut release = json!({"id":42,"tag_name":"1.5.5","assets":[asset]});
        assert_eq!(
            select_asset(&mut component.clone(), &release).unwrap().1["digestSource"],
            "catalogPin"
        );
        release["assets"][0]["digest"] = json!(format!("sha256:{}", component.sha256));
        assert_eq!(
            select_asset(&mut component.clone(), &release).unwrap().1["digestSource"],
            "githubAssetDigest"
        );
        release["assets"][0]["digest"] = Value::Null;
        release["assets"][0]["size"] = json!(7);
        assert!(select_asset(&mut component.clone(), &release).is_err());
        release["assets"] = json!([asset, asset]);
        assert!(select_asset(&mut component.clone(), &release).is_err());
        release["assets"] = json!([]);
        assert!(select_asset(&mut component.clone(), &release).is_err());
    }

    #[test]
    fn discovery_paginates_and_respects_stability_and_exact_tags() {
        let mut selector: crate::store_prepare::ReleaseAsset = serde_json::from_value(json!({
            "repository": "test/project", "prefix": "engine-", "suffix": ".zip", "previews": false
        }))
        .unwrap();
        let preview = json!({"tag_name":"v2_RC1","draft":false,"prerelease":true});
        let stable = json!({"tag_name":"v1","draft":false,"prerelease":false});
        let mut pages = 0;
        let release = select_github_release(&selector, |url| {
            pages += 1;
            assert!(url.ends_with(&format!("page={pages}")));
            Ok(serde_json::to_vec(&if pages == 1 {
                vec![preview.clone(); 8]
            } else {
                vec![stable.clone()]
            })
            .unwrap())
        })
        .unwrap();
        assert_eq!(pages, 2);
        assert_eq!(release, stable);
        selector.include_prereleases = Some(true);
        assert_eq!(
            select_github_release(&selector, |_| Ok(serde_json::to_vec(
                &vec![preview.clone()]
            )
            .unwrap()))
            .unwrap(),
            preview
        );
        selector.tag = Some("v1".into());
        assert!(select_github_release(&selector, |url| {
            assert!(url.ends_with("/tags/v1"));
            Ok(serde_json::to_vec(&preview).unwrap())
        })
        .is_err());
        assert!(select_github_release(&selector, |_| Err("rate limited")).is_err());
    }
}
