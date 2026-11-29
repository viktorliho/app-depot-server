use crate::auth::{reader, ApiError, AuthState};
use app_depot_domain::{tree::validate_path, FileArtifactId, TreeArtifactId};
use axum::{
    body::Body,
    extract::{Path, Query, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
    Json, Router,
};
use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::Row;
use std::{
    collections::HashMap,
    path::{Path as FsPath, PathBuf},
    sync::Arc,
};
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio_util::io::ReaderStream;

#[derive(Clone)]
pub struct DownloadState {
    pub auth: AuthState,
    pub root: Arc<PathBuf>,
    pub import_enabled: bool,
}

fn problem(status: StatusCode, code: &str, title: &str) -> Response {
    (status, [(header::CONTENT_TYPE, "application/problem+json")], Json(json!({"type":format!("urn:app-depot:problem:{code}"),"title":title,"status":status.as_u16(),"code":code}))).into_response()
}

fn range(raw: &str, size: u64) -> Result<Option<(u64, u64)>, ()> {
    let Some(value) = raw.strip_prefix("bytes=") else {
        return Ok(None);
    };
    if value.contains(',') {
        return Ok(None);
    }
    let Some((first, last)) = value.split_once('-') else {
        return Ok(None);
    };
    if size == 0 {
        return Err(());
    }
    if first.is_empty() {
        let suffix: u64 = last.parse().map_err(|_| ())?;
        if suffix == 0 {
            return Err(());
        }
        return Ok(Some((size.saturating_sub(suffix), size)));
    }
    let start: u64 = first.parse().map_err(|_| ())?;
    if start >= size {
        return Err(());
    }
    let end = if last.is_empty() {
        size
    } else {
        let inclusive: u64 = last.parse().map_err(|_| ())?;
        if inclusive < start {
            return Err(());
        }
        inclusive.saturating_add(1).min(size)
    };
    Ok(Some((start, end)))
}

async fn content(
    State(state): State<DownloadState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let principal = reader(&state.auth, &headers).await?;
    let parsed = FileArtifactId::parse(&id)
        .ok_or_else(|| ApiError::from(app_depot_application::upload::UploadError::NotFound))?;
    let digest = parsed.as_str().strip_prefix("adfile:sha256:").unwrap();
    let row = sqlx::query("SELECT c.size FROM artifacts f JOIN cas_objects c ON c.digest=f.digest JOIN associations x ON x.artifact_id=f.id JOIN releases r ON r.id=x.release_id JOIN apps a ON a.id=r.app_id WHERE f.id=? AND (a.owner_id=? OR ?=1 OR (a.visibility='Public' AND r.state='Published')) LIMIT 1")
        .bind(&id).bind(principal.as_ref().map(|actor| actor.id.as_str()).unwrap_or("")).bind(principal.as_ref().map(|actor| actor.server_admin as i64).unwrap_or(0)).fetch_optional(&state.auth.pool).await
        .map_err(|_| ApiError::from(app_depot_application::upload::UploadError::Retryable("database unavailable".into())))?
        .ok_or_else(|| ApiError::from(app_depot_application::upload::UploadError::NotFound))?;
    let size = row.get::<i64, _>("size") as u64;
    serve_blob(&state.root, digest, size, &headers).await
}

async fn artifact(
    State(state): State<DownloadState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let principal = reader(&state.auth, &headers).await?;
    if FileArtifactId::parse(&id).is_none() && TreeArtifactId::parse(&id).is_none() {
        return Err(app_depot_application::upload::UploadError::NotFound.into());
    }
    let row = sqlx::query("SELECT f.kind, f.size FROM artifacts f JOIN associations x ON x.artifact_id=f.id JOIN releases r ON r.id=x.release_id JOIN apps a ON a.id=r.app_id WHERE f.id=? AND (a.owner_id=? OR ?=1 OR (a.visibility='Public' AND r.state='Published')) LIMIT 1")
        .bind(&id).bind(principal.as_ref().map(|actor| actor.id.as_str()).unwrap_or("")).bind(principal.as_ref().map(|actor| actor.server_admin as i64).unwrap_or(0)).fetch_optional(&state.auth.pool).await
        .map_err(|error| app_depot_application::upload::UploadError::Retryable(error.to_string()))?
        .ok_or(app_depot_application::upload::UploadError::NotFound)?;
    let kind: String = row.get("kind");
    let mut response =
        Json(json!({"id":id,"kind":kind,"size":row.get::<i64, _>("size") as u64})).into_response();
    response.headers_mut().insert(
        header::ETAG,
        HeaderValue::from_str(&format!("\"artifact-{id}\"")).unwrap(),
    );
    Ok(response)
}

async fn inventory(
    State(state): State<DownloadState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    let principal = reader(&state.auth, &headers).await?;
    if TreeArtifactId::parse(&id).is_none() {
        return Err(app_depot_application::upload::UploadError::NotFound.into());
    }
    let visible: i64 = sqlx::query_scalar("SELECT count(*) FROM artifacts f JOIN associations x ON x.artifact_id=f.id JOIN releases r ON r.id=x.release_id JOIN apps a ON a.id=r.app_id WHERE f.id=? AND f.kind='Tree' AND (a.owner_id=? OR ?=1 OR (a.visibility='Public' AND r.state='Published'))")
        .bind(&id).bind(principal.as_ref().map(|actor| actor.id.as_str()).unwrap_or("")).bind(principal.as_ref().map(|actor| actor.server_admin as i64).unwrap_or(0)).fetch_one(&state.auth.pool).await
        .map_err(|error| app_depot_application::upload::UploadError::Retryable(error.to_string()))?;
    if visible == 0 {
        return Err(app_depot_application::upload::UploadError::NotFound.into());
    }
    let size = query
        .get("pageSize")
        .map(|value| value.parse::<usize>())
        .transpose()
        .map_err(|_| app_depot_application::upload::UploadError::Invalid)?
        .unwrap_or(100);
    if !(1..=1000).contains(&size) {
        return Err(app_depot_application::upload::UploadError::Invalid.into());
    }
    let parent = query.get("parent").map(String::as_str).unwrap_or("");
    let search = query.get("q").map(String::as_str).unwrap_or("");
    if (!parent.is_empty() && validate_path(parent).is_err())
        || (query.contains_key("parent") && !search.is_empty())
        || search.len() > 256
        || search.contains('\0')
    {
        return Err(app_depot_application::upload::UploadError::Invalid.into());
    }
    if !parent.is_empty() {
        let exists: i64 = sqlx::query_scalar("SELECT count(*) FROM artifact_entries WHERE artifact_id=? AND path=? AND entry_type='Directory'")
            .bind(&id).bind(parent).fetch_one(&state.auth.pool).await
            .map_err(|error| app_depot_application::upload::UploadError::Retryable(error.to_string()))?;
        if exists == 0 {
            return Err(app_depot_application::upload::UploadError::NotFound.into());
        }
    }
    let kind = query.get("kind").map(String::as_str).unwrap_or("");
    let order = query.get("order").map(String::as_str).unwrap_or("");
    if !matches!(kind, "" | "Directory" | "File") || !matches!(order, "" | "folders" | "size") {
        return Err(app_depot_application::upload::UploadError::Invalid.into());
    }
    let mut scope = format!(
        "{id}\0{}\0{}\0{parent}\0{search}",
        principal
            .as_ref()
            .map(|actor| actor.id.as_str())
            .unwrap_or("anonymous"),
        query.contains_key("parent")
    );
    if !kind.is_empty() || !order.is_empty() {
        scope.push_str(&format!("\0{kind}\0{order}"));
    }
    let binding = format!("{:x}", Sha256::digest(scope.as_bytes()));
    let offset = if let Some(cursor) = query.get("cursor") {
        let parts: Vec<&str> = cursor.split('.').collect();
        if parts.len() != 4
            || parts[0] != "a2"
            || parts[1] != binding
            || parts[3] != size.to_string()
        {
            return Err(app_depot_application::upload::UploadError::InvalidCursor.into());
        }
        let offset: usize = parts[2]
            .parse()
            .map_err(|_| app_depot_application::upload::UploadError::InvalidCursor)?;
        if offset == 0 || !offset.is_multiple_of(size) || offset > i64::MAX as usize {
            return Err(app_depot_application::upload::UploadError::InvalidCursor.into());
        }
        offset
    } else {
        0
    };
    let order_by = match order {
        "folders" => "entry_type, path COLLATE BINARY",
        "size" => "entry_type, size DESC, path COLLATE BINARY",
        _ => "path COLLATE BINARY",
    };
    let sql = format!("SELECT path, entry_type, file_id, size, sha256, executable FROM artifact_entries WHERE artifact_id=? AND (CASE WHEN ?=1 THEN (CASE WHEN ?='' THEN instr(path,'/')=0 ELSE substr(path,1,length(?)+1)=?||'/' AND instr(substr(path,length(?)+2),'/')=0 END) WHEN ?!='' THEN instr(path,?)>0 ELSE 1 END)
         AND (?='' OR entry_type=?)
         ORDER BY {order_by} LIMIT ? OFFSET ?");
    let rows = sqlx::query(&sql)
        .bind(&id)
        .bind(query.contains_key("parent") as i64)
        .bind(parent)
        .bind(parent)
        .bind(parent)
        .bind(parent)
        .bind(search)
        .bind(search)
        .bind(kind)
        .bind(kind)
        .bind((size + 1) as i64)
        .bind(offset as i64)
        .fetch_all(&state.auth.pool)
        .await
        .map_err(|error| {
            app_depot_application::upload::UploadError::Retryable(error.to_string())
        })?;
    if offset > 0 && rows.is_empty() {
        return Err(app_depot_application::upload::UploadError::InvalidCursor.into());
    }
    let has_more = rows.len() > size;
    let mut items = Vec::new();
    for row in rows.iter().take(size) {
        let path: String = row.get("path");
        if row.get::<String, _>("entry_type") == "Directory" {
            items.push(json!({"type":"Directory","path":path}));
        } else {
            items.push(json!({"type":"File","path":path,
                "fileId":row.get::<Option<String>, _>("file_id").ok_or_else(|| app_depot_application::upload::UploadError::Retryable("artifact file ID missing".into()))?,
                "size":row.get::<Option<i64>, _>("size").ok_or_else(|| app_depot_application::upload::UploadError::Retryable("artifact size missing".into()))? as u64,
                "sha256":row.get::<Option<String>, _>("sha256").ok_or_else(|| app_depot_application::upload::UploadError::Retryable("artifact digest missing".into()))?,
                "executable":row.get::<Option<i64>, _>("executable").ok_or_else(|| app_depot_application::upload::UploadError::Retryable("artifact executable missing".into()))? != 0}));
        }
    }
    let next_cursor = has_more.then(|| format!("a2.{binding}.{}.{size}", offset + size));
    let mut response = Json(json!({"items":items,"nextCursor":next_cursor})).into_response();
    response.headers_mut().insert(
        header::ETAG,
        HeaderValue::from_str(&format!("\"artifact-{id}\"")).unwrap(),
    );
    Ok(response)
}

async fn tree_file(
    State(state): State<DownloadState>,
    headers: HeaderMap,
    Path((id, file_id)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    let principal = reader(&state.auth, &headers).await?;
    if TreeArtifactId::parse(&id).is_none() {
        return Err(app_depot_application::upload::UploadError::NotFound.into());
    }
    let row = sqlx::query("SELECT e.sha256, e.size FROM artifact_entries e JOIN artifacts f ON f.id=e.artifact_id JOIN associations x ON x.artifact_id=f.id JOIN releases r ON r.id=x.release_id JOIN apps a ON a.id=r.app_id WHERE e.artifact_id=? AND e.file_id=? AND e.entry_type='File' AND (a.owner_id=? OR ?=1 OR (a.visibility='Public' AND r.state='Published')) LIMIT 1")
        .bind(&id).bind(&file_id).bind(principal.as_ref().map(|actor| actor.id.as_str()).unwrap_or("")).bind(principal.as_ref().map(|actor| actor.server_admin as i64).unwrap_or(0))
        .fetch_optional(&state.auth.pool).await.map_err(|error| app_depot_application::upload::UploadError::Retryable(error.to_string()))?
        .ok_or(app_depot_application::upload::UploadError::NotFound)?;
    let digest: String = row.get::<Option<String>, _>("sha256").ok_or_else(|| {
        app_depot_application::upload::UploadError::Retryable("artifact digest missing".into())
    })?;
    let size = row.get::<Option<i64>, _>("size").ok_or_else(|| {
        app_depot_application::upload::UploadError::Retryable("artifact size missing".into())
    })? as u64;
    serve_blob(&state.root, &digest, size, &headers).await
}

pub(crate) async fn serve_blob(
    root: &FsPath,
    digest: &str,
    size: u64,
    headers: &HeaderMap,
) -> Result<Response, ApiError> {
    let path = root.join("cas").join(&digest[..2]).join(digest);
    let checked_path = path.clone();
    let expected = digest.to_owned();
    let valid = tokio::task::spawn_blocking(move || -> std::io::Result<bool> {
        use sha2::{Digest, Sha256};
        use std::io::Read;
        let mut file = std::fs::File::open(checked_path)?;
        let mut hash = Sha256::new();
        let mut bytes = [0u8; 65536];
        let mut length = 0u64;
        loop {
            let count = file.read(&mut bytes)?;
            if count == 0 {
                break;
            }
            length += count as u64;
            hash.update(&bytes[..count]);
        }
        Ok(length == size && format!("{:x}", hash.finalize()) == expected)
    })
    .await
    .map_err(|_| ApiError::server())?
    .map_err(|_| ApiError::server())?;
    if !valid {
        return Err(ApiError::server());
    }
    serve_file(path, size, format!("\"adfile-{digest}\""), headers).await
}

pub(crate) async fn serve_file(
    path: PathBuf,
    size: u64,
    etag: String,
    headers: &HeaderMap,
) -> Result<Response, ApiError> {
    let meta = path.symlink_metadata().map_err(|_| {
        ApiError::from(app_depot_application::upload::UploadError::Retryable(
            "CAS unavailable".into(),
        ))
    })?;
    if !meta.is_file() || meta.file_type().is_symlink() || meta.len() != size {
        return Err(app_depot_application::upload::UploadError::Retryable(
            "CAS identity invalid".into(),
        )
        .into());
    }
    let use_range = headers
        .get(header::IF_RANGE)
        .and_then(|v| v.to_str().ok())
        .is_none_or(|v| v == etag);
    let selection = if use_range {
        headers
            .get(header::RANGE)
            .and_then(|v| v.to_str().ok())
            .map(|v| range(v, size))
            .transpose()
    } else {
        Ok(None)
    };
    let selected = match selection {
        Ok(value) => value.flatten(),
        Err(()) => {
            let mut response = problem(
                StatusCode::RANGE_NOT_SATISFIABLE,
                "range_not_satisfiable",
                "Range not satisfiable",
            );
            response.headers_mut().insert(
                header::CONTENT_RANGE,
                HeaderValue::from_str(&format!("bytes */{size}")).unwrap(),
            );
            return Ok(response);
        }
    };
    let (start, end, status) = selected
        .map(|(a, b)| (a, b, StatusCode::PARTIAL_CONTENT))
        .unwrap_or((0, size, StatusCode::OK));
    let mut file = tokio::fs::File::open(path).await.map_err(|_| {
        ApiError::from(app_depot_application::upload::UploadError::Retryable(
            "CAS unavailable".into(),
        ))
    })?;
    file.seek(std::io::SeekFrom::Start(start))
        .await
        .map_err(|_| {
            ApiError::from(app_depot_application::upload::UploadError::Retryable(
                "CAS unavailable".into(),
            ))
        })?;
    let body = Body::from_stream(ReaderStream::new(file.take(end - start)));
    let mut response = (status, body).into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    response
        .headers_mut()
        .insert(header::ETAG, HeaderValue::from_str(&etag).unwrap());
    response
        .headers_mut()
        .insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    response.headers_mut().insert(
        header::CONTENT_LENGTH,
        HeaderValue::from_str(&(end - start).to_string()).unwrap(),
    );
    if status == StatusCode::PARTIAL_CONTENT {
        response.headers_mut().insert(
            header::CONTENT_RANGE,
            HeaderValue::from_str(&format!("bytes {start}-{}/{size}", end - 1)).unwrap(),
        );
    }
    Ok(response)
}

async fn capabilities(
    State(state): State<DownloadState>,
) -> Result<Response, crate::auth::ApiError> {
    let id = crate::auth::server_id(&state.auth.pool).await?;
    let anonymous = crate::auth::anonymous_read_enabled(&state.auth.pool).await?;
    let features: Vec<&str> = if state.import_enabled {
        vec!["serverImport"]
    } else {
        vec![]
    };
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(
        json!({"userDataPolicyVersion":1,"userDataVersions":[1],"anonymousReadEnabled":anonymous,"serverId":id,"apiVersion":"1.0.0","recipeVersions":[1],"build":embedded_build_info(),"ingestionModes":["BareFile","BareTree","ZipImport"],"zipMethods":["Store","Deflate"],"treeIdentity":"adtree:v1:sha256","fileIdentity":"adfile:sha256","uploadRanges":true,"downloadRanges":true,
        "limits":{"maxPageSize":1000,"maxConcurrentRanges":8,"maxUploadBytes":1125899906842624u64},"features":features}),
    )).into_response())
}

fn build_info(version: Option<&str>, revision: Option<&str>) -> serde_json::Value {
    let valid_version = version.filter(|value| {
        value.starts_with('v')
            && value[1..].split('.').count() == 3
            && value[1..]
                .split('.')
                .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
    });
    let valid_revision = revision
        .filter(|value| value.len() == 40 && value.bytes().all(|byte| byte.is_ascii_hexdigit()));
    json!({"version":valid_version,"revision":valid_revision})
}

fn embedded_build_info() -> serde_json::Value {
    build_info(
        option_env!("APP_DEPOT_BUILD_VERSION"),
        option_env!("APP_DEPOT_BUILD_REVISION"),
    )
}

static DISCOVERY_SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);

async fn installation_discovery(
    State(state): State<DownloadState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    use app_depot_application::upload::UploadError;
    use std::{
        collections::{BTreeMap, BTreeSet},
        io,
        os::unix::fs::OpenOptionsExt,
    };
    let actor = crate::auth::authorize(&state.auth, &headers, true).await?;
    let artifact_id: String = sqlx::query_scalar(
        "SELECT x.artifact_id FROM associations x JOIN releases r ON r.id=x.release_id JOIN apps a ON a.id=r.app_id WHERE x.id=? AND (a.owner_id=? OR ?=1)"
    ).bind(&id).bind(&actor.id).bind(actor.server_admin)
        .fetch_optional(&state.auth.pool).await.map_err(|_| ApiError::server())?
        .ok_or(UploadError::NotFound)?;
    if TreeArtifactId::parse(&artifact_id).is_none() {
        return Ok(problem(
            StatusCode::UNPROCESSABLE_ENTITY,
            "discovery_tree_required",
            "Choose a Tree Artifact",
        ));
    }
    let Ok(slot) = DISCOVERY_SLOTS.try_acquire() else {
        return Ok(problem(
            StatusCode::TOO_MANY_REQUESTS,
            "discovery_busy",
            "Installation discovery is busy; retry shortly",
        ));
    };
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT path, sha256 FROM artifact_entries WHERE artifact_id=? AND entry_type='File' LIMIT 100001"
    ).bind(artifact_id).fetch_all(&state.auth.pool).await.map_err(|_| ApiError::server())?;
    if rows.len() > 100_000 {
        return Ok(problem(
            StatusCode::UNPROCESSABLE_ENTITY,
            "discovery_inventory_limit",
            "Artifact inventory exceeds discovery limit",
        ));
    }
    let flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let _cancel = crate::server_import::CancelOnDrop(flag.clone());
    let report = tokio::task::spawn_blocking(move || {
        let _slot = slot;
        let hashes: BTreeMap<_, _> = rows
            .iter()
            .map(|(path, hash)| (path.as_str(), hash.as_str()))
            .collect();
        let paths = hashes.keys().copied().collect();
        crate::discovery::inspect(
            &paths,
            &BTreeSet::new(),
            |path| {
                let hash = hashes
                    .get(path)
                    .copied()
                    .filter(|hash| hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
                    .ok_or(io::ErrorKind::InvalidData)?;
                let file = std::fs::OpenOptions::new()
                    .read(true)
                    .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                    .open(state.root.join("cas").join(&hash[..2]).join(hash))?;
                if !file.metadata()?.is_file() {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                Ok(Box::new(file))
            },
            &flag,
            Some(&hashes),
        )
    })
    .await
    .map_err(|_| ApiError::server())?;
    let report = serde_json::to_value(report).map_err(|_| ApiError::server())?;
    let prerequisites =
        app_depot_infrastructure::installation::discovery_prerequisites(&report, &id, None);
    let unresolved = app_depot_infrastructure::installation::discovery_notes(&report);
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({"report":report,"prerequisites":prerequisites,"unresolved":unresolved})),
    )
        .into_response())
}

pub fn router(state: DownloadState) -> Router {
    Router::new()
        .route("/capabilities", get(capabilities))
        .route(
            "/associations/{id}/installation/discover",
            axum::routing::post(installation_discovery),
        )
        .route("/artifacts/{artifact_id}", get(artifact))
        .route("/artifacts/{artifact_id}/content", get(content))
        .route("/artifacts/{artifact_id}/inventory", get(inventory))
        .route("/artifacts/{artifact_id}/files/{file_id}", get(tree_file))
        .with_state(state)
}

#[cfg(test)]
mod build_info_tests {
    use super::{build_info, embedded_build_info};

    #[test]
    fn release_metadata_and_development_fallback() {
        let release = build_info(
            Some("v0.4.2"),
            Some("08c749b1124624d33af38a99e03d24ad45ee8564"),
        );
        assert_eq!(release["version"], "v0.4.2");
        assert_eq!(
            release["revision"],
            "08c749b1124624d33af38a99e03d24ad45ee8564"
        );
        assert!(build_info(None, None)["version"].is_null());
        assert!(build_info(Some("latest"), Some("not-a-revision"))["revision"].is_null());
        assert!(build_info(Some("latest"), None)["version"].is_null());
        assert_eq!(
            embedded_build_info(),
            build_info(
                option_env!("APP_DEPOT_BUILD_VERSION"),
                option_env!("APP_DEPOT_BUILD_REVISION")
            )
        );
    }
}
