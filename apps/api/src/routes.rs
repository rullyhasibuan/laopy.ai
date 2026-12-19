use axum::{extract::State, routing::{delete, get, post}, Json, Router};
use serde::Serialize;

use crate::{auth, catalog, error::AppError, admin, apikeys, gateway, payments, state::AppState, wallet};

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
        .route("/api/v1/trial", post(wallet::claim_trial))
        .route("/api/v1/wallet/ledger", get(wallet::ledger))
        .route("/api/v1/payments/packages", get(payments::packages))
        .route("/api/v1/payments/crypto/orders", post(payments::create_order).get(payments::list_orders))
        .route("/api/v1/webhooks/coinpayments", post(payments::coinpayments_webhook))
        .route("/api/v1/keys", post(apikeys::create).get(apikeys::list))
        .route("/api/v1/keys/{id}", delete(apikeys::revoke))
        .route("/api/v1/admin/overview", get(admin::overview))
        .route("/api/v1/admin/models", get(admin::list_models).post(admin::upsert_model))
        .route("/api/v1/admin/providers", post(admin::set_provider))
        .route("/api/v1/admin/pricing/recalculate", post(admin::recalculate))
        .route("/api/v1/admin/settings", get(admin::get_settings).post(admin::set_setting))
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
