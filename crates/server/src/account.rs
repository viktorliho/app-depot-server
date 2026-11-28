use super::*;
use sqlx::Row;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PasswordChange {
    current_password: String,
    new_password: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PasswordReset {
    new_password: String,
}

async fn change_password(
    State(state): State<AuthState>,
    headers: HeaderMap,
    Json(input): Json<PasswordChange>,
) -> Result<StatusCode, ApiError> {
    let actor = authorize(&state, &headers, true).await?;
    if !auth::valid_password(&input.new_password) {
        return Err(CatalogError::Invalid.into());
    }
    let old: String =
        sqlx::query_scalar("SELECT password_hash FROM users WHERE id=? AND status='active'")
            .bind(&actor.id)
            .fetch_optional(&state.pool)
            .await
            .map_err(|_| ApiError::server())?
            .ok_or_else(ApiError::unauthenticated)?;
    if auth::verify_password(&state.pool, &actor.username, &input.current_password)
        .await
        .map_err(|_| ApiError::server())?
        .is_none_or(|user| user.id != actor.id)
    {
        return Err(ApiError::problem(
            StatusCode::BAD_REQUEST,
            "password_verification_failed",
            "Current password verification failed",
        ));
    }
    let hash = auth::password_hash(&input.new_password)
        .await
        .map_err(|_| ApiError::server())?;
    let mut tx = state
        .pool
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(|_| ApiError::server())?;
    if sqlx::query("UPDATE users SET password_hash=?,modified_at=unixepoch(),etag_version=etag_version+1 WHERE id=? AND password_hash=? AND status='active'").bind(hash).bind(&actor.id).bind(old).execute(&mut *tx).await.map_err(|_|ApiError::server())?.rows_affected()!=1{return Err(ApiError::unauthenticated());}
    sqlx::query("INSERT INTO security_events(event,actor,subject) VALUES('password_changed',?,?)")
        .bind(&actor.id)
        .bind(&actor.id)
        .execute(&mut *tx)
        .await
        .map_err(|_| ApiError::server())?;
    tx.commit().await.map_err(|_| ApiError::server())?;
    Ok(StatusCode::NO_CONTENT)
}

async fn reset_password(
    State(state): State<AuthState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(input): Json<PasswordReset>,
) -> Result<StatusCode, ApiError> {
    let actor = authorize(&state, &headers, true).await?;
    if !actor.server_admin {
        return Err(ApiError::forbidden());
    }
    if !auth::valid_password(&input.new_password) {
        return Err(CatalogError::Invalid.into());
    }
    let hash = auth::password_hash(&input.new_password)
        .await
        .map_err(|_| ApiError::server())?;
    let mut tx = state
        .pool
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(|_| ApiError::server())?;
    if !sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM users WHERE id=? AND status='active' AND server_admin)",
    )
    .bind(&actor.id)
    .fetch_one(&mut *tx)
    .await
    .map_err(|_| ApiError::server())?
    {
        return Err(ApiError::forbidden());
    }
    if sqlx::query("UPDATE users SET password_hash=?,modified_at=unixepoch(),etag_version=etag_version+1 WHERE id=? AND status!='deleted'").bind(hash).bind(&id).execute(&mut *tx).await.map_err(|_|ApiError::server())?.rows_affected()!=1{return Err(CatalogError::NotFound.into());}
    sqlx::query("INSERT INTO security_events(event,actor,subject) VALUES('password_reset',?,?)")
        .bind(&actor.id)
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(|_| ApiError::server())?;
    tx.commit().await.map_err(|_| ApiError::server())?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Profile {
    display_name: String,
}

async fn profile(
    State(state): State<AuthState>,
    headers: HeaderMap,
    Json(input): Json<Profile>,
) -> Result<StatusCode, ApiError> {
    let actor = authorize(&state, &headers, true).await?;
    let name = input.display_name.trim();
    if name.is_empty() || name.len() > 256 || name.chars().any(char::is_control) {
        return Err(CatalogError::Invalid.into());
    }
    sqlx::query("UPDATE users SET display_name=?,modified_at=unixepoch(),etag_version=etag_version+1 WHERE id=? AND status='active'").bind(name).bind(actor.id).execute(&state.pool).await.map_err(|_|ApiError::server())?;
    Ok(StatusCode::NO_CONTENT)
}

async fn sessions(
    State(state): State<AuthState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let actor = authorize(&state, &headers, false).await?;
    let current = state.cookie_id(&headers).map(|id| auth::hash_secret(&id));
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(auth::hash_secret);
    let rows = sqlx::query(
        "SELECT 'browser' AS kind, session_id AS id, 'Browser' AS name, created_at, last_seen, expires_at,
                id_hash=? AS current_session, 'browser' AS client, '' AS platform
         FROM browser_sessions WHERE user_id=? AND expires_at>unixepoch() AND last_seen>unixepoch()-86400
         UNION ALL
         SELECT 'device', id, name, created_at, last_seen, expires_at, verifier=?, client, platform
         FROM device_sessions WHERE user_id=? AND expires_at>unixepoch() AND last_seen>unixepoch()-15552000
         ORDER BY last_seen DESC"
    ).bind(current).bind(&actor.id).bind(token).bind(&actor.id).fetch_all(&state.pool).await.map_err(|_|ApiError::server())?;
    let items = rows
        .iter()
        .map(|row| {
            json!({
                "kind":row.get::<String,_>("kind"),
                "id":row.get::<String,_>("id"),
                "name":row.get::<String,_>("name"),
                "createdAt":row.get::<i64,_>("created_at"),
                "lastActivity":row.get::<i64,_>("last_seen"),
                "expiresAt":row.get::<i64,_>("expires_at"),
                "clientType":row.get::<String,_>("client"),
                "platform":row.get::<String,_>("platform"),
                "current":row.get::<Option<bool>,_>("current_session").unwrap_or(false)
            })
        })
        .collect::<Vec<_>>();
    Ok(Json(json!({"items":items})))
}

async fn revoke(
    State(state): State<AuthState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    let actor = authorize(&state, &headers, true).await?;
    let mut tx = state
        .pool
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(|_| ApiError::server())?;
    for sql in [
        "DELETE FROM browser_sessions WHERE user_id=? AND session_id=?",
        "DELETE FROM device_sessions WHERE user_id=? AND id=?",
    ] {
        sqlx::query(sql)
            .bind(&actor.id)
            .bind(&id)
            .execute(&mut *tx)
            .await
            .map_err(|_| ApiError::server())?;
    }
    sqlx::query("INSERT INTO security_events(event,actor,subject) VALUES('session_revoked',?,?)")
        .bind(&actor.id)
        .bind(&actor.id)
        .execute(&mut *tx)
        .await
        .map_err(|_| ApiError::server())?;
    tx.commit().await.map_err(|_| ApiError::server())?;
    Ok(StatusCode::NO_CONTENT)
}

async fn revoke_all(
    State(state): State<AuthState>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    let actor = authorize(&state, &headers, true).await?;
    let mut tx = state
        .pool
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(|_| ApiError::server())?;
    for sql in [
        "DELETE FROM browser_sessions WHERE user_id=?",
        "DELETE FROM device_sessions WHERE user_id=?",
        "DELETE FROM device_authorizations WHERE user_id=?",
        "UPDATE users SET token_hash=NULL, token_issued_at=NULL WHERE id=?",
    ] {
        sqlx::query(sql)
            .bind(&actor.id)
            .execute(&mut *tx)
            .await
            .map_err(|_| ApiError::server())?;
    }
    sqlx::query(
        "INSERT INTO security_events(event,actor,subject) VALUES('signed_out_everywhere',?,?)",
    )
    .bind(&actor.id)
    .bind(&actor.id)
    .execute(&mut *tx)
    .await
    .map_err(|_| ApiError::server())?;
    tx.commit().await.map_err(|_| ApiError::server())?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct DeleteAccount {
    confirm_username: String,
}
pub(super) async fn delete_account(
    State(state): State<AuthState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(input): Json<DeleteAccount>,
) -> Result<StatusCode, ApiError> {
    let actor = authorize(&state, &headers, true).await?;
    if !actor.server_admin {
        return Err(ApiError::forbidden());
    }
    let mut tx = state
        .pool
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(|_| ApiError::server())?;
    let is_admin = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM users WHERE id=? AND server_admin AND status='active')",
    )
    .bind(&actor.id)
    .fetch_one(&mut *tx)
    .await
    .map_err(|_| ApiError::server())?;
    if !is_admin {
        return Err(ApiError::forbidden());
    }
    let (name, version): (String, i64) =
        sqlx::query_as("SELECT username,etag_version FROM users WHERE id=? AND status!='deleted'")
            .bind(&id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(|_| ApiError::server())?
            .ok_or(CatalogError::NotFound)?;
    if input.confirm_username != name {
        return Err(CatalogError::Invalid.into());
    }
    let expected = app_depot_infrastructure::catalog::etag("user", &id, version);
    let validator = headers
        .get(header::IF_MATCH)
        .ok_or(CatalogError::PreconditionRequired)?;
    if validator != expected.as_str() {
        return Err(CatalogError::StaleEtag.into());
    }
    if sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM apps WHERE owner_id=?)")
        .bind(&id)
        .fetch_one(&mut *tx)
        .await
        .map_err(|_| ApiError::server())?
    {
        return Err(ApiError::problem(
            StatusCode::CONFLICT,
            "account_owns_apps",
            "Account owns applications. Disable it to preserve ownership.",
        ));
    }
    let result=sqlx::query("UPDATE users SET username='deleted/'||id,username_key=NULL,display_name='',status='deleted',password_hash='!',server_admin=0,publish_permission=0,modified_at=unixepoch(),etag_version=etag_version+1 WHERE id=?").bind(&id).execute(&mut *tx).await;
    if let Err(e) = result {
        if e.as_database_error().is_some_and(|err| {
            matches!(
                err.message(),
                "last_active_admin" | "delete personal cloud data first"
            )
        }) {
            return Err(CatalogError::Conflict.into());
        }
        return Err(ApiError::server());
    }
    sqlx::query("DELETE FROM library_preferences WHERE user_id=?")
        .bind(&id)
        .execute(&mut *tx)
        .await
        .map_err(|_| ApiError::server())?;
    sqlx::query("INSERT INTO security_events(event,actor,subject) VALUES('account_deleted',?,?)")
        .bind(&actor.id)
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(|_| ApiError::server())?;
    tx.commit().await.map_err(|_| ApiError::server())?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) fn routes() -> Router<AuthState> {
    Router::new()
        .route("/me/profile", axum::routing::patch(profile))
        .route("/me/password", post(change_password))
        .route("/users/{user_id}/password", post(reset_password))
        .route("/me/sessions", get(sessions).delete(revoke_all))
        .route("/me/sessions/{id}", axum::routing::delete(revoke))
}
