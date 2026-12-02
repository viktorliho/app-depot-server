//! Account-private synchronization. Every scoped operation obtains its owner from
//! the authenticated session and rechecks the credential inside its transaction.
use crate::auth::{authorize, check_current_credential, ApiError, AuthState};
use app_depot_infrastructure::{
    auth::hash_secret,
    catalog::CatalogError,
    user_data::{self, Binding},
};
use axum::{
    body::to_bytes,
    extract::{Path, Query, Request, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post, put},
    Json, Router,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::{Row, Sqlite, Transaction};
use std::collections::BTreeSet;
use uuid::Uuid;
type Tx<'a> = Transaction<'a, Sqlite>;
type Result<T> = std::result::Result<T, ApiError>;
type Scope = (String, String, String);
const MAX_FILE: usize = 8 * 1024 * 1024;
const MAX_SNAPSHOT: i64 = 32 * 1024 * 1024;
const USER_BYTES: i64 = 256 * 1024 * 1024;
const GLOBAL_BYTES: i64 = 4 * 1024 * 1024 * 1024;
impl From<sqlx::Error> for ApiError {
    fn from(_: sqlx::Error) -> Self {
        ApiError::server()
    }
}
fn invalid() -> ApiError {
    CatalogError::Invalid.into()
}
fn missing() -> ApiError {
    CatalogError::NotFound.into()
}
fn stale() -> ApiError {
    ApiError::problem(
        StatusCode::CONFLICT,
        "scope_changed",
        "Review the current user data scope",
    )
}
fn quota() -> ApiError {
    ApiError::problem(
        StatusCode::INSUFFICIENT_STORAGE,
        "save_quota",
        "Personal data storage or history limit reached",
    )
}
fn digest(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}
fn encode(x: &impl Serialize) -> Result<String> {
    serde_json::to_string(x).map_err(|_| ApiError::server())
}
fn decode<T: serde::de::DeserializeOwned>(s: &str) -> Result<T> {
    serde_json::from_str(s).map_err(|_| ApiError::server())
}
fn uuid() -> String {
    Uuid::new_v4().to_string()
}
fn key(h: &HeaderMap) -> Result<&str> {
    h.get("idempotency-key")
        .and_then(|s| s.to_str().ok())
        .filter(|s| !s.is_empty() && s.len() <= 128)
        .ok_or_else(invalid)
}
struct Context<'a> {
    tx: Tx<'a>,
    user: String,
    device: Option<String>,
}
async fn context<'a>(
    state: &'a AuthState,
    h: &HeaderMap,
    app: &str,
    write: bool,
) -> Result<Context<'a>> {
    let mut c = identity_context(state, h, write).await?;
    let access:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM users u JOIN apps a ON a.id=? WHERE u.id=? AND u.status='active' AND (u.server_admin OR a.owner_id=u.id OR (a.visibility='Public' AND a.state='Published')))").bind(app).bind(&c.user).fetch_one(&mut *c.tx).await?;
    if !access {
        return Err(missing());
    }
    Ok(c)
}
async fn identity_context<'a>(
    state: &'a AuthState,
    h: &HeaderMap,
    write: bool,
) -> Result<Context<'a>> {
    let actor = authorize(state, h, write).await?;
    let mut tx = if write {
        state.pool.begin_with("BEGIN IMMEDIATE").await?
    } else {
        state.pool.begin().await?
    };
    check_current_credential(&mut tx, state, h, &actor.id).await?;
    let device = if let Some(t) = h.get(header::AUTHORIZATION) {
        let raw = t
            .to_str()
            .ok()
            .and_then(|s| s.strip_prefix("Bearer "))
            .filter(|s| s.starts_with("ad_device_"))
            .ok_or(CatalogError::Forbidden)?;
        Some(
            sqlx::query_scalar(
                "SELECT device_id FROM device_sessions WHERE verifier=? AND user_id=?",
            )
            .bind(hash_secret(raw))
            .bind(&actor.id)
            .fetch_one(&mut *tx)
            .await?,
        )
    } else {
        None
    };
    Ok(Context {
        tx,
        user: actor.id,
        device,
    })
}
#[derive(Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Environment {
    release_id: String,
    host_platform: String,
    runtime: String,
}
#[derive(Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
struct Plan {
    env: Environment,
    app_revision: String,
    release_revision: String,
    group_id: String,
    title: String,
    description: String,
    category: String,
    recommended: bool,
    binding: Binding,
    scope_digest: String,
    enabled: bool,
    #[serde(default)]
    policy_state: String,
}
async fn plans(c: &mut Context<'_>, app: &str, e: &Environment) -> Result<Vec<Plan>> {
    let r=sqlx::query("SELECT r.version,r.build_platform,ad.revision_id apprev,ard.data_json appdoc,rd.revision_id relrev,rrd.data_json reldoc FROM releases r JOIN apps a ON a.id=r.app_id JOIN users u ON u.id=? JOIN declaration_documents ad ON ad.scope='App' AND ad.resource_id=a.id JOIN declaration_revisions ard ON ard.id=ad.revision_id JOIN declaration_documents rd ON rd.scope='Release' AND rd.resource_id=r.id JOIN declaration_revisions rrd ON rrd.id=rd.revision_id WHERE r.app_id=? AND r.id=? AND (r.state='Published' OR a.owner_id=u.id OR u.server_admin)").bind(&c.user).bind(app).bind(&e.release_id).fetch_optional(&mut *c.tx).await?.ok_or_else(missing)?;
    let release_doc = decode(r.get("reldoc"))?;
    let manifest = user_data::effective(&decode(r.get("appdoc"))?, &release_doc)?;
    let build_platform = r.get::<Option<String>, _>("build_platform");
    let platform = app_depot_infrastructure::installation::unique_release_platform(
        build_platform.as_deref(),
        &release_doc,
    );
    let (admin_enabled, app_opted_out) = policy(c, app).await?;
    let mut out = Vec::new();
    for g in manifest.groups {
        for b in g.bindings {
            if Some(b.platform.as_str()) != platform
                || b.release_version
                    .as_deref()
                    .is_some_and(|v| Some(v) != r.get::<Option<&str>, _>("version"))
                || b.host_platform != e.host_platform
                || b.runtime != e.runtime
            {
                continue;
            }
            let scope_digest = digest(encode(&(&g.id, &g.category, &b))?.as_bytes());
            let saved: Option<(bool,String)> = sqlx::query_as("SELECT enabled,scope FROM save_grants WHERE owner=? AND app=? AND group_id=? AND (enabled=0 OR binding=?) ORDER BY enabled LIMIT 1")
                .bind(&c.user).bind(app).bind(&g.id).bind(&b.id).fetch_optional(&mut *c.tx).await?;
            let ceilings:Vec<(String,String,bool)>=sqlx::query_as(
                "SELECT b.category,b.definition,u.legacy_cloud_account AND EXISTS(
                    SELECT 1 FROM cloud_default_scopes h WHERE h.app=b.app AND h.group_id=b.group_id AND h.binding=b.binding AND h.legacy)
                 FROM cloud_default_scopes b JOIN users u ON u.id=?
                 WHERE b.app=? AND b.group_id=? AND b.binding=? AND (b.release_id='' OR (b.release_id=? AND json_extract(b.definition,'$.formatId')=?))"
            ).bind(&c.user).bind(app).bind(&g.id).bind(&b.id).bind(&e.release_id).bind(&b.format_id).fetch_all(&mut *c.tx).await?;
            let safe_default = !ceilings.is_empty()
                && ceilings.iter().all(|(category, definition, legacy)| {
                    !legacy
                        && category == &g.category
                        && serde_json::from_str::<Binding>(definition)
                            .is_ok_and(|old| user_data::within_scope(&b, &old))
                });
            let state = if b.status != "approved" {
                "unsupported"
            } else if !admin_enabled {
                "disabledByAdministrator"
            } else if app_opted_out {
                "disabledByUser"
            } else {
                match saved {
                    Some((false, _)) => "disabledByUser",
                    Some((true, scope)) if scope == scope_digest => "explicitlyEnabled",
                    Some(_) => "reviewRequired",
                    None if !g.recommended => "disabledByDefault",
                    None if safe_default => "enabledByDefault",
                    None => "reviewRequired",
                }
            };
            let enabled = matches!(state, "explicitlyEnabled" | "enabledByDefault");
            out.push(Plan {
                env: e.clone(),
                app_revision: r.get("apprev"),
                release_revision: r.get("relrev"),
                group_id: g.id.clone(),
                category: g.category.clone(),
                title: g.title.clone(),
                description: g.description.clone(),
                recommended: g.recommended,
                binding: b,
                scope_digest,
                enabled,
                policy_state: state.into(),
            });
        }
    }
    Ok(out)
}
async fn policy(c: &mut Context<'_>, app: &str) -> Result<(bool, bool)> {
    Ok(sqlx::query_as("SELECT s.cloud_enabled AND a.cloud_enabled, EXISTS(SELECT 1 FROM save_app_optouts WHERE app=a.id AND owner=?) FROM server_settings s,apps a WHERE s.id=1 AND a.id=?")
        .bind(&c.user).bind(app).fetch_one(&mut *c.tx).await?)
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Policy {
    enabled: bool,
}
async fn personal_policy(
    State(s): State<AuthState>,
    Path(app): Path<String>,
    h: HeaderMap,
    Json(p): Json<Policy>,
) -> Result<StatusCode> {
    let mut c = context(&s, &h, &app, true).await?;
    if p.enabled {
        sqlx::query("DELETE FROM save_app_optouts WHERE owner=? AND app=?")
            .bind(&c.user)
            .bind(&app)
            .execute(&mut *c.tx)
            .await?;
    } else {
        sqlx::query("INSERT OR IGNORE INTO save_app_optouts(owner,app) VALUES(?,?)")
            .bind(&c.user)
            .bind(&app)
            .execute(&mut *c.tx)
            .await?;
        sqlx::query("DELETE FROM save_uploads WHERE result IS NULL AND stream IN (SELECT id FROM save_streams WHERE owner=? AND app=?)").bind(&c.user).bind(&app).execute(&mut *c.tx).await?;
    }
    c.tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}
async fn admin_policy(
    State(s): State<AuthState>,
    Path(params): Path<std::collections::HashMap<String, String>>,
    h: HeaderMap,
    method: axum::http::Method,
    body: axum::body::Bytes,
) -> Result<Json<Value>> {
    let write = method == axum::http::Method::PUT;
    let actor = authorize(&s, &h, write).await?;
    let mut tx = s.pool.begin_with("BEGIN IMMEDIATE").await?;
    check_current_credential(&mut tx, &s, &h, &actor.id).await?;
    if !sqlx::query_scalar::<_, bool>("SELECT server_admin FROM users WHERE id=?")
        .bind(actor.id)
        .fetch_one(&mut *tx)
        .await?
    {
        return Err(CatalogError::Forbidden.into());
    }
    let app = params.get("app");
    if write {
        let p: Policy = serde_json::from_slice(&body).map_err(|_| invalid())?;
        if let Some(app) = app {
            sqlx::query("UPDATE apps SET cloud_enabled=? WHERE id=?")
                .bind(p.enabled)
                .bind(app)
                .execute(&mut *tx)
                .await?;
        } else {
            sqlx::query("UPDATE server_settings SET cloud_enabled=? WHERE id=1")
                .bind(p.enabled)
                .execute(&mut *tx)
                .await?;
        }
        if !p.enabled {
            sqlx::query("DELETE FROM save_uploads WHERE result IS NULL AND stream IN (SELECT id FROM save_streams WHERE ? IS NULL OR app=?)").bind(app).bind(app).execute(&mut *tx).await?;
        }
    }
    let enabled: bool = if let Some(app) = app {
        sqlx::query_scalar("SELECT cloud_enabled FROM apps WHERE id=?")
            .bind(app)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(missing)?
    } else {
        sqlx::query_scalar("SELECT cloud_enabled FROM server_settings WHERE id=1")
            .fetch_one(&mut *tx)
            .await?
    };
    tx.commit().await?;
    Ok(Json(json!({"enabled":enabled})))
}
async fn discover(
    State(s): State<AuthState>,
    Path(app): Path<String>,
    Query(e): Query<Environment>,
    h: HeaderMap,
) -> Result<Json<Value>> {
    let mut c = context(&s, &h, &app, false).await?;
    let (admin_enabled, app_opted_out) = policy(&mut c, &app).await?;
    Ok(Json(
        json!({"version":1,"administrativelyEnabled":admin_enabled,"personalAppEnabled":!app_opted_out,"groups":plans(&mut c,&app,&e).await?}),
    ))
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Grant {
    env: Environment,
    scope_digest: String,
    enabled: bool,
}
async fn grant(
    State(s): State<AuthState>,
    Path((app, group, binding)): Path<Scope>,
    h: HeaderMap,
    Json(g): Json<Grant>,
) -> Result<StatusCode> {
    let mut c = context(&s, &h, &app, true).await?;
    sqlx::query("DELETE FROM save_uploads WHERE result IS NULL AND stream IN (SELECT id FROM save_streams WHERE owner=? AND app=? AND group_id=?) AND (?=0 OR (json_extract(plan,'$.binding.id')=? AND json_extract(plan,'$.scopeDigest')!=?))").bind(&c.user).bind(&app).bind(&group).bind(g.enabled).bind(&binding).bind(&g.scope_digest).execute(&mut *c.tx).await?;
    let p = plans(&mut c, &app, &g.env)
        .await?
        .into_iter()
        .find(|p| {
            p.group_id == group
                && p.binding.id == binding
                && p.binding.status == "approved"
                && p.scope_digest == g.scope_digest
        })
        .ok_or_else(stale)?;
    if g.enabled {
        sqlx::query("DELETE FROM save_grants WHERE owner=? AND app=? AND group_id=? AND enabled=0")
            .bind(&c.user)
            .bind(&app)
            .bind(&group)
            .execute(&mut *c.tx)
            .await?;
    }
    sqlx::query("INSERT INTO save_grants(owner,app,group_id,binding,scope,format,enabled) VALUES(?,?,?,?,?,?,?) ON CONFLICT(owner,app,group_id,binding) DO UPDATE SET scope=excluded.scope,format=excluded.format,enabled=excluded.enabled")
        .bind(&c.user).bind(app).bind(group).bind(binding).bind(p.scope_digest).bind(p.binding.format_id).bind(g.enabled).execute(&mut *c.tx).await?;
    c.tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}
#[derive(Clone, Serialize, Deserialize, Ord, PartialOrd, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
struct Entry {
    source: String,
    key: String,
    size: i64,
    sha256: String,
}
#[derive(Clone, Serialize, Deserialize, Ord, PartialOrd, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
struct Name {
    source: String,
    key: String,
}
impl Entry {
    fn name(&self) -> Name {
        Name {
            source: self.source.clone(),
            key: self.key.clone(),
        }
    }
}
#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Prepare {
    env: Environment,
    scope_digest: String,
    base_revision: Value,
    inventory: Vec<Entry>,
    deleted: Vec<Name>,
}
impl Prepare {
    fn validate(&mut self, b: &Binding) -> Result<()> {
        if self.inventory.len() > 256 || self.deleted.len() > 256 {
            return Err(invalid());
        }
        self.inventory.sort();
        self.deleted.sort();
        let mut seen = BTreeSet::new();
        let mut size = 0;
        for e in &self.inventory {
            if !(0..=MAX_FILE as i64).contains(&e.size)
                || e.sha256.len() != 64
                || !e
                    .sha256
                    .bytes()
                    .all(|v| v.is_ascii_digit() || (b'a'..=b'f').contains(&v))
                || !b
                    .sources
                    .iter()
                    .any(|s| s.id == e.source && s.permits_entry(&e.key))
                || !seen.insert((e.source.clone(), e.key.to_ascii_lowercase()))
            {
                return Err(invalid());
            }
            size += e.size;
        }
        for (source, path) in &seen {
            if path
                .match_indices('/')
                .any(|(offset, _)| seen.contains(&(source.clone(), path[..offset].to_owned())))
            {
                return Err(invalid());
            }
        }
        if self.deleted.windows(2).any(|p| p[0] == p[1])
            || size > MAX_SNAPSHOT
            || encode(self)?.len() > 262144
        {
            return Err(invalid());
        }
        Ok(())
    }
}
async fn stream(c: &mut Context<'_>, scope: &Scope) -> Result<Option<String>> {
    Ok(sqlx::query_scalar(
        "SELECT id FROM save_streams WHERE owner=? AND app=? AND group_id=? AND format=?",
    )
    .bind(&c.user)
    .bind(&scope.0)
    .bind(&scope.1)
    .bind(&scope.2)
    .fetch_optional(&mut *c.tx)
    .await?)
}
async fn gc(tx: &mut Tx<'_>) -> Result<()> {
    sqlx::query("DELETE FROM save_uploads WHERE expires<=unixepoch()")
        .execute(&mut **tx)
        .await?;
    sqlx::query("DELETE FROM save_receipts WHERE expires<=unixepoch()")
        .execute(&mut **tx)
        .await?;
    sqlx::query("DELETE FROM save_blobs WHERE (owner,digest) NOT IN (SELECT s.owner,json_extract(j.value,'$.sha256') FROM save_streams s JOIN save_revisions r ON r.stream=s.id JOIN json_each(r.inventory) j UNION SELECT s.owner,json_extract(j.value,'$.sha256') FROM save_streams s JOIN save_uploads u ON u.stream=s.id JOIN json_each(u.inventory) j WHERE u.result IS NULL)").execute(&mut **tx).await?;
    Ok(())
}
async fn prepare(
    State(s): State<AuthState>,
    Path(scope): Path<Scope>,
    h: HeaderMap,
    Json(mut q): Json<Prepare>,
) -> Result<Json<Value>> {
    let mut c = context(&s, &h, &scope.0, true).await?;
    let device = c.device.clone().ok_or(CatalogError::Forbidden)?;
    let plan = plans(&mut c, &scope.0, &q.env)
        .await?
        .into_iter()
        .find(|p| {
            p.group_id == scope.1
                && p.binding.format_id == scope.2
                && p.enabled
                && p.binding.status == "approved"
                && p.scope_digest == q.scope_digest
        })
        .ok_or_else(stale)?;
    q.validate(&plan.binding)?;
    let base = match &q.base_revision {
        Value::Null => None,
        Value::String(v) => Some(v.as_str()),
        _ => return Err(invalid()),
    };
    gc(&mut c.tx).await?;
    if stream(&mut c, &scope).await?.is_none()
        && sqlx::query_scalar::<_, i64>("SELECT count(*) FROM save_streams WHERE owner=?")
            .bind(&c.user)
            .fetch_one(&mut *c.tx)
            .await?
            >= 128
    {
        return Err(quota());
    }
    sqlx::query("INSERT INTO save_streams(id,owner,app,group_id,format) VALUES(?,?,?,?,?) ON CONFLICT(owner,app,group_id,format) DO NOTHING").bind(uuid()).bind(&c.user).bind(&scope.0).bind(&scope.1).bind(&scope.2).execute(&mut *c.tx).await?;
    let stream = stream(&mut c, &scope).await?.ok_or_else(missing)?;
    let fingerprint = digest(encode(&q)?.as_bytes());
    let mut missing_entries = Vec::new();
    let mut missing_digests = BTreeSet::new();
    let mut size = 0;
    for (index, entry) in q.inventory.iter().enumerate() {
        let present: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM save_blobs WHERE owner=? AND digest=? AND length(bytes)=?)")
            .bind(&c.user).bind(&entry.sha256).bind(entry.size).fetch_one(&mut *c.tx).await?;
        if !present {
            missing_entries.push(index);
            if missing_digests.insert((&entry.sha256, entry.size)) {
                size += entry.size;
            }
        }
    }
    let id = if let Some(row) = sqlx::query(
        "SELECT id,fingerprint,device FROM save_uploads WHERE stream=? AND request_key=?",
    )
    .bind(&stream)
    .bind(key(&h)?)
    .fetch_optional(&mut *c.tx)
    .await?
    {
        if row.get::<String, _>("fingerprint") != fingerprint
            || row.get::<String, _>("device") != device
        {
            return Err(CatalogError::IdempotencyConflict.into());
        }
        row.get("id")
    } else {
        let prior: Vec<Entry> = if let Some(base) = base {
            decode(
                &sqlx::query_scalar::<_, String>(
                    "SELECT inventory FROM save_revisions WHERE stream=? AND id=?",
                )
                .bind(&stream)
                .bind(base)
                .fetch_optional(&mut *c.tx)
                .await?
                .ok_or(CatalogError::Conflict)?,
            )?
        } else {
            vec![]
        };
        let now: BTreeSet<_> = q.inventory.iter().map(Entry::name).collect();
        let removed: BTreeSet<_> = prior
            .iter()
            .map(Entry::name)
            .filter(|n| !now.contains(n))
            .collect();
        if removed != q.deleted.iter().cloned().collect() {
            return Err(invalid());
        }
        let usage=sqlx::query("SELECT (SELECT count(*) FROM save_uploads u JOIN save_streams s ON s.id=u.stream WHERE s.owner=? AND u.result IS NULL) active,(SELECT coalesce(sum(length(bytes)),0) FROM save_blobs WHERE owner=?) +(SELECT coalesce(sum(reserved),0) FROM save_uploads u JOIN save_streams s ON s.id=u.stream WHERE s.owner=?) personal,(SELECT coalesce(sum(length(bytes)),0) FROM save_blobs)+(SELECT coalesce(sum(reserved),0) FROM save_uploads) total,(SELECT count(*) FROM save_uploads u JOIN save_streams s ON s.id=u.stream WHERE s.owner=?) recent").bind(&c.user).bind(&c.user).bind(&c.user).bind(&c.user).fetch_one(&mut *c.tx).await?;
        if usage.get::<i64, _>("active") >= 2
            || usage.get::<i64, _>("personal") + size > USER_BYTES
            || usage.get::<i64, _>("total") + size > GLOBAL_BYTES
            || usage.get::<i64, _>("recent") >= 512
        {
            return Err(quota());
        }
        let id = uuid();
        sqlx::query("INSERT INTO save_uploads(id,stream,request_key,fingerprint,plan,inventory,deleted,base,device,reserved,expires) VALUES(?,?,?,?,?,?,?,?,?,?,unixepoch()+86400)").bind(&id).bind(&stream).bind(key(&h)?).bind(fingerprint).bind(encode(&plan)?).bind(encode(&q.inventory)?).bind(encode(&q.deleted)?).bind(base).bind(device).bind(size).execute(&mut *c.tx).await?;
        id
    };
    c.tx.commit().await?;
    Ok(Json(json!({"uploadId":id,"missing":missing_entries})))
}
async fn upload(c: &mut Context<'_>, scope: &Scope, id: &str) -> Result<sqlx::sqlite::SqliteRow> {
    let row=sqlx::query("SELECT u.*,s.head FROM save_uploads u JOIN save_streams s ON s.id=u.stream WHERE u.id=? AND s.owner=? AND s.app=? AND s.group_id=? AND s.format=? AND u.expires>unixepoch()").bind(id).bind(&c.user).bind(&scope.0).bind(&scope.1).bind(&scope.2).fetch_optional(&mut *c.tx).await?.ok_or_else(missing)?;
    if c.device.as_deref() != Some(row.get("device")) {
        return Err(CatalogError::Forbidden.into());
    }
    let plan: Plan = decode(row.get("plan"))?;
    if !plans(c, &scope.0, &plan.env)
        .await?
        .iter()
        .any(|p| p.enabled && p.binding.status == "approved" && p.scope_digest == plan.scope_digest)
    {
        return Err(stale());
    }
    Ok(row)
}
async fn receive(
    State(s): State<AuthState>,
    Path((a, g, f, id, index)): Path<(String, String, String, String, usize)>,
    h: HeaderMap,
    request: Request,
) -> Result<StatusCode> {
    let mut c = context(&s, &h, &a, true).await?;
    let scope = (a, g, f);
    let row = upload(&mut c, &scope, &id).await?;
    let inventory: Vec<Entry> = decode(row.get("inventory"))?;
    let expected = inventory.get(index).ok_or_else(missing)?.size as usize;
    c.tx.commit().await?;
    static INGRESS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);
    let _permit = INGRESS.try_acquire().map_err(|_| {
        ApiError::problem(
            StatusCode::TOO_MANY_REQUESTS,
            "busy",
            "Retry the upload later",
        )
    })?;
    let bytes = tokio::time::timeout(
        std::time::Duration::from_secs(60),
        to_bytes(request.into_body(), expected.min(MAX_FILE)),
    )
    .await
    .map_err(|_| {
        ApiError::problem(
            StatusCode::REQUEST_TIMEOUT,
            "upload_timeout",
            "Upload timed out",
        )
    })?
    .map_err(|_| invalid())?;
    let mut c = context(&s, &h, &scope.0, true).await?;
    let row = upload(&mut c, &scope, &id).await?;
    if row.get::<Option<String>, _>("result").is_some() {
        return Err(CatalogError::Conflict.into());
    }
    let inventory: Vec<Entry> = decode(row.get("inventory"))?;
    let e = inventory.get(index).ok_or_else(missing)?;
    let p: Plan = decode(row.get("plan"))?;
    if bytes.len() as i64 != e.size
        || digest(&bytes) != e.sha256
        || !p
            .binding
            .sources
            .iter()
            .any(|s| s.id == e.source && s.permits_bytes(&e.key, &bytes))
    {
        return Err(invalid());
    }
    sqlx::query("INSERT OR IGNORE INTO save_blobs(owner,digest,bytes) VALUES(?,?,?)")
        .bind(&c.user)
        .bind(&e.sha256)
        .bind(bytes.as_ref())
        .execute(&mut *c.tx)
        .await?;
    // Convert the byte reservation into stored content for each plan that needed
    // this digest. At most two pending plans per owner have to be reconsidered.
    sqlx::query("UPDATE save_uploads AS u SET reserved=(SELECT coalesce(sum(size),0) FROM (SELECT DISTINCT json_extract(j.value,'$.sha256') hash,json_extract(j.value,'$.size') size FROM json_each(u.inventory) j) pending WHERE NOT EXISTS(SELECT 1 FROM save_blobs b WHERE b.owner=? AND b.digest=pending.hash AND length(b.bytes)=pending.size)) WHERE u.result IS NULL AND u.stream IN (SELECT id FROM save_streams WHERE owner=?)").bind(&c.user).bind(&c.user).execute(&mut *c.tx).await?;
    c.tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}
fn publication(v: Value) -> Response {
    (
        if v["status"] == "conflict" {
            StatusCode::CONFLICT
        } else if v["status"] == "published" {
            StatusCode::CREATED
        } else {
            StatusCode::OK
        },
        Json(v),
    )
        .into_response()
}
async fn commit(
    State(s): State<AuthState>,
    Path((a, g, f, id)): Path<(String, String, String, String)>,
    h: HeaderMap,
) -> Result<Response> {
    let mut c = context(&s, &h, &a, true).await?;
    let row = upload(&mut c, &(a, g, f), &id).await?;
    if let Some(v) = row.get::<Option<String>, _>("result") {
        return Ok(publication(decode(&v)?));
    }
    let p: Plan = decode(row.get("plan"))?;
    let inventory: Vec<Entry> = decode(row.get("inventory"))?;
    for e in &inventory {
        let source = p
            .binding
            .sources
            .iter()
            .find(|s| s.id == e.source)
            .ok_or_else(invalid)?;
        let bytes: Vec<u8> = sqlx::query_scalar(
            "SELECT bytes FROM save_blobs WHERE owner=? AND digest=? AND length(bytes)=?",
        )
        .bind(&c.user)
        .bind(&e.sha256)
        .bind(e.size)
        .fetch_optional(&mut *c.tx)
        .await?
        .ok_or_else(|| {
            ApiError::problem(
                StatusCode::CONFLICT,
                "incomplete_upload",
                "Upload missing entries before commit",
            )
        })?;
        if !source.permits_bytes(&e.key, &bytes) || digest(&bytes) != e.sha256 {
            return Err(invalid());
        }
    }
    let snapshot = digest(row.get::<&str, _>("inventory").as_bytes());
    let head = row.get::<Option<String>, _>("head");
    let base = row.get::<Option<String>, _>("base");
    let stream = row.get::<String, _>("stream");
    let previous: Option<String> =
        sqlx::query_scalar("SELECT snapshot FROM save_revisions WHERE id=? AND stream=?")
            .bind(&head)
            .bind(&stream)
            .fetch_optional(&mut *c.tx)
            .await?;
    let result = if previous.as_ref() == Some(&snapshot) || (head.is_none() && inventory.is_empty())
    {
        json!({"status":"unchanged","revisionId":head})
    } else {
        let conflict = head != base;
        let rev = uuid();
        if conflict
            && sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM save_revisions WHERE stream=? AND conflict=1",
            )
            .bind(&stream)
            .fetch_one(&mut *c.tx)
            .await?
                >= 16
        {
            return Err(quota());
        }
        sqlx::query("INSERT INTO save_revisions(id,stream,parent,device,plan,inventory,deleted,snapshot,conflict,observed_head) VALUES(?,?,?,?,?,?,?,?,?,?)").bind(&rev).bind(&stream).bind(base).bind(&c.device).bind(row.get::<&str,_>("plan")).bind(row.get::<&str,_>("inventory")).bind(row.get::<&str,_>("deleted")).bind(snapshot).bind(conflict).bind(&head).execute(&mut *c.tx).await?;
        if !conflict {
            sqlx::query("UPDATE save_streams SET head=? WHERE id=?")
                .bind(&rev)
                .bind(&stream)
                .execute(&mut *c.tx)
                .await?;
        }
        json!({"status":if conflict{"conflict"}else{"published"},"revisionId":rev,"previousHead":head})
    };
    sqlx::query("UPDATE save_uploads SET reserved=0,result=? WHERE id=?")
        .bind(encode(&result)?)
        .bind(id)
        .execute(&mut *c.tx)
        .await?;
    retain(&mut c.tx, &stream).await?;
    c.tx.commit().await?;
    Ok(publication(result))
}
async fn retain(tx: &mut Tx<'_>, stream: &str) -> Result<()> {
    sqlx::query("DELETE FROM save_revisions WHERE stream=?1 AND conflict=0 AND id NOT IN (SELECT id FROM save_revisions WHERE stream=?1 AND conflict=0 ORDER BY rowid DESC LIMIT 30) AND id NOT IN (SELECT head FROM save_streams WHERE id=?1 AND head IS NOT NULL) AND id NOT IN (SELECT parent FROM save_revisions WHERE stream=?1 AND conflict=1 AND parent IS NOT NULL) AND id NOT IN (SELECT observed_head FROM save_revisions WHERE stream=?1 AND conflict=1 AND observed_head IS NOT NULL) AND id NOT IN (SELECT base FROM save_uploads WHERE stream=?1 AND result IS NULL AND base IS NOT NULL)").bind(stream).execute(&mut **tx).await?;
    gc(tx).await
}
fn meta(r: &sqlx::sqlite::SqliteRow) -> Result<Value> {
    let p: Plan = decode(r.get("plan"))?;
    Ok(
        json!({"id":r.get::<&str,_>("id"),"parent":r.get::<Option<&str>,_>("parent"),"createdAt":r.get::<i64,_>("created"),"deviceId":r.get::<Option<&str>,_>("device"),"conflict":r.get::<bool,_>("conflict"),"restoredFrom":r.get::<Option<&str>,_>("restored_from"),"snapshot":r.get::<&str,_>("snapshot"),"appRevision":p.app_revision,"releaseRevision":p.release_revision,"scopeDigest":p.scope_digest}),
    )
}
async fn require_sync_policy(c: &mut Context<'_>, app: &str) -> Result<()> {
    let (available, opted_out) = policy(c, app).await?;
    if !available || opted_out {
        return Err(ApiError::problem(
            StatusCode::CONFLICT,
            "sync_disabled",
            "Cloud synchronization is disabled",
        ));
    }
    Ok(())
}
async fn head(
    State(s): State<AuthState>,
    Path(scope): Path<Scope>,
    h: HeaderMap,
) -> Result<Json<Value>> {
    let mut c = context(&s, &h, &scope.0, false).await?;
    if c.device.is_some() {
        require_sync_policy(&mut c, &scope.0).await?;
    }
    let row=sqlx::query("SELECT r.* FROM save_revisions r JOIN save_streams s ON s.id=r.stream AND s.head=r.id WHERE s.id=?").bind(stream(&mut c,&scope).await?).fetch_optional(&mut *c.tx).await?;
    Ok(Json(json!({"head":row.as_ref().map(meta).transpose()?})))
}
async fn history(
    State(s): State<AuthState>,
    Path(scope): Path<Scope>,
    h: HeaderMap,
) -> Result<Json<Value>> {
    let mut c = context(&s, &h, &scope.0, false).await?;
    if c.device.is_some() {
        require_sync_policy(&mut c, &scope.0).await?;
    }
    let rows = sqlx::query("SELECT * FROM save_revisions WHERE stream=? ORDER BY rowid DESC")
        .bind(stream(&mut c, &scope).await?)
        .fetch_all(&mut *c.tx)
        .await?;
    Ok(Json(
        json!({"items":rows.iter().map(meta).collect::<Result<Vec<_>>>()?}),
    ))
}
async fn revision(
    c: &mut Context<'_>,
    scope: &Scope,
    rev: &str,
) -> Result<sqlx::sqlite::SqliteRow> {
    sqlx::query("SELECT * FROM save_revisions WHERE stream=? AND id=?")
        .bind(stream(c, scope).await?)
        .bind(rev)
        .fetch_optional(&mut *c.tx)
        .await?
        .ok_or_else(missing)
}
async fn detail(
    State(s): State<AuthState>,
    Path((a, g, f, id)): Path<(String, String, String, String)>,
    h: HeaderMap,
) -> Result<Json<Value>> {
    let mut c = context(&s, &h, &a, false).await?;
    if c.device.is_some() {
        require_sync_policy(&mut c, &a).await?;
    }
    let row = revision(&mut c, &(a, g, f), &id).await?;
    let mut v = meta(&row)?;
    v["inventory"] = decode(row.get("inventory"))?;
    v["deleted"] = decode(row.get("deleted"))?;
    Ok(Json(v))
}
async fn content(
    State(s): State<AuthState>,
    Path((a, g, f, id, index)): Path<(String, String, String, String, usize)>,
    h: HeaderMap,
) -> Result<Response> {
    let mut c = context(&s, &h, &a, false).await?;
    if c.device.is_some() {
        require_sync_policy(&mut c, &a).await?;
    }
    let row = revision(&mut c, &(a, g, f), &id).await?;
    let inv: Vec<Entry> = decode(row.get("inventory"))?;
    let e = inv.get(index).ok_or_else(missing)?;
    let bytes: Vec<u8> =
        sqlx::query_scalar("SELECT bytes FROM save_blobs WHERE owner=? AND digest=?")
            .bind(c.user)
            .bind(&e.sha256)
            .fetch_one(&mut *c.tx)
            .await?;
    if digest(&bytes) != e.sha256 {
        return Err(ApiError::server());
    }
    Ok((
        [
            (header::CONTENT_TYPE, "application/octet-stream"),
            (header::CONTENT_DISPOSITION, "attachment"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        bytes,
    )
        .into_response())
}
#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Decision {
    expected_head: String,
    source_revision: String,
    action: String,
}
async fn decide(
    State(s): State<AuthState>,
    Path(scope): Path<Scope>,
    h: HeaderMap,
    Json(q): Json<Decision>,
) -> Result<Json<Value>> {
    let mut c = context(&s, &h, &scope.0, true).await?;
    require_sync_policy(&mut c, &scope.0).await?;
    let stream = stream(&mut c, &scope).await?.ok_or_else(missing)?;
    let fingerprint = digest(encode(&q)?.as_bytes());
    let key = key(&h)?;
    if let Some(row)=sqlx::query("SELECT fingerprint,result FROM save_receipts WHERE stream=? AND key=? AND expires>unixepoch()").bind(&stream).bind(key).fetch_optional(&mut *c.tx).await?{
        if row.get::<&str,_>("fingerprint")!=fingerprint{return Err(CatalogError::IdempotencyConflict.into())}
        return Ok(Json(decode(row.get("result"))?))
    }
    let head: Option<String> = sqlx::query_scalar("SELECT head FROM save_streams WHERE id=?")
        .bind(&stream)
        .fetch_one(&mut *c.tx)
        .await?;
    if head.as_ref() != Some(&q.expected_head) {
        return Err(CatalogError::Conflict.into());
    }
    let source = revision(&mut c, &scope, &q.source_revision).await?;
    if !matches!(
        (q.action.as_str(), source.get::<bool, _>("conflict")),
        ("keepHead" | "useAlternative", true) | ("restore", false)
    ) {
        return Err(invalid());
    }
    if sqlx::query_scalar::<_,i64>("SELECT count(*) FROM save_receipts r JOIN save_streams s ON s.id=r.stream WHERE s.owner=? AND r.expires>unixepoch()").bind(&c.user).fetch_one(&mut *c.tx).await? >= 512 {
        return Err(quota());
    }
    let mut current = q.expected_head.clone();
    if q.action != "keepHead" {
        current = uuid();
        let prior = revision(&mut c, &scope, &q.expected_head).await?;
        let old: Vec<Entry> = decode(prior.get("inventory"))?;
        let copied: Vec<Entry> = decode(source.get("inventory"))?;
        let kept: BTreeSet<_> = copied.iter().map(Entry::name).collect();
        let deleted: Vec<_> = old
            .iter()
            .map(Entry::name)
            .filter(|n| !kept.contains(n))
            .collect();
        sqlx::query("INSERT INTO save_revisions(id,stream,parent,device,restored_from,plan,inventory,deleted,snapshot) SELECT ?,stream,?,?,id,plan,inventory,?,snapshot FROM save_revisions WHERE stream=? AND id=?").bind(&current).bind(&q.expected_head).bind(&c.device).bind(encode(&deleted)?).bind(&stream).bind(&q.source_revision).execute(&mut *c.tx).await?;
        sqlx::query("UPDATE save_streams SET head=? WHERE id=?")
            .bind(&current)
            .bind(&stream)
            .execute(&mut *c.tx)
            .await?;
    }
    sqlx::query("UPDATE save_revisions SET conflict=0 WHERE id=? AND stream=?")
        .bind(&q.source_revision)
        .bind(&stream)
        .execute(&mut *c.tx)
        .await?;
    let result = json!({"revisionId":current});
    sqlx::query("INSERT OR REPLACE INTO save_receipts VALUES(?,?,?,?,unixepoch()+86400)")
        .bind(&stream)
        .bind(key)
        .bind(fingerprint)
        .bind(encode(&result)?)
        .execute(&mut *c.tx)
        .await?;
    retain(&mut c.tx, &stream).await?;
    c.tx.commit().await?;
    Ok(Json(result))
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Delete {
    confirm_group: String,
    expected_head: Value,
}
async fn erase(
    State(s): State<AuthState>,
    Path(scope): Path<Scope>,
    h: HeaderMap,
    Json(q): Json<Delete>,
) -> Result<StatusCode> {
    let mut c = identity_context(&s, &h, true).await?;
    let id = stream(&mut c, &scope).await?.ok_or_else(missing)?;
    let head: Option<String> = sqlx::query_scalar("SELECT head FROM save_streams WHERE id=?")
        .bind(&id)
        .fetch_one(&mut *c.tx)
        .await?;
    if q.confirm_group != scope.1 || json!(head) != q.expected_head {
        return Err(CatalogError::Conflict.into());
    }
    sqlx::query("DELETE FROM save_streams WHERE id=?")
        .bind(id)
        .execute(&mut *c.tx)
        .await?;
    gc(&mut c.tx).await?;
    c.tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}
async fn overview(State(s): State<AuthState>, h: HeaderMap) -> Result<Json<Value>> {
    let actor = authorize(&s, &h, false).await?;
    if h.contains_key(header::AUTHORIZATION)
        && !h
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.starts_with("Bearer ad_device_"))
    {
        return Err(CatalogError::Forbidden.into());
    }
    let mut tx = s.pool.begin().await?;
    check_current_credential(&mut tx, &s, &h, &actor.id).await?;
    let rows=sqlx::query("SELECT a.id,a.name,r.id release_id,r.version,r.build_platform FROM apps a JOIN users u ON u.id=? AND u.status='active' JOIN declaration_documents d ON d.scope='App' AND d.resource_id=a.id JOIN declaration_revisions v ON v.id=d.revision_id JOIN releases r ON r.app_id=a.id WHERE (a.owner_id=u.id OR u.server_admin OR (a.state='Published' AND a.visibility='Public' AND r.state='Published')) AND json_type(v.data_json,'$.appDepot.userData')='object' ORDER BY a.name,r.publication_order DESC").bind(&actor.id).fetch_all(&mut *tx).await?;
    let builds=rows.iter().map(|r|json!({"appId":r.get::<String,_>("id"),"name":r.get::<String,_>("name"),"releaseId":r.get::<String,_>("release_id"),"version":r.get::<Option<String>,_>("version"),"platform":r.get::<Option<String>,_>("build_platform")})).collect::<Vec<_>>();
    let usage: i64 =
        sqlx::query_scalar("SELECT coalesce(sum(length(bytes)),0) FROM save_blobs WHERE owner=?")
            .bind(&actor.id)
            .fetch_one(&mut *tx)
            .await?;
    let rows=sqlx::query("SELECT s.app,CASE WHEN a.owner_id=u.id OR u.server_admin OR (a.visibility='Public' AND a.state='Published') THEN a.name ELSE 'Unavailable application' END name,s.group_id,s.format,s.head FROM save_streams s JOIN apps a ON a.id=s.app JOIN users u ON u.id=s.owner WHERE u.id=? AND u.status='active' ORDER BY name,s.group_id,s.format").bind(&actor.id).fetch_all(&mut *tx).await?;
    let streams=rows.iter().map(|r|json!({"appId":r.get::<String,_>("app"),"name":r.get::<String,_>("name"),"groupId":r.get::<String,_>("group_id"),"formatId":r.get::<String,_>("format"),"head":r.get::<Option<String>,_>("head")})).collect::<Vec<_>>();
    Ok(Json(
        json!({"builds":builds,"streams":streams,"bytesUsed":usage,"bytesLimit":USER_BYTES}),
    ))
}
pub fn router(s: AuthState) -> Router {
    let routes = Router::new()
        .route("/head", get(head))
        .route("/revisions", get(history))
        .route("/revisions/{rev}", get(detail))
        .route("/revisions/{rev}/entries/{index}/content", get(content))
        .route("/decisions", post(decide))
        .route("/data", axum::routing::delete(erase))
        .route("/uploads", post(prepare))
        .route("/uploads/{id}/commit", post(commit))
        .route("/uploads/{id}/entries/{index}", put(receive));
    Router::new()
        .route(
            "/admin/user-data/policy",
            get(admin_policy).put(admin_policy),
        )
        .route(
            "/admin/user-data/apps/{app}/policy",
            get(admin_policy).put(admin_policy),
        )
        .route("/me/user-data/apps/{app}/policy", put(personal_policy))
        .route("/me/user-data", get(overview))
        .route("/me/user-data/apps/{app}/declaration", get(discover))
        .route(
            "/me/user-data/apps/{app}/groups/{group}/preferences/{binding}",
            put(grant),
        )
        .nest(
            "/me/user-data/apps/{app}/groups/{group}/formats/{format}",
            routes,
        )
        .layer(axum::middleware::from_fn(crate::auth::private_response))
        .with_state(s)
}

pub(crate) async fn maintenance(pool: &sqlx::SqlitePool) -> Result<()> {
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    gc(&mut tx).await?;
    sqlx::query("DELETE FROM save_streams WHERE head IS NULL AND NOT EXISTS(SELECT 1 FROM save_uploads WHERE stream=save_streams.id) AND NOT EXISTS(SELECT 1 FROM save_revisions WHERE stream=save_streams.id)").execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(())
}
