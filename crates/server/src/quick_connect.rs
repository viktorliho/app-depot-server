use super::*;
use rand::Rng;
use sqlx::Row;
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Device {
    device_id: String,
    name: String,
    client_type: String,
    platform: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Code {
    code: String,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Poll {
    device_secret: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Decision {
    code: String,
    approve: bool,
}

fn limited(state: &AuthState, headers: &HeaderMap, bucket: &str) -> Result<(), ApiError> {
    let source = headers
        .get("x-app-depot-source")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse().ok())
        .unwrap_or(IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED));
    let allowed = state
        .pair_attempts
        .lock()
        .map_err(|_| ApiError::server())?
        .admit(source, format!("{bucket}/{source}"));
    if allowed {
        Ok(())
    } else {
        Err(ApiError::problem(
            StatusCode::TOO_MANY_REQUESTS,
            "slow_down",
            "Please wait before trying again",
        ))
    }
}
fn code_hash(state: &AuthState, code: &str) -> Result<String, ApiError> {
    if code.len() != 8 || !code.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err(CatalogError::Invalid.into());
    }
    Ok(state.mac("quick-connect:", &code.to_ascii_uppercase()))
}
fn unavailable() -> ApiError {
    ApiError::problem(
        StatusCode::GONE,
        "request_unavailable",
        "Request expired, invalid or already decided",
    )
}

fn validate_device(device: &Device) -> Result<(), ApiError> {
    Uuid::parse_str(&device.device_id).map_err(|_| CatalogError::Invalid)?;
    if [&device.name, &device.client_type, &device.platform]
        .iter()
        .any(|v| v.trim().is_empty() || v.len() > 100 || v.chars().any(char::is_control))
    {
        return Err(CatalogError::Invalid.into());
    }
    Ok(())
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DeviceLogin {
    username: String,
    password: String,
    device: Device,
}

async fn device_login(
    State(state): State<AuthState>,
    headers: HeaderMap,
    Json(input): Json<DeviceLogin>,
) -> Result<Json<Value>, ApiError> {
    validate_device(&input.device)?;
    let (actor, version) =
        password_login(&state, &headers, &input.username, &input.password).await?;
    let mut tx = state
        .pool
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(|_| ApiError::server())?;
    let response = issue_device(&mut tx, &actor.id, Some(version), &input.device).await?;
    tx.commit().await.map_err(|_| ApiError::server())?;
    Ok(Json(response))
}
async fn issue_device(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    user: &str,
    version: Option<i64>,
    device: &Device,
) -> Result<Value, ApiError> {
    let token = format!("ad_device_{}", auth::random_secret());
    let session = Uuid::new_v4().to_string();
    let inserted=sqlx::query("INSERT INTO device_sessions(id,verifier,user_id,name,client,platform,device_id,created_at,last_seen,expires_at)
        SELECT ?,?,id,?,?,?,?,unixepoch(),unixepoch(),unixepoch()+31536000 FROM users WHERE id=? AND status='active' AND (? IS NULL OR etag_version=?)")
        .bind(&session).bind(auth::hash_secret(&token)).bind(&device.name).bind(&device.client_type).bind(&device.platform).bind(&device.device_id).bind(user).bind(version).bind(version)
        .execute(&mut **tx).await.map_err(|_|ApiError::server())?;
    if inserted.rows_affected() != 1 {
        return Err(ApiError::unauthenticated());
    }
    sqlx::query("INSERT INTO security_events(event,actor,subject) VALUES('device_login',?,?)")
        .bind(user)
        .bind(user)
        .execute(&mut **tx)
        .await
        .map_err(|_| ApiError::server())?;
    Ok(json!({"status":"authorized","sessionId":session,"token":token}))
}
async fn start(
    State(state): State<AuthState>,
    headers: HeaderMap,
    Json(device): Json<Device>,
) -> Result<Json<Value>, ApiError> {
    limited(&state, &headers, "start")?;
    validate_device(&device)?;
    let secret = auth::random_secret();
    let alphabet = b"23456789ABCDEFGHJKLMNPQRSTUVWXYZ";
    let code: String = (0..8)
        .map(|_| alphabet[rand::rngs::OsRng.gen_range(0..alphabet.len())] as char)
        .collect();
    let mut tx = state
        .pool
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(|_| ApiError::server())?;
    sqlx::query("DELETE FROM device_authorizations WHERE expires_at<=unixepoch()")
        .execute(&mut *tx)
        .await
        .map_err(|_| ApiError::server())?;
    sqlx::query("INSERT INTO device_authorizations(verifier,code_verifier,name,client,platform,device_id,state,expires_at,next_poll) VALUES(?,?,?,?,?,?,'pending',unixepoch()+300,unixepoch()+5)")
 .bind(auth::hash_secret(&secret)).bind(code_hash(&state,&code)?).bind(device.name).bind(device.client_type).bind(device.platform).bind(Uuid::parse_str(&device.device_id).map_err(|_|CatalogError::Invalid)?.to_string()).execute(&mut *tx).await.map_err(|_|ApiError::server())?;
    tx.commit().await.map_err(|_| ApiError::server())?;
    Ok(Json(
        json!({"deviceSecret":secret,"userCode":code,"expiresIn":300,"interval":5,"verificationPath":"/account"}),
    ))
}
async fn preview(
    State(state): State<AuthState>,
    headers: HeaderMap,
    Json(input): Json<Code>,
) -> Result<Json<Value>, ApiError> {
    let actor = authorize(&state, &headers, true).await?;
    limited(&state, &headers, "code")?;
    let row=sqlx::query("SELECT name,client,platform,state,expires_at FROM device_authorizations WHERE code_verifier=?")
        .bind(code_hash(&state,&input.code)?).fetch_optional(&state.pool).await.map_err(|_|ApiError::server())?
        .ok_or_else(||ApiError::problem(StatusCode::NOT_FOUND,"invalid_code","Unknown device code"))?;
    if row.get::<i64, _>("expires_at") <= auth::now() {
        return Err(ApiError::problem(
            StatusCode::GONE,
            "code_expired",
            "This device code has expired",
        ));
    }
    match row.get::<&str, _>("state") {
        "pending" => {}
        "denied" => {
            return Err(ApiError::problem(
                StatusCode::CONFLICT,
                "device_denied",
                "This device request was denied",
            ))
        }
        _ => {
            return Err(ApiError::problem(
                StatusCode::CONFLICT,
                "code_used",
                "This device request was already approved",
            ))
        }
    }
    Ok(Json(
        json!({"account":actor.username,"name":row.get::<String,_>("name"),"clientType":row.get::<String,_>("client"),"platform":row.get::<String,_>("platform")}),
    ))
}
async fn decide(
    State(state): State<AuthState>,
    headers: HeaderMap,
    Json(input): Json<Decision>,
) -> Result<StatusCode, ApiError> {
    let actor = authorize(&state, &headers, true).await?;
    limited(&state, &headers, "decision")?;
    let mut tx = state
        .pool
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(|_| ApiError::server())?;
    check_current_credential(&mut tx, &state, &headers, &actor.id).await?;
    let result=sqlx::query("UPDATE device_authorizations SET state=?,user_id=? WHERE code_verifier=? AND state='pending' AND expires_at>unixepoch() AND EXISTS(SELECT 1 FROM users WHERE id=? AND status='active')")
 .bind(if input.approve{"approved"}else{"denied"}).bind(&actor.id).bind(code_hash(&state,&input.code)?).bind(&actor.id).execute(&mut *tx).await.map_err(|_|ApiError::server())?;
    if result.rows_affected() != 1 {
        return Err(unavailable());
    }
    sqlx::query("INSERT INTO security_events(event,actor,subject) VALUES(?,?,?)")
        .bind(if input.approve {
            "device_approved"
        } else {
            "device_denied"
        })
        .bind(&actor.id)
        .bind(&actor.id)
        .execute(&mut *tx)
        .await
        .map_err(|_| ApiError::server())?;
    tx.commit().await.map_err(|_| ApiError::server())?;
    Ok(StatusCode::NO_CONTENT)
}
async fn poll(
    State(state): State<AuthState>,
    Json(input): Json<Poll>,
) -> Result<Json<Value>, ApiError> {
    if input.device_secret.len() != 64 {
        return Err(unavailable());
    }
    let verifier = auth::hash_secret(&input.device_secret);
    // Unknown secrets incur only an indexed read.
    let next: Option<i64> = sqlx::query_scalar(
        "SELECT next_poll FROM device_authorizations WHERE verifier=? AND expires_at>unixepoch()",
    )
    .bind(&verifier)
    .fetch_optional(&state.pool)
    .await
    .map_err(|_| ApiError::server())?;
    if next.ok_or_else(unavailable)? > auth::now() {
        return Err(ApiError::problem(
            StatusCode::TOO_MANY_REQUESTS,
            "slow_down",
            "Wait five seconds",
        ));
    }
    let mut tx = state
        .pool
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(|_| ApiError::server())?;
    let row=sqlx::query("UPDATE device_authorizations SET next_poll=unixepoch()+5 WHERE verifier=? AND next_poll<=unixepoch() AND expires_at>unixepoch() RETURNING state,user_id,name,client,platform,device_id").bind(&verifier).fetch_optional(&mut *tx).await.map_err(|_|ApiError::server())?.ok_or_else(unavailable)?;
    let outcome: String = row.get("state");
    let response = match outcome.as_str() {
        "approved" => {
            let device = Device {
                name: row.get("name"),
                client_type: row.get("client"),
                platform: row.get("platform"),
                device_id: row.get("device_id"),
            };
            let response = issue_device(&mut tx, row.get("user_id"), None, &device).await?;
            sqlx::query("UPDATE device_authorizations SET state='used' WHERE verifier=?")
                .bind(&verifier)
                .execute(&mut *tx)
                .await
                .map_err(|_| ApiError::server())?;
            response
        }
        "denied" => json!({"status":"denied"}),
        "pending" => json!({"status":"pending"}),
        _ => return Err(unavailable()),
    };
    tx.commit().await.map_err(|_| ApiError::server())?;
    Ok(Json(response))
}
pub(super) fn routes() -> Router<AuthState> {
    Router::new()
        .route("/auth/device-sessions", post(device_login))
        .route("/auth/quick-connect", post(start))
        .route("/auth/quick-connect/preview", post(preview))
        .route("/auth/quick-connect/decision", post(decide))
        .route("/auth/quick-connect/poll", post(poll))
}

#[cfg(test)]
mod tests {
    use super::*;
    use app_depot_infrastructure::{init_local, lock_local, open_catalog, LocalMode};
    #[tokio::test]
    async fn one_time_pairing_with_expiry_and_denial() {
        let directory = tempfile::tempdir().unwrap();
        init_local(directory.path(), "pair", LocalMode::Dev).unwrap();
        let lock = lock_local(directory.path(), "pair", LocalMode::Dev).unwrap();
        let pool = open_catalog(&lock).await.unwrap();
        let state = AuthState::from_key(pool.clone(), vec![1; 32]).unwrap();
        sqlx::query("INSERT INTO users(id,username,password_hash,server_admin,publish_permission) VALUES('user','user','unused',0,0)").execute(&pool).await.unwrap();
        let (pat, _) = auth::issue_token(&pool, "user").await.unwrap();
        let mut headers = HeaderMap::new();
        headers.insert("authorization", format!("Bearer {pat}").parse().unwrap());
        for mode in ["approve", "deny", "expire"] {
            let response = start(
                State(state.clone()),
                HeaderMap::new(),
                Json(Device {
                    device_id: Uuid::new_v4().to_string(),
                    name: "Synthetic Deck".into(),
                    client_type: "decky".into(),
                    platform: "linux".into(),
                }),
            )
            .await
            .ok()
            .unwrap()
            .0;
            let secret = response["deviceSecret"].as_str().unwrap().to_owned();
            let code = response["userCode"].as_str().unwrap().to_owned();
            let poll_now = || {
                poll(
                    State(state.clone()),
                    Json(Poll {
                        device_secret: secret.clone(),
                    }),
                )
            };
            assert!(poll_now().await.is_err());
            let execute = |approve| {
                decide(
                    State(state.clone()),
                    headers.clone(),
                    Json(Decision {
                        code: code.clone(),
                        approve,
                    }),
                )
            };
            assert!(preview(
                State(state.clone()),
                headers.clone(),
                Json(Code { code: code.clone() })
            )
            .await
            .is_ok());
            if mode == "expire" {
                sqlx::query("UPDATE device_authorizations SET expires_at=0,next_poll=0")
                    .execute(&pool)
                    .await
                    .unwrap();
                assert!(execute(true).await.is_err());
                assert!(poll_now().await.is_err());
                continue;
            }
            assert!(execute(mode == "approve").await.is_ok());
            assert!(execute(true).await.is_err());
            sqlx::query("UPDATE device_authorizations SET next_poll=0")
                .execute(&pool)
                .await
                .unwrap();
            if mode == "deny" {
                assert_eq!(poll_now().await.ok().unwrap().0["status"], "denied");
                continue;
            }
            let (a, b) = tokio::join!(poll_now(), poll_now());
            assert_ne!(a.is_ok(), b.is_ok());
            let token = a.or(b).ok().unwrap().0["token"]
                .as_str()
                .unwrap()
                .to_owned();
            assert_eq!(
                auth::bearer_principal(&pool, &token)
                    .await
                    .unwrap()
                    .unwrap()
                    .id,
                "user"
            );
            sqlx::query("UPDATE users SET status='disabled' WHERE id='user'")
                .execute(&pool)
                .await
                .unwrap();
            assert!(auth::bearer_principal(&pool, &token)
                .await
                .unwrap()
                .is_none());
            sqlx::query("UPDATE users SET status='active' WHERE id='user'")
                .execute(&pool)
                .await
                .unwrap();
            assert!(auth::bearer_principal(&pool, &token)
                .await
                .unwrap()
                .is_none());
            let (replacement, _) = auth::issue_token(&pool, "user").await.unwrap();
            headers.insert(
                "authorization",
                format!("Bearer {replacement}").parse().unwrap(),
            );
        }
    }
}
