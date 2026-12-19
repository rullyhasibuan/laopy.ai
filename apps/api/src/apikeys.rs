use axum::{extract::{Path, State}, http::{header::AUTHORIZATION, HeaderMap}, Json};
use chrono::{DateTime, Utc};
use rand::{rngs::OsRng, RngCore};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::{auth::authenticated_user, error::AppError, state::AppState};

fn hash_key(key: &str) -> String {
    hex::encode(Sha256::digest(key.as_bytes()))
}

/// Accepts a dashboard access token or a developer API key ("lp_...").
pub async fn user_from_key_or_jwt(state: &AppState, headers: &HeaderMap) -> Result<Uuid, AppError> {
    let bearer = headers.get(AUTHORIZATION).and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer "));
    match bearer {
        Some(key) if key.starts_with("lp_") => {
            let digest = hash_key(key);
            let user_id = sqlx::query_scalar::<_, Uuid>(
                "SELECT k.user_id FROM api_keys k JOIN users u ON u.id = k.user_id
                 WHERE k.key_hash = $1 AND k.revoked_at IS NULL AND u.status = 'active'"
            ).bind(&digest).fetch_optional(&state.db).await?.ok_or(AppError::Unauthorized)?;
            sqlx::query("UPDATE api_keys SET last_used_at = now() WHERE key_hash = $1")
                .bind(&digest).execute(&state.db).await?;
            Ok(user_id)
        }
        _ => authenticated_user(state, headers).await,
    }
}

#[derive(Deserialize)]
pub struct CreateKey {
    pub name: String,
}

pub async fn create(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<CreateKey>,
) -> Result<Json<Value>, AppError> {
    let user_id = authenticated_user(&state, &headers).await?;
    let name = input.name.trim();
    if name.is_empty() || name.chars().count() > 60 {
        return Err(AppError::BadRequest("name must be 1 to 60 characters"));
    }
    let active = sqlx::query_scalar::<_, i64>(
        "SELECT count(*) FROM api_keys WHERE user_id = $1 AND revoked_at IS NULL"
    ).bind(user_id).fetch_one(&state.db).await?;
    if active >= 10 {
        return Err(AppError::BadRequest("too many active keys"));
    }
    let mut bytes = [0_u8; 32];
    OsRng.fill_bytes(&mut bytes);
    let key = format!("lp_{}", hex::encode(bytes));
    let prefix: String = key.chars().take(10).collect();
    let id = sqlx::query_scalar::<_, Uuid>(
        "INSERT INTO api_keys (user_id, name, key_prefix, key_hash) VALUES ($1, $2, $3, $4) RETURNING id"
    ).bind(user_id).bind(name).bind(&prefix).bind(hash_key(&key)).fetch_one(&state.db).await?;
    // The full key is returned once and never stored.
    Ok(Json(json!({"id": id, "name": name, "prefix": prefix, "key": key})))
}

pub async fn list(State(state): State<AppState>, headers: HeaderMap) -> Result<Json<Value>, AppError> {
    let user_id = authenticated_user(&state, &headers).await?;
    let rows = sqlx::query_as::<_, (Uuid, String, String, DateTime<Utc>, Option<DateTime<Utc>>, Option<DateTime<Utc>>)>(
        "SELECT id, name, key_prefix, created_at, last_used_at, revoked_at
         FROM api_keys WHERE user_id = $1 ORDER BY created_at DESC LIMIT 50"
    ).bind(user_id).fetch_all(&state.db).await?;
    let list = rows.into_iter().map(|r| json!({
        "id": r.0, "name": r.1, "prefix": r.2, "created_at": r.3, "last_used_at": r.4, "revoked": r.5.is_some()
    })).collect::<Vec<_>>();
    Ok(Json(json!(list)))
}

pub async fn revoke(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>, AppError> {
    let user_id = authenticated_user(&state, &headers).await?;
    let done = sqlx::query("UPDATE api_keys SET revoked_at = now() WHERE id = $1 AND user_id = $2 AND revoked_at IS NULL")
        .bind(id).bind(user_id).execute(&state.db).await?;
    if done.rows_affected() == 0 {
        return Err(AppError::BadRequest("key not found"));
    }
    Ok(Json(json!({"revoked": true})))
}
