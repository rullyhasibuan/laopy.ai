use axum::{extract::State, routing::get, Json, Router};
use serde::Serialize;
use crate::{error::AppError, state::AppState};

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/ready", get(ready))
        .route("/api/v1/meta", get(meta))
        .with_state(state)
}

#[derive(Serialize)]
struct Health { status: &'static str, service: &'static str }

async fn health() -> Json<Health> {
    Json(Health { status: "ok", service: "laopy-api" })
}

async fn ready(State(state): State<AppState>) -> Result<Json<Health>, AppError> {
    sqlx::query("SELECT 1").execute(&state.db).await?;
    Ok(Json(Health { status: "ready", service: "laopy-api" }))
}

#[derive(Serialize)]
struct Meta { name: &'static str, api_version: &'static str }

async fn meta() -> Json<Meta> {
    Json(Meta { name: "laopy.ai", api_version: "v1" })
}
