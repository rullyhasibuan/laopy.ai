use axum::{body::Bytes, extract::State, http::{HeaderMap, StatusCode}, Json};
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use chrono::{DateTime, Utc};
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use uuid::Uuid;

use crate::{auth::authenticated_user, error::AppError, state::AppState, wallet::service};

type HmacSha256 = Hmac<Sha256>;

#[derive(Clone)]
pub struct CoinPaymentsConfig {
    pub base_url: String,
    pub client_id: String,
    pub client_secret: String,
    pub currency_id: String,
    pub webhook_url: String,
    pub success_url: String,
    pub cancel_url: String,
    pub webhook_ips: Vec<String>,
}

impl CoinPaymentsConfig {
    pub fn from_env() -> Option<Self> {
        let get = |key: &str| std::env::var(key).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
        Some(Self {
            base_url: get("COINPAYMENTS_API_BASE").unwrap_or_else(|| "https://a-api.coinpayments.net".into()),
            client_id: get("COINPAYMENTS_CLIENT_ID")?,
            client_secret: get("COINPAYMENTS_CLIENT_SECRET")?,
            currency_id: get("COINPAYMENTS_CURRENCY_ID")?,
            webhook_url: get("COINPAYMENTS_WEBHOOK_URL")?,
            success_url: get("COINPAYMENTS_SUCCESS_URL").unwrap_or_else(|| "https://laopis.com/#dashboard".into()),
            cancel_url: get("COINPAYMENTS_CANCEL_URL").unwrap_or_else(|| "https://laopis.com/#dashboard".into()),
            webhook_ips: get("COINPAYMENTS_WEBHOOK_IPS")
                .map(|v| v.split(',').map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect())
                .unwrap_or_default(),
        })
    }
}

fn signing_message(method: &str, url: &str, client_id: &str, timestamp: &str, body: &str) -> String {
    format!("\u{feff}{method}{url}{client_id}{timestamp}{body}")
}

fn mac_for(secret: &str, message: &str) -> Result<HmacSha256, AppError> {
    let mut mac = HmacSha256::new_from_slice(secret.as_bytes()).map_err(|_| AppError::Internal)?;
    mac.update(message.as_bytes());
    Ok(mac)
}

async fn usd_idr_rate(state: &AppState) -> Result<i64, AppError> {
    let value = sqlx::query_scalar::<_, String>("SELECT value FROM app_settings WHERE key = 'usd_idr_rate'")
        .fetch_one(&state.db).await?;
    value.trim().parse::<i64>().ok().filter(|r| *r > 0).ok_or(AppError::Internal)
}

/// Rupiah price converted to a USD string with 2 decimals, rounded up to the next cent.
fn usd_string(price_idr: i64, rate: i64) -> String {
    let cents = (i128::from(price_idr) * 100 + i128::from(rate) - 1) / i128::from(rate);
    format!("{}.{:02}", cents / 100, cents % 100)
}

#[derive(Serialize)]
pub struct PackageView {
    code: String,
    name: String,
    price_idr: i64,
    credits: i64,
    price_usd: String,
}

pub async fn packages(State(state): State<AppState>) -> Result<Json<Vec<PackageView>>, AppError> {
    let rate = usd_idr_rate(&state).await?;
    let rows = sqlx::query_as::<_, (String, String, i64, i64)>(
        "SELECT code, name, price_idr, credits FROM credit_packages WHERE active = true ORDER BY price_idr"
    ).fetch_all(&state.db).await?;
    Ok(Json(rows.into_iter().map(|r| PackageView {
        price_usd: usd_string(r.2, rate), code: r.0, name: r.1, price_idr: r.2, credits: r.3,
    }).collect()))
}

#[derive(Deserialize)]
pub struct CreateOrder {
    pub package_code: String,
}

async fn create_invoice(
    state: &AppState, cfg: &CoinPaymentsConfig, order_id: Uuid, amount: &str, credits: i64,
) -> Result<(String, String), AppError> {
    let body = json!({
        "currency": cfg.currency_id,
        "items": [{
            "name": format!("{credits} Laopy credits"),
            "quantity": {"value": 1, "type": "quantity"},
            "amount": amount
        }],
        "amount": {"breakdown": {"subtotal": amount}, "total": amount},
        "invoiceId": order_id.to_string(),
        "webhooks": [{
            "notificationsUrl": cfg.webhook_url,
            "notifications": ["invoicePending", "invoicePaid", "invoiceCompleted", "invoiceCancelled", "invoiceTimedOut"]
        }],
        "successUrl": cfg.success_url,
        "cancelUrl": cfg.cancel_url,
        "customData": {"order_id": order_id.to_string()}
    });
    let body_text = serde_json::to_string(&body).map_err(|_| AppError::Internal)?;
    let url = format!("{}/api/v2/merchant/invoices", cfg.base_url.trim_end_matches('/'));
    let timestamp = Utc::now().format("%Y-%m-%dT%H:%M:%S").to_string();
    let mac = mac_for(&cfg.client_secret, &signing_message("POST", &url, &cfg.client_id, &timestamp, &body_text))?;
    let signature = B64.encode(mac.finalize().into_bytes());

    let response = state.http.post(&url)
        .header("Content-Type", "application/json")
        .header("X-CoinPayments-Client", &cfg.client_id)
        .header("X-CoinPayments-Timestamp", &timestamp)
        .header("X-CoinPayments-Signature", signature)
        .body(body_text)
        .send().await.map_err(|_| AppError::Upstream)?;
    let status = response.status();
    if !status.is_success() {
        let text = response.text().await.unwrap_or_default();
        tracing::warn!(status = status.as_u16(), body = %text.chars().take(300).collect::<String>(), "CoinPayments invoice request failed");
        return Err(AppError::Upstream);
    }
    let value: Value = response.json().await.map_err(|_| AppError::Upstream)?;
    let id = value.pointer("/invoices/0/id").and_then(Value::as_str).ok_or(AppError::Upstream)?;
    let link = value.pointer("/invoices/0/checkoutLink").and_then(Value::as_str).ok_or(AppError::Upstream)?;
    Ok((id.to_owned(), link.to_owned()))
}

pub async fn create_order(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<CreateOrder>,
) -> Result<Json<Value>, AppError> {
    let cfg = state.coinpayments.clone().ok_or(AppError::BadRequest("crypto payments are not configured"))?;
    let user_id = authenticated_user(&state, &headers).await?;
    let key = headers.get("Idempotency-Key").and_then(|v| v.to_str().ok()).map(str::trim)
        .filter(|v| !v.is_empty() && v.len() <= 128)
        .ok_or(AppError::BadRequest("Idempotency-Key header is required"))?;

    let package = sqlx::query_as::<_, (i64, i64)>(
        "SELECT price_idr, credits FROM credit_packages WHERE code = $1 AND active = true"
    ).bind(&input.package_code).fetch_optional(&state.db).await?
        .ok_or(AppError::BadRequest("package is unavailable"))?;
    let rate = usd_idr_rate(&state).await?;
    let amount = usd_string(package.0, rate);

    let order_id = Uuid::new_v4();
    let inserted = sqlx::query_scalar::<_, Uuid>(
        "INSERT INTO crypto_payment_orders
         (id, user_id, provider, asset_code, network_code, amount_minor, currency_code,
          credit_amount, status, idempotency_key, package_code)
         VALUES ($1, $2, 'coinpayments', 'ANY', 'ANY', $3::text::numeric, 'USD', $4, 'created', $5, $6)
         ON CONFLICT (user_id, idempotency_key) DO NOTHING RETURNING id"
    )
    .bind(order_id).bind(user_id).bind(&amount).bind(package.1).bind(key).bind(&input.package_code)
    .fetch_optional(&state.db).await?;

    if inserted.is_none() {
        let existing = sqlx::query_as::<_, (Uuid, String, Option<String>, i64)>(
            "SELECT id, status, checkout_url, credit_amount FROM crypto_payment_orders
             WHERE user_id = $1 AND idempotency_key = $2"
        ).bind(user_id).bind(key).fetch_one(&state.db).await?;
        return Ok(Json(json!({"order_id": existing.0, "status": existing.1, "checkout_url": existing.2, "credits": existing.3})));
    }

    let (invoice_id, checkout_url) = match create_invoice(&state, &cfg, order_id, &amount, package.1).await {
        Ok(result) => result,
        Err(error) => {
            sqlx::query("UPDATE crypto_payment_orders SET status = 'failed' WHERE id = $1")
                .bind(order_id).execute(&state.db).await?;
            return Err(error);
        }
    };
    sqlx::query(
        "UPDATE crypto_payment_orders SET provider_invoice_id = $2, checkout_url = $3,
         status = CASE WHEN status = 'created' THEN 'pending' ELSE status END WHERE id = $1"
    ).bind(order_id).bind(&invoice_id).bind(&checkout_url).execute(&state.db).await?;

    Ok(Json(json!({"order_id": order_id, "status": "pending", "checkout_url": checkout_url,
                   "amount_usd": amount, "credits": package.1})))
}

pub async fn list_orders(State(state): State<AppState>, headers: HeaderMap) -> Result<Json<Value>, AppError> {
    let user_id = authenticated_user(&state, &headers).await?;
    let rows = sqlx::query_as::<_, (Uuid, String, String, i64, Option<String>, DateTime<Utc>)>(
        "SELECT id, status, round(amount_minor, 2)::text, credit_amount, checkout_url, created_at
         FROM crypto_payment_orders WHERE user_id = $1 ORDER BY created_at DESC LIMIT 20"
    ).bind(user_id).fetch_all(&state.db).await?;
    let list = rows.into_iter().map(|r| json!({
        "order_id": r.0, "status": r.1, "amount_usd": r.2, "credits": r.3, "checkout_url": r.4, "created_at": r.5
    })).collect::<Vec<_>>();
    Ok(Json(json!(list)))
}

fn header<'a>(headers: &'a HeaderMap, name: &str) -> Result<&'a str, AppError> {
    headers.get(name).and_then(|v| v.to_str().ok()).ok_or(AppError::Unauthorized)
}

async fn set_status(db: &PgPool, order_id: Uuid, status: &str) -> Result<(), AppError> {
    sqlx::query(
        "UPDATE crypto_payment_orders SET status = $2
         WHERE id = $1 AND status NOT IN ('settled', 'refunded', 'review_required')"
    ).bind(order_id).bind(status).execute(db).await?;
    Ok(())
}

pub async fn coinpayments_webhook(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<StatusCode, AppError> {
    let cfg = state.coinpayments.clone().ok_or(AppError::Unauthorized)?;

    if !cfg.webhook_ips.is_empty() {
        let ip = headers.get("X-Real-IP").and_then(|v| v.to_str().ok()).unwrap_or("");
        if !cfg.webhook_ips.iter().any(|allowed| allowed == ip) {
            tracing::warn!(%ip, "CoinPayments webhook from an IP that is not allowed");
            return Err(AppError::Unauthorized);
        }
    }

    let client = header(&headers, "X-CoinPayments-Client")?;
    let timestamp = header(&headers, "X-CoinPayments-Timestamp")?;
    let signature = header(&headers, "X-CoinPayments-Signature")?;
    if client != cfg.client_id {
        return Err(AppError::Unauthorized);
    }
    let text = std::str::from_utf8(&body).map_err(|_| AppError::BadRequest("invalid body"))?;
    let mac = mac_for(&cfg.client_secret, &signing_message("POST", &cfg.webhook_url, client, timestamp, text))?;
    let provided = B64.decode(signature.trim()).map_err(|_| AppError::Unauthorized)?;
    mac.verify_slice(&provided).map_err(|_| {
        tracing::warn!("CoinPayments webhook signature mismatch");
        AppError::Unauthorized
    })?;

    let payload: Value = serde_json::from_str(text).map_err(|_| AppError::BadRequest("invalid json"))?;
    let kind = payload.get("type").and_then(Value::as_str).unwrap_or("");
    let event_id = payload.get("id").map(|v| v.to_string().trim_matches('"').to_string())
        .unwrap_or_else(|| hex::encode(Sha256::digest(text.as_bytes())));
    sqlx::query(
        "INSERT INTO payment_webhook_events (provider, provider_event_id, payload, signature_verified)
         VALUES ('coinpayments', $1, $2, true) ON CONFLICT (provider, provider_event_id) DO NOTHING"
    ).bind(&event_id).bind(&payload).execute(&state.db).await?;

    let candidates: Vec<String> = ["/invoice/id", "/invoice/invoiceId", "/invoice/customData/order_id"].iter()
        .filter_map(|p| payload.pointer(p).and_then(Value::as_str)).map(str::to_owned).collect();
    if candidates.is_empty() {
        return Err(AppError::BadRequest("missing invoice id"));
    }
    let Some((order_id, user_id, credits)) = sqlx::query_as::<_, (Uuid, Uuid, i64)>(
        "SELECT id, user_id, credit_amount FROM crypto_payment_orders
         WHERE provider = 'coinpayments' AND (provider_invoice_id = ANY($1) OR id::text = ANY($1))"
    ).bind(&candidates).fetch_optional(&state.db).await? else {
        // The webhook can arrive before the invoice id is saved; ask CoinPayments to retry.
        return Ok(StatusCode::SERVICE_UNAVAILABLE);
    };

    apply_event(&state, order_id, user_id, credits, kind).await?;
    sqlx::query("UPDATE payment_webhook_events SET processed_at = now() WHERE provider = 'coinpayments' AND provider_event_id = $1")
        .bind(&event_id).execute(&state.db).await?;
    Ok(StatusCode::OK)
}

async fn apply_event(state: &AppState, order_id: Uuid, user_id: Uuid, credits: i64, kind: &str) -> Result<(), AppError> {
    match kind {
        "invoicePending" => set_status(&state.db, order_id, "confirming").await?,
        "invoicePaid" => set_status(&state.db, order_id, "paid").await?,
        "invoiceCancelled" => set_status(&state.db, order_id, "cancelled").await?,
        "invoiceTimedOut" => set_status(&state.db, order_id, "expired").await?,
        "invoiceCompleted" => {
            service::credit(&state.db, user_id, order_id, credits,
                &format!("crypto:{order_id}"), "Crypto top-up").await?;
            sqlx::query(
                "UPDATE crypto_payment_orders SET status = 'settled', paid_at = COALESCE(paid_at, now())
                 WHERE id = $1 AND status <> 'refunded'"
            ).bind(order_id).execute(&state.db).await?;
        }
        _ => {}
    }
    Ok(())
}

async fn fetch_invoice_status(state: &AppState, cfg: &CoinPaymentsConfig, invoice_id: &str) -> Result<String, AppError> {
    let url = format!("{}/api/v2/merchant/invoices/{}", cfg.base_url.trim_end_matches('/'), invoice_id);
    let timestamp = Utc::now().format("%Y-%m-%dT%H:%M:%S").to_string();
    let mac = mac_for(&cfg.client_secret, &signing_message("GET", &url, &cfg.client_id, &timestamp, ""))?;
    let signature = B64.encode(mac.finalize().into_bytes());
    let response = state.http.get(&url)
        .header("X-CoinPayments-Client", &cfg.client_id)
        .header("X-CoinPayments-Timestamp", &timestamp)
        .header("X-CoinPayments-Signature", signature)
        .send().await.map_err(|_| AppError::Upstream)?;
    if !response.status().is_success() {
        return Err(AppError::Upstream);
    }
    let value: Value = response.json().await.map_err(|_| AppError::Upstream)?;
    value.get("status").and_then(Value::as_str).map(str::to_owned).ok_or(AppError::Upstream)
}

/// Asks CoinPayments about recent unpaid orders and applies the result. Returns how many were settled.
pub async fn reconcile_once(state: &AppState) -> Result<u64, AppError> {
    let Some(cfg) = state.coinpayments.clone() else { return Ok(0) };
    let rows = sqlx::query_as::<_, (Uuid, Uuid, i64, String)>(
        "SELECT id, user_id, credit_amount, provider_invoice_id FROM crypto_payment_orders
         WHERE provider = 'coinpayments' AND provider_invoice_id IS NOT NULL
           AND status IN ('pending', 'confirming', 'paid') AND created_at > now() - interval '3 days'
         ORDER BY created_at LIMIT 20"
    ).fetch_all(&state.db).await?;
    let mut settled = 0;
    for (order_id, user_id, credits, invoice_id) in rows {
        let Ok(status) = fetch_invoice_status(state, &cfg, &invoice_id).await else { continue };
        let kind = match status.as_str() {
            "completed" => "invoiceCompleted",
            "paid" => "invoicePaid",
            "pending" => "invoicePending",
            "cancelled" => "invoiceCancelled",
            "timedOut" => "invoiceTimedOut",
            _ => continue,
        };
        apply_event(state, order_id, user_id, credits, kind).await?;
        if kind == "invoiceCompleted" { settled += 1; }
    }
    Ok(settled)
}

pub async fn reconcile_loop(state: AppState) {
    loop {
        tokio::time::sleep(std::time::Duration::from_secs(60)).await;
        match reconcile_once(&state).await {
            Ok(n) if n > 0 => tracing::info!(settled = n, "reconciled crypto payments"),
            Ok(_) => {}
            Err(error) => tracing::warn!(%error, "payment reconcile failed"),
        }
    }
}
