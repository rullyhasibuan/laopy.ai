use axum::{extract::State, Json};
use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::FromRow;
use uuid::Uuid;

use crate::{error::AppError, state::AppState};

#[derive(FromRow, Serialize)]
pub struct ModelView {
    pub id: Uuid,
    pub provider_code: String,
    pub provider_name: String,
    pub model_code: String,
    pub display_name: String,
    pub input_price_credits_per_million_tokens: i64,
    pub output_price_credits_per_million_tokens: i64,
    pub max_output_tokens: i32,
}

#[derive(FromRow, Serialize)]
pub struct MembershipView {
    pub id: Uuid,
    pub code: String,
    pub name: String,
    pub monthly_price_minor: i64,
    pub currency: String,
    pub included_credits: i64,
}

#[derive(Serialize)]
pub struct CatalogResponse<T> {
    pub data: Vec<T>,
    pub generated_at: DateTime<Utc>,
}

pub async fn models(
    State(state): State<AppState>,
) -> Result<Json<CatalogResponse<ModelView>>, AppError> {
    let data = sqlx::query_as::<_, ModelView>(
        "SELECT m.id, p.code AS provider_code, p.display_name AS provider_name,
                m.model_code, m.display_name,
                m.input_price_credits_per_million_tokens,
                m.output_price_credits_per_million_tokens, m.max_output_tokens
         FROM ai_models m
         JOIN ai_providers p ON p.id = m.provider_id
         WHERE m.enabled = true AND p.enabled = true
         ORDER BY p.display_name, m.display_name"
    )
    .fetch_all(&state.db)
    .await?;

    Ok(Json(CatalogResponse {
        data,
        generated_at: Utc::now(),
    }))
}

pub async fn memberships(
    State(state): State<AppState>,
) -> Result<Json<CatalogResponse<MembershipView>>, AppError> {
    let data = sqlx::query_as::<_, MembershipView>(
        "SELECT id, code, name, monthly_price_minor, currency, included_credits
         FROM memberships WHERE active = true ORDER BY monthly_price_minor, name"
    )
    .fetch_all(&state.db)
    .await?;

    Ok(Json(CatalogResponse {
        data,
        generated_at: Utc::now(),
    }))
}
