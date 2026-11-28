use crate::auth::{authorize, ApiError, AuthState};
use app_depot_infrastructure::catalog::CatalogError;
use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    routing::get,
    Json, Router,
};
use serde::Deserialize;
use sqlx::Row;

// Re-check current membership in the visible catalog in the same SQLite snapshot as the preference.
const ACCESS: &str = "
    FROM apps a
    JOIN users u ON u.id = ? AND u.status = 'active'
    WHERE (u.server_admin OR a.owner_id = u.id OR (a.state = 'Published' AND a.visibility = 'Public'))";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Preference {
    favorite: bool,
    hidden: bool,
}

pub fn router(state: AuthState) -> Router {
    Router::new()
        .route("/me/library", get(library))
        .route("/me/library/preferences", get(list))
        .route("/me/library/preferences/{id}", axum::routing::put(set))
        .layer(axum::middleware::from_fn(crate::auth::private_response))
        .with_state(state)
}

async fn library(
    State(state): State<AuthState>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    let actor = authorize(&state, &headers, false).await?;
    let sql=format!("SELECT a.id,a.name,a.slug,a.owner_id,a.kind,a.state,a.visibility,
      COALESCE((SELECT CAST(COALESCE(json_extract(r.data_json,'$.appDepot.summary'),json_extract(r.data_json,'$.appDepot.description')) AS TEXT) FROM declaration_documents d JOIN declaration_revisions r ON r.id=d.revision_id WHERE d.scope='App' AND d.resource_id=a.id),'') AS description,
      (SELECT json_group_array(json_object('platform',build_platform,'version',version)) FROM
        (SELECT build_platform,version,row_number() OVER(PARTITION BY build_platform ORDER BY publication_order DESC,id DESC) seq FROM releases WHERE app_id=a.id AND state='Published') WHERE seq=1) AS builds,
      EXISTS(SELECT 1 FROM library_preferences p WHERE p.app_id=a.id AND p.user_id=u.id AND p.favorite) AS favorite,
      EXISTS(SELECT 1 FROM library_preferences p WHERE p.app_id=a.id AND p.user_id=u.id AND p.hidden) AS hidden
      {ACCESS} ORDER BY a.name COLLATE NOCASE,a.id");
    let rows = sqlx::query(&sql)
        .bind(actor.id)
        .fetch_all(&state.pool)
        .await
        .map_err(|_| ApiError::server())?;
    let mut items = Vec::with_capacity(rows.len());
    for row in rows {
        let builds: serde_json::Value =
            serde_json::from_str(row.get("builds")).map_err(|_| ApiError::server())?;
        items.push(serde_json::json!({
            "id": row.get::<String,_>("id"),
            "name": row.get::<String,_>("name"),
            "slug": row.get::<String,_>("slug"),
            "ownerId": row.get::<String,_>("owner_id"),
            "state": row.get::<String,_>("state"),
            "visibility": row.get::<String,_>("visibility"),
            "kind": row.get::<String,_>("kind"),
            "description": row.get::<String,_>("description"),
            "builds": builds,
            "favorite": row.get::<bool,_>("favorite"),
            "hidden": row.get::<bool,_>("hidden")
        }));
    }
    Ok(Json(serde_json::json!({"items":items})))
}

async fn list(
    State(state): State<AuthState>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    let actor = authorize(&state, &headers, false).await?;
    let sql=format!("SELECT p.app_id,p.favorite,p.hidden FROM library_preferences p WHERE p.user_id=? AND p.app_id IN (SELECT a.id {ACCESS}) ORDER BY p.app_id");
    let rows = sqlx::query(&sql)
        .bind(&actor.id)
        .bind(&actor.id)
        .fetch_all(&state.pool)
        .await
        .map_err(|_| ApiError::server())?;
    Ok(Json(
        serde_json::json!({"items":rows.into_iter().map(|r|serde_json::json!({"appId":r.get::<String,_>("app_id"),"favorite":r.get::<bool,_>("favorite"),"hidden":r.get::<bool,_>("hidden")})).collect::<Vec<_>>()}),
    ))
}

async fn set(
    State(state): State<AuthState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(pref): Json<Preference>,
) -> Result<StatusCode, ApiError> {
    let actor = authorize(&state, &headers, true).await?;
    let mut tx = state
        .pool
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(|_| ApiError::server())?;
    let sql = format!("SELECT EXISTS(SELECT 1 {ACCESS} AND a.id=?)");
    if !sqlx::query_scalar::<_, bool>(&sql)
        .bind(&actor.id)
        .bind(&id)
        .fetch_one(&mut *tx)
        .await
        .map_err(|_| ApiError::server())?
    {
        return Err(CatalogError::NotFound.into());
    }
    if pref.favorite || pref.hidden {
        sqlx::query("INSERT INTO library_preferences(user_id,app_id,favorite,hidden) VALUES(?,?,?,?) ON CONFLICT(user_id,app_id) DO UPDATE SET favorite=excluded.favorite,hidden=excluded.hidden")
 .bind(&actor.id).bind(&id).bind(pref.favorite).bind(pref.hidden).execute(&mut *tx).await.map_err(|_|ApiError::server())?;
    } else {
        sqlx::query("DELETE FROM library_preferences WHERE user_id=? AND app_id=?")
            .bind(&actor.id)
            .bind(&id)
            .execute(&mut *tx)
            .await
            .map_err(|_| ApiError::server())?;
    }
    tx.commit().await.map_err(|_| ApiError::server())?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;
    use app_depot_infrastructure::{auth, init_local, lock_local, open_catalog, LocalMode};

    #[tokio::test]
    async fn preferences_follow_identity_and_current_catalog_access() {
        let root = tempfile::tempdir().unwrap();
        init_local(root.path(), "library", LocalMode::Dev).unwrap();
        let lock = lock_local(root.path(), "library", LocalMode::Dev).unwrap();
        let pool = open_catalog(&lock).await.unwrap();
        let state = AuthState::from_key(pool.clone(), vec![0; 32]).unwrap();
        let mut actors = Vec::new();
        for (id, admin, publish) in [
            ("alice", false, false),
            ("bob", false, false),
            ("publisher", false, true),
            ("admin", true, true),
        ] {
            sqlx::query("INSERT INTO users(id,username,password_hash,server_admin,publish_permission) VALUES(?,?,'synthetic',?,?)").bind(id).bind(id).bind(admin).bind(publish).execute(&pool).await.unwrap();
            let (token, _) = auth::issue_token(&pool, id).await.unwrap();
            let mut headers = HeaderMap::new();
            headers.insert("authorization", format!("Bearer {token}").parse().unwrap());
            actors.push(headers);
        }
        sqlx::query("INSERT INTO apps(id,name,slug,owner_id,visibility,state) VALUES('app','Example','example','publisher','Public','Published')").execute(&pool).await.unwrap();
        let update = |index: usize, favorite, hidden| {
            set(
                State(state.clone()),
                actors[index].clone(),
                Path("app".into()),
                Json(Preference { favorite, hidden }),
            )
        };
        let read = |index: usize| list(State(state.clone()), actors[index].clone());
        for index in 0..4 {
            assert!(update(index, true, false).await.is_ok());
        }
        assert!(update(0, true, true).await.is_ok());
        sqlx::query("UPDATE users SET username='renamed' WHERE id='alice'")
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(read(0).await.ok().unwrap().0["items"][0]["hidden"], true);
        assert_eq!(read(1).await.ok().unwrap().0["items"][0]["hidden"], false);
        assert!(update(1, false, false).await.is_ok());
        assert_eq!(
            read(1).await.ok().unwrap().0["items"],
            serde_json::json!([])
        );
        sqlx::query("UPDATE apps SET visibility='Private'")
            .execute(&pool)
            .await
            .unwrap();
        assert!(update(0, true, false).await.is_err());
        assert_eq!(
            read(0).await.ok().unwrap().0["items"],
            serde_json::json!([])
        );
        assert!(update(2, false, true).await.is_ok());
        assert!(update(3, false, true).await.is_ok());
        assert!(list(State(state.clone()), HeaderMap::new()).await.is_err());
    }
}
