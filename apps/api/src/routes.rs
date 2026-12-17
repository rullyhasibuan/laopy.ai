use axum::{extract::State, routing::{get, post}, Json, Router};
use serde::Serialize;

use crate::{auth, catalog, error::AppError, gateway, state::AppState, wallet};

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/ready", get(ready))
        .route("/api/v1/meta", get(meta))
        .route("/api/v1/models", get(catalog::models))
        .route("/api/v1/memberships", get(catalog::memberships))
        .route("/api/v1/chat/completions", post(gateway::chat))
        .route("/api/v1/auth/register", post(auth::register))
        .route("/api/v1/auth/login", post(auth::login))
        .route("/api/v1/auth/refresh", post(auth::refresh))
        .route("/api/v1/auth/logout", post(auth::logout))
        .route("/api/v1/auth/me", get(auth::me))
        .route("/api/v1/wallet", get(wallet::summary))
        .route("/api/v1/wallet/ledger", get(wallet::ledger))
        .with_state(state)
}

#[derive(Serialize)]
struct Health {
    status: &'static str,
    service: &'static str,
}

async fn health() -> Json<Health> {
    Json(Health { status: "ok", service: "laopy-api" })
}

async fn ready(State(state): State<AppState>) -> Result<Json<Health>, AppError> {
    sqlx::query("SELECT 1").execute(&state.db).await?;
    Ok(Json(Health { status: "ready", service: "laopy-api" }))
}

#[derive(Serialize)]
struct Meta {
    name: &'static str,
    api_version: &'static str,
}

async fn meta() -> Json<Meta> {
    Json(Meta { name: "laopy.ai", api_version: "v1" })
}
