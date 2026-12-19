use axum::{extract::State, http::HeaderMap, Json};
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::{auth::authenticated_user, error::AppError, state::AppState};

async fn require_admin(state: &AppState, headers: &HeaderMap) -> Result<Uuid, AppError> {
    let user_id = authenticated_user(state, headers).await?;
    let role = sqlx::query_scalar::<_, String>("SELECT role FROM users WHERE id = $1")
        .bind(user_id).fetch_one(&state.db).await?;
    if role != "admin" {
        return Err(AppError::Unauthorized);
    }
    Ok(user_id)
}

async fn setting(state: &AppState, key: &str) -> Result<i64, AppError> {
    let value = sqlx::query_scalar::<_, String>("SELECT value FROM app_settings WHERE key = $1")
        .bind(key).fetch_one(&state.db).await?;
    value.trim().parse::<i64>().map_err(|_| AppError::Internal)
}

async fn audit(state: &AppState, actor: Uuid, action: &str, details: Value) -> Result<(), AppError> {
    sqlx::query("INSERT INTO audit_log (actor_user_id, action, details) VALUES ($1, $2, $3)")
        .bind(actor).bind(action).bind(&details).execute(&state.db).await?;
    Ok(())
}

/// Selling price in credits per 1M tokens: cost (micro-USD) x rate x (1 + margin%), rounded up.
fn price_for(cost_micro: i64, rate: i64, margin: i64) -> Result<i64, AppError> {
    let numerator = i128::from(cost_micro) * i128::from(rate) * i128::from(100 + margin);
    let denominator = 100_000_000_i128;
    i64::try_from((numerator + denominator - 1) / denominator).map_err(|_| AppError::Internal)
}

async fn recalc(state: &AppState) -> Result<u64, AppError> {
    let rate = setting(state, "usd_idr_rate").await?;
    let margin = setting(state, "margin_percent").await?;
    let done = sqlx::query(
        "UPDATE ai_models SET
           input_price_credits_per_million_tokens =
             CEIL(input_cost_per_million_microusd::numeric * $1 * (100 + $2) / 100000000)::bigint,
           output_price_credits_per_million_tokens =
             CEIL(output_cost_per_million_microusd::numeric * $1 * (100 + $2) / 100000000)::bigint"
    ).bind(rate).bind(margin).execute(&state.db).await?;
    Ok(done.rows_affected())
}

pub async fn overview(State(state): State<AppState>, headers: HeaderMap) -> Result<Json<Value>, AppError> {
    require_admin(&state, &headers).await?;
    let rate = setting(&state, "usd_idr_rate").await?;
    let r = sqlx::query_as::<_, (i64, i64, i64, i64, i64, String)>(
        "SELECT (SELECT count(*) FROM users),
                (SELECT count(*) FROM ai_requests WHERE status = 'succeeded'),
                (SELECT COALESCE(sum(charged_credits), 0)::bigint FROM ai_requests WHERE status = 'succeeded'),
                (SELECT COALESCE(sum(provider_cost_microusd), 0)::bigint FROM ai_requests WHERE status = 'succeeded'),
                (SELECT count(*) FROM crypto_payment_orders WHERE status = 'settled'),
                (SELECT COALESCE(round(sum(amount_minor), 2), 0)::text FROM crypto_payment_orders WHERE status = 'settled')"
    ).fetch_one(&state.db).await?;
    let cost_idr = i64::try_from(i128::from(r.3) * i128::from(rate) / 1_000_000).map_err(|_| AppError::Internal)?;
    let margin_idr = r.2 - cost_idr;
    let margin_percent = if r.2 > 0 { margin_idr as f64 * 100.0 / r.2 as f64 } else { 0.0 };
    Ok(Json(json!({
        "users": r.0,
        "successful_requests": r.1,
        "revenue_credits_idr": r.2,
        "provider_cost_idr": cost_idr,
        "margin_idr": margin_idr,
        "margin_percent": (margin_percent * 10.0).round() / 10.0,
        "settled_payments": r.4,
        "settled_payments_usd": r.5,
        "usd_idr_rate": rate
    })))
}

pub async fn list_models(State(state): State<AppState>, headers: HeaderMap) -> Result<Json<Value>, AppError> {
    require_admin(&state, &headers).await?;
    let models = sqlx::query_as::<_, (String, String, String, i64, i64, i64, i64, bool, i32)>(
        "SELECT p.code, m.model_code, m.display_name,
                m.input_cost_per_million_microusd, m.output_cost_per_million_microusd,
                m.input_price_credits_per_million_tokens, m.output_price_credits_per_million_tokens,
                m.enabled, m.max_output_tokens
         FROM ai_models m JOIN ai_providers p ON p.id = m.provider_id ORDER BY p.code, m.model_code"
    ).fetch_all(&state.db).await?;
    let providers = sqlx::query_as::<_, (String, String, bool)>(
        "SELECT code, display_name, enabled FROM ai_providers ORDER BY code"
    ).fetch_all(&state.db).await?;
    Ok(Json(json!({
        "providers": providers.into_iter().map(|p| json!({"code": p.0, "name": p.1, "enabled": p.2})).collect::<Vec<_>>(),
        "models": models.into_iter().map(|m| json!({
            "provider": m.0, "model_code": m.1, "display_name": m.2,
            "cost_in_microusd": m.3, "cost_out_microusd": m.4,
            "price_in_credits": m.5, "price_out_credits": m.6,
            "enabled": m.7, "max_output_tokens": m.8
        })).collect::<Vec<_>>()
    })))
}

#[derive(Deserialize)]
pub struct UpsertModel {
    pub provider_code: String,
    pub model_code: String,
    pub display_name: String,
    pub input_cost_usd_per_million: f64,
    pub output_cost_usd_per_million: f64,
    pub max_output_tokens: Option<i32>,
    pub enabled: Option<bool>,
}

fn usd_to_micro(value: f64) -> Result<i64, AppError> {
    if !value.is_finite() || !(0.0..=100_000.0).contains(&value) {
        return Err(AppError::BadRequest("cost must be between 0 and 100000 USD"));
    }
    Ok((value * 1_000_000.0).round() as i64)
}

pub async fn upsert_model(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<UpsertModel>,
) -> Result<Json<Value>, AppError> {
    let admin = require_admin(&state, &headers).await?;
    let code = input.model_code.trim();
    let name = input.display_name.trim();
    if code.is_empty() || code.len() > 100 || name.is_empty() || name.len() > 100 {
        return Err(AppError::BadRequest("model_code and display_name must be 1 to 100 characters"));
    }
    if input.max_output_tokens.is_some_and(|v| !(1..=131_072).contains(&v)) {
        return Err(AppError::BadRequest("max_output_tokens is out of range"));
    }
    let cost_in = usd_to_micro(input.input_cost_usd_per_million)?;
    let cost_out = usd_to_micro(input.output_cost_usd_per_million)?;
    let rate = setting(&state, "usd_idr_rate").await?;
    let margin = setting(&state, "margin_percent").await?;
    let price_in = price_for(cost_in, rate, margin)?;
    let price_out = price_for(cost_out, rate, margin)?;

    let id = sqlx::query_scalar::<_, Uuid>(
        "INSERT INTO ai_models
           (provider_id, model_code, display_name, input_cost_per_million_microusd, output_cost_per_million_microusd,
            input_price_credits_per_million_tokens, output_price_credits_per_million_tokens, max_output_tokens, enabled)
         SELECT id, $2, $3, $4, $5, $6, $7, COALESCE($8::int, 4096), COALESCE($9::boolean, false)
         FROM ai_providers WHERE code = $1
         ON CONFLICT (model_code) DO UPDATE SET
           display_name = EXCLUDED.display_name,
           input_cost_per_million_microusd = EXCLUDED.input_cost_per_million_microusd,
           output_cost_per_million_microusd = EXCLUDED.output_cost_per_million_microusd,
           input_price_credits_per_million_tokens = EXCLUDED.input_price_credits_per_million_tokens,
           output_price_credits_per_million_tokens = EXCLUDED.output_price_credits_per_million_tokens,
           max_output_tokens = COALESCE($8::int, ai_models.max_output_tokens),
           enabled = COALESCE($9::boolean, ai_models.enabled)
         RETURNING id"
    )
    .bind(input.provider_code.trim()).bind(code).bind(name)
    .bind(cost_in).bind(cost_out).bind(price_in).bind(price_out)
    .bind(input.max_output_tokens).bind(input.enabled)
    .fetch_optional(&state.db).await?
    .ok_or(AppError::BadRequest("unknown provider"))?;

    audit(&state, admin, "model_upsert", json!({"model_code": code, "enabled": input.enabled})).await?;
    Ok(Json(json!({"id": id, "price_in_credits": price_in, "price_out_credits": price_out})))
}

#[derive(Deserialize)]
pub struct SetProvider {
    pub code: String,
    pub enabled: bool,
}

pub async fn set_provider(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<SetProvider>,
) -> Result<Json<Value>, AppError> {
    let admin = require_admin(&state, &headers).await?;
    let done = sqlx::query("UPDATE ai_providers SET enabled = $2 WHERE code = $1")
        .bind(&input.code).bind(input.enabled).execute(&state.db).await?;
    if done.rows_affected() == 0 {
        return Err(AppError::BadRequest("unknown provider"));
    }
    audit(&state, admin, "provider_set", json!({"code": input.code, "enabled": input.enabled})).await?;
    Ok(Json(json!({"ok": true})))
}

pub async fn recalculate(State(state): State<AppState>, headers: HeaderMap) -> Result<Json<Value>, AppError> {
    let admin = require_admin(&state, &headers).await?;
    let updated = recalc(&state).await?;
    audit(&state, admin, "pricing_recalculate", json!({"models": updated})).await?;
    Ok(Json(json!({"models_updated": updated})))
}

pub async fn get_settings(State(state): State<AppState>, headers: HeaderMap) -> Result<Json<Value>, AppError> {
    require_admin(&state, &headers).await?;
    let rows = sqlx::query_as::<_, (String, String)>("SELECT key, value FROM app_settings ORDER BY key")
        .fetch_all(&state.db).await?;
    Ok(Json(json!(rows.into_iter().map(|r| json!({"key": r.0, "value": r.1})).collect::<Vec<_>>())))
}

#[derive(Deserialize)]
pub struct SetSetting {
    pub key: String,
    pub value: String,
}

pub async fn set_setting(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<SetSetting>,
) -> Result<Json<Value>, AppError> {
    let admin = require_admin(&state, &headers).await?;
    let number = input.value.trim().parse::<i64>().map_err(|_| AppError::BadRequest("value must be a whole number"))?;
    let valid = match input.key.as_str() {
        "usd_idr_rate" => (1_000..=100_000).contains(&number),
        "margin_percent" => (0..=1_000).contains(&number),
        "trial_credits" => (0..=1_000_000).contains(&number),
        _ => return Err(AppError::BadRequest("unknown setting")),
    };
    if !valid {
        return Err(AppError::BadRequest("value is out of range"));
    }
    sqlx::query("UPDATE app_settings SET value = $2, updated_at = now() WHERE key = $1")
        .bind(&input.key).bind(number.to_string()).execute(&state.db).await?;
    if input.key != "trial_credits" {
        recalc(&state).await?;
    }
    audit(&state, admin, "setting_set", json!({"key": input.key, "value": number})).await?;
    Ok(Json(json!({"ok": true})))
}
