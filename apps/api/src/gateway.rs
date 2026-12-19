use axum::{extract::State, http::HeaderMap, Json};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::FromRow;
use uuid::Uuid;

use crate::{
    apikeys,
    error::AppError,
    providers::{self, ProviderMessage},
    state::AppState,
    wallet::service,
};

const MICROTOKENS: i128 = 1_000_000;

#[derive(Deserialize)]
pub struct ChatRequest {
    pub model: String,
    pub messages: Vec<ProviderMessage>,
    pub max_output_tokens: Option<i32>,
}

#[derive(FromRow)]
struct ModelRecord {
    id: Uuid,
    provider_code: String,
    model_code: String,
    input_price_credits_per_million_tokens: i64,
    output_price_credits_per_million_tokens: i64,
    input_cost_per_million_microusd: i64,
    output_cost_per_million_microusd: i64,
    max_output_tokens: i32,
}

#[derive(FromRow)]
struct ExistingRequest {
    status: String,
    response_json: Option<Value>,
}

#[derive(Serialize)]
struct Usage {
    input_tokens: i64,
    output_tokens: i64,
    total_tokens: i64,
    charged_credits: i64,
    #[serde(skip_serializing)]
    provider_cost_microusd: i64,
}

#[derive(Serialize)]
struct ChatResponse {
    request_id: Uuid,
    model: String,
    provider: String,
    output: String,
    usage: Usage,
    created_at: chrono::DateTime<Utc>,
}

fn ceil_price(
    input_tokens: i64,
    output_tokens: i64,
    input_price: i64,
    output_price: i64,
) -> Result<i64, AppError> {
    if input_tokens < 0 || output_tokens < 0 || input_price < 0 || output_price < 0 {
        return Err(AppError::Internal);
    }
    let numerator = i128::from(input_tokens) * i128::from(input_price)
        + i128::from(output_tokens) * i128::from(output_price);
    let rounded = (numerator + MICROTOKENS - 1) / MICROTOKENS;
    i64::try_from(rounded).map_err(|_| AppError::BadRequest("request cost exceeds supported range"))
}

fn validate_messages(messages: &[ProviderMessage]) -> Result<usize, AppError> {
    if messages.is_empty() || messages.len() > 100 {
        return Err(AppError::BadRequest("messages must contain between 1 and 100 items"));
    }
    if messages.last().is_none_or(|message| message.role != "user") {
        return Err(AppError::BadRequest("the final message must be from the user"));
    }
    let mut bytes = 0_usize;
    for message in messages {
        if !matches!(message.role.as_str(), "system" | "user" | "assistant") {
            return Err(AppError::BadRequest("unsupported message role"));
        }
        if message.content.is_empty() || message.content.len() > 100_000 {
            return Err(AppError::BadRequest("message content is empty or too large"));
        }
        bytes = bytes.saturating_add(message.content.len());
    }
    if bytes > 200_000 {
        return Err(AppError::BadRequest("combined message content is too large"));
    }
    Ok(bytes)
}

pub async fn chat(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<ChatRequest>,
) -> Result<Json<Value>, AppError> {
    let user_id = apikeys::user_from_key_or_jwt(&state, &headers).await?;
    let idempotency_key = headers.get("Idempotency-Key")
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty() && value.len() <= 128)
        .ok_or(AppError::BadRequest("Idempotency-Key header is required"))?;

    if let Some(existing) = sqlx::query_as::<_, ExistingRequest>(
        "SELECT status, response_json FROM ai_requests WHERE user_id = $1 AND idempotency_key = $2"
    )
    .bind(user_id)
    .bind(idempotency_key)
    .fetch_optional(&state.db)
    .await?
    {
        if existing.status == "succeeded" {
            return existing.response_json.map(Json).ok_or(AppError::Internal);
        }
        return Err(AppError::Conflict);
    }

    let input_bytes = validate_messages(&input.messages)?;
    let model = sqlx::query_as::<_, ModelRecord>(
        "SELECT m.id, p.code AS provider_code, m.model_code,
                m.input_price_credits_per_million_tokens,
                m.output_price_credits_per_million_tokens,
                m.input_cost_per_million_microusd,
                m.output_cost_per_million_microusd,
                m.max_output_tokens
         FROM ai_models m JOIN ai_providers p ON p.id = m.provider_id
         WHERE m.model_code = $1 AND m.enabled = true AND p.enabled = true"
    )
    .bind(&input.model)
    .fetch_optional(&state.db)
    .await?
    .ok_or(AppError::BadRequest("model is unavailable"))?;

    if model.input_price_credits_per_million_tokens == 0
        && model.output_price_credits_per_million_tokens == 0
    {
        return Err(AppError::BadRequest("model pricing is not configured"));
    }

    let max_output_tokens = input.max_output_tokens.unwrap_or(1024);
    if max_output_tokens < 1 || max_output_tokens > model.max_output_tokens {
        return Err(AppError::BadRequest("max_output_tokens exceeds the model limit"));
    }

    // Reserve conservatively before calling the provider: UTF-8 bytes are multiplied
    // to leave headroom for tokenization differences, then the requested output cap is added.
    let estimated_input_tokens = i64::try_from(input_bytes)
        .unwrap_or(i64::MAX)
        .saturating_mul(2)
        .saturating_add((input.messages.len() as i64).saturating_mul(16));
    let reserved_credits = ceil_price(
        estimated_input_tokens,
        i64::from(max_output_tokens),
        model.input_price_credits_per_million_tokens,
        model.output_price_credits_per_million_tokens,
    )?.max(1);

    let request_id = Uuid::new_v4();
    let inserted = sqlx::query_scalar::<_, Uuid>(
        "INSERT INTO ai_requests
         (id, user_id, model_id, idempotency_key, status, reserved_credits)
         VALUES ($1, $2, $3, $4, 'reserved', $5)
         ON CONFLICT (user_id, idempotency_key) DO NOTHING
         RETURNING id"
    )
    .bind(request_id)
    .bind(user_id)
    .bind(model.id)
    .bind(idempotency_key)
    .bind(reserved_credits)
    .fetch_optional(&state.db)
    .await?;

    let Some(request_id) = inserted else {
        let existing = sqlx::query_as::<_, ExistingRequest>(
            "SELECT status, response_json FROM ai_requests WHERE user_id = $1 AND idempotency_key = $2"
        )
        .bind(user_id)
        .bind(idempotency_key)
        .fetch_one(&state.db)
        .await?;
        if existing.status == "succeeded" {
            return existing.response_json.map(Json).ok_or(AppError::Internal);
        }
        return Err(AppError::Conflict);
    };

    let reserve_key = format!("ai:{request_id}:reserve");
    if let Err(error) = service::reserve(
        &state.db, user_id, request_id, reserved_credits, &reserve_key
    ).await {
        sqlx::query("UPDATE ai_requests SET status = 'failed', error_code = 'reservation_failed', completed_at = now() WHERE id = $1")
            .bind(request_id).execute(&state.db).await?;
        return Err(error);
    }

    sqlx::query("UPDATE ai_requests SET status = 'running' WHERE id = $1")
        .bind(request_id).execute(&state.db).await?;

    let provider_result = match providers::chat(
        &state, &model.provider_code, &model.model_code, &input.messages, max_output_tokens
    ).await {
        Ok(result) => result,
        Err(error) => {
            service::settle(
                &state.db, user_id, request_id, reserved_credits, 0,
                &format!("ai:{request_id}:settlement")
            ).await?;
            sqlx::query("UPDATE ai_requests SET status = 'failed', error_code = 'provider_error', completed_at = now() WHERE id = $1")
                .bind(request_id).execute(&state.db).await?;
            return Err(error);
        }
    };

    let calculated_charge = ceil_price(
        provider_result.input_tokens,
        provider_result.output_tokens,
        model.input_price_credits_per_million_tokens,
        model.output_price_credits_per_million_tokens,
    )?;
    let mut total_reserved = reserved_credits;
    let mut charged_credits = calculated_charge;
    let mut billing_warning: Option<&str> = None;

    if charged_credits > total_reserved {
        let extra = charged_credits - total_reserved;
        match service::reserve(
            &state.db, user_id, request_id, extra, &format!("ai:{request_id}:overage")
        ).await {
            Ok(()) => total_reserved += extra,
            Err(AppError::InsufficientFunds) => {
                charged_credits = total_reserved;
                billing_warning = Some("billing_overage_uncollected");
            }
            Err(error) => {
                service::settle(
                    &state.db, user_id, request_id, total_reserved, 0,
                    &format!("ai:{request_id}:settlement")
                ).await?;
                sqlx::query("UPDATE ai_requests SET status = 'failed', error_code = 'billing_reservation_failed', completed_at = now() WHERE id = $1")
                    .bind(request_id).execute(&state.db).await?;
                return Err(error);
            }
        }
    }

    service::settle(
        &state.db, user_id, request_id, total_reserved, charged_credits,
        &format!("ai:{request_id}:settlement")
    ).await?;

    let provider_cost = ceil_price(
        provider_result.input_tokens,
        provider_result.output_tokens,
        model.input_cost_per_million_microusd,
        model.output_cost_per_million_microusd,
    )?;
    let response = ChatResponse {
        request_id,
        model: model.model_code,
        provider: model.provider_code,
        output: provider_result.text,
        usage: Usage {
            input_tokens: provider_result.input_tokens,
            output_tokens: provider_result.output_tokens,
            total_tokens: provider_result.input_tokens.saturating_add(provider_result.output_tokens),
            charged_credits,
            provider_cost_microusd: provider_cost,
        },
        created_at: Utc::now(),
    };
    let response_json = serde_json::to_value(&response).map_err(|_| AppError::Internal)?;
    sqlx::query(
        "UPDATE ai_requests SET status = 'succeeded', reserved_credits = $2,
         charged_credits = $3, input_tokens = $4, output_tokens = $5,
         provider_cost_microusd = $6, response_json = $7, error_code = $8,
         completed_at = now() WHERE id = $1"
    )
    .bind(request_id)
    .bind(total_reserved)
    .bind(charged_credits)
    .bind(provider_result.input_tokens)
    .bind(provider_result.output_tokens)
    .bind(provider_cost)
    .bind(&response_json)
    .bind(billing_warning)
    .execute(&state.db)
    .await?;

    let _provider_request_id = provider_result.provider_request_id;
    Ok(Json(response_json))
}
