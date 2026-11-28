use crate::auth::{authorize, reader, ApiError, AuthState};
use crate::catalog::json_response;
use app_depot_domain::recipe::{RecipeError, RecipeV1};
use app_depot_infrastructure::{catalog::CatalogError, recipes};
use axum::{
    extract::{
        rejection::{JsonRejection, QueryRejection},
        Path, Query, State,
    },
    http::{header, HeaderMap, HeaderValue, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde::Deserialize;

#[derive(Deserialize)]
struct Platform {
    platform: String,
}

fn recipe_input(input: Result<Json<RecipeV1>, JsonRejection>) -> Result<RecipeV1, ApiError> {
    input
        .map(|Json(recipe)| recipe)
        .map_err(|_| CatalogError::from(RecipeError::Invalid).into())
}

async fn definition(
    State(state): State<AuthState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let actor = reader(&state, &headers).await?;
    let (recipe, etag, candidate) = recipes::get(&state.pool, actor.as_ref(), &id).await?;
    let mut response = json_response(StatusCode::OK, None, etag, recipe)?;
    if candidate {
        response.headers_mut().insert(
            "app-depot-prepared-candidate",
            HeaderValue::from_static("true"),
        );
    }
    Ok(response)
}

async fn put(
    State(state): State<AuthState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    input: Result<Json<RecipeV1>, JsonRejection>,
) -> Result<Response, ApiError> {
    let actor = authorize(&state, &headers, true).await?;
    let recipe = recipe_input(input)?;
    let if_match = headers
        .get(header::IF_MATCH)
        .and_then(|value| value.to_str().ok());
    let etag = recipes::put(&state.pool, &actor, &id, if_match, &recipe).await?;
    json_response(StatusCode::OK, None, etag, recipe)
}

async fn preview(
    State(state): State<AuthState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    target: Result<Query<Platform>, QueryRejection>,
    input: Result<Json<RecipeV1>, JsonRejection>,
) -> Result<Json<recipes::Preview>, ApiError> {
    let actor = authorize(&state, &headers, true).await?;
    let recipe = recipe_input(input)?;
    let Query(target) = target.map_err(|_| CatalogError::from(RecipeError::Platform))?;
    Ok(Json(
        recipes::preview(&state.pool, &actor, &id, &target.platform, &recipe).await?,
    ))
}

async fn resolve(
    State(state): State<AuthState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    target: Result<Query<Platform>, QueryRejection>,
) -> Result<Response, ApiError> {
    let actor = reader(&state, &headers).await?;
    let Query(target) = target.map_err(|_| CatalogError::from(RecipeError::Platform))?;
    let lock = recipes::lock(&state.pool, actor.as_ref(), &id, &target.platform).await?;
    let stability = if lock.candidate {
        "candidate"
    } else if lock.pinned {
        "operator-pin"
    } else if lock.captured_at.is_some() {
        "publication"
    } else if lock.published {
        "legacy-dynamic"
    } else {
        "draft"
    };
    let captured = lock.captured_at;
    let mut response = Json(lock).into_response();
    response
        .headers_mut()
        .insert("app-depot-lock-origin", HeaderValue::from_static(stability));
    if let Some(time) = captured {
        response
            .headers_mut()
            .insert("app-depot-lock-time", time.into());
    }
    Ok(response)
}

async fn provenance(
    State(state): State<AuthState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(target): Query<Platform>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let actor = reader(&state, &headers).await?;
    Ok(Json(
        recipes::provenance(&state.pool, actor.as_ref(), &id, &target.platform).await?,
    ))
}
async fn read_tracking(
    State(state): State<AuthState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(target): Query<Platform>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let actor = authorize(&state, &headers, false).await?;
    let (policy, status) =
        recipes::tracking(&state.pool, &actor, &id, &target.platform, None).await?;
    Ok(Json(serde_json::json!({"policy":policy,"status":status})))
}
async fn set_tracking(
    State(state): State<AuthState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(target): Query<Platform>,
    Json(policy): Json<recipes::Tracking>,
) -> Result<StatusCode, ApiError> {
    let actor = authorize(&state, &headers, true).await?;
    recipes::tracking(&state.pool, &actor, &id, &target.platform, Some(policy)).await?;
    Ok(StatusCode::NO_CONTENT)
}
async fn check_update(
    State(state): State<AuthState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(target): Query<Platform>,
) -> Result<Json<recipes::Candidate>, ApiError> {
    let actor = authorize(&state, &headers, false).await?;
    Ok(Json(
        recipes::candidate(&state.pool, &actor, &id, &target.platform, false).await?,
    ))
}
async fn prepare_update(
    State(state): State<AuthState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(target): Query<Platform>,
) -> Result<Json<recipes::Candidate>, ApiError> {
    let actor = authorize(&state, &headers, true).await?;
    Ok(Json(
        recipes::candidate(&state.pool, &actor, &id, &target.platform, true).await?,
    ))
}
async fn pin(
    State(state): State<AuthState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    let actor = authorize(&state, &headers, true).await?;
    recipes::pin_legacy(&state.pool, &actor, &id).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub fn router(state: AuthState) -> Router {
    Router::new()
        .route("/releases/{release_id}/recipe/provenance", get(provenance))
        .route(
            "/releases/{release_id}/recipe/tracking",
            get(read_tracking).put(set_tracking),
        )
        .route(
            "/releases/{release_id}/recipe/update",
            get(check_update).post(prepare_update),
        )
        .route("/releases/{release_id}/recipe/pin", post(pin))
        .route("/releases/{release_id}/recipe", get(definition).put(put))
        .route("/releases/{release_id}/recipe/lock", get(resolve))
        .route("/releases/{release_id}/recipe/preview", post(preview))
        .route_layer(middleware::from_fn(
            |request: axum::extract::Request, next: Next| async move {
                let mut response = next.run(request).await.into_response();
                response
                    .headers_mut()
                    .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
                response
            },
        ))
        .with_state(state)
}
