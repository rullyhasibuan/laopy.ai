use axum::{extract::{Query, State}, http::HeaderMap, Json};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub mod service;

use crate::{auth::authenticated_user, error::AppError, state::AppState};

#[derive(Serialize)]
pub struct WalletSummary {
    pub wallet_id: Uuid,
    pub balance_credits: i64,
    pub reserved_credits: i64,
    pub available_credits: i64,
}

#[derive(Serialize)]
pub struct LedgerEntry {
    pub id: Uuid,
    pub entry_type: String,
    pub amount_credits: i64,
    pub reference_type: String,
    pub reference_id: Uuid,
    pub description: Option<String>,
    pub created_at: DateTime<Utc>,
}

#[derive(Deserialize)]
pub struct LedgerQuery {
    limit: Option<i64>,
    offset: Option<i64>,
}

pub async fn summary(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<WalletSummary>, AppError> {
    let user_id = authenticated_user(&state, &headers).await?;
    let row = sqlx::query_as::<_, (Uuid, i64, i64)>(
        "SELECT id, balance_credits, reserved_credits FROM wallets WHERE user_id = $1"
    )
    .bind(user_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or(AppError::Unauthorized)?;

    Ok(Json(WalletSummary {
        wallet_id: row.0,
        balance_credits: row.1,
        reserved_credits: row.2,
        available_credits: row.1,
    }))
}

pub async fn ledger(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<LedgerQuery>,
) -> Result<Json<Vec<LedgerEntry>>, AppError> {
    let user_id = authenticated_user(&state, &headers).await?;
    let limit = query.limit.unwrap_or(25).clamp(1, 100);
    let offset = query.offset.unwrap_or(0).max(0);
    let rows = sqlx::query_as::<_, (Uuid, String, i64, String, Uuid, Option<String>, DateTime<Utc>)>(
        "SELECT id, entry_type, amount_credits, reference_type, reference_id, description, created_at
         FROM wallet_ledger WHERE user_id = $1
         ORDER BY created_at DESC, id DESC LIMIT $2 OFFSET $3"
    )
    .bind(user_id)
    .bind(limit)
    .bind(offset)
    .fetch_all(&state.db)
    .await?;

    Ok(Json(rows.into_iter().map(|row| LedgerEntry {
        id: row.0,
        entry_type: row.1,
        amount_credits: row.2,
        reference_type: row.3,
        reference_id: row.4,
        description: row.5,
        created_at: row.6,
    }).collect()))
}

#[derive(Serialize)]
pub struct TrialResponse {
    pub claimed: bool,
    pub credits: i64,
}

pub async fn claim_trial(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<TrialResponse>, AppError> {
    let user_id = authenticated_user(&state, &headers).await?;
    let claimed = service::grant_trial(&state.db, user_id).await?;
    Ok(Json(TrialResponse {
        claimed,
        credits: if claimed { service::TRIAL_CREDITS } else { 0 },
    }))
}
