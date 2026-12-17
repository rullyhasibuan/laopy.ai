use argon2::{
    password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString},
    Argon2,
};
use axum::{extract::State, http::{header::AUTHORIZATION, HeaderMap, StatusCode}, Json};
use chrono::{Duration, Utc};
use jsonwebtoken::{decode, encode, DecodingKey, EncodingKey, Header, Validation};
use rand::{rngs::OsRng, RngCore};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::{FromRow, Postgres, Transaction};
use uuid::Uuid;

use crate::{error::AppError, state::AppState};

#[derive(Deserialize)]
pub struct RegisterRequest {
    pub email: String,
    pub password: String,
}

#[derive(Deserialize)]
pub struct LoginRequest {
    pub email: String,
    pub password: String,
}

#[derive(Deserialize)]
pub struct RefreshRequest {
    pub refresh_token: String,
}

#[derive(Serialize)]
pub struct AuthResponse {
    pub access_token: String,
    pub token_type: &'static str,
    pub expires_in: i64,
    pub refresh_token: String,
    pub user: UserView,
}

#[derive(Serialize)]
pub struct UserView {
    pub id: Uuid,
    pub email: String,
}

#[derive(Serialize)]
pub struct MessageResponse {
    pub message: &'static str,
}

#[derive(Serialize, Deserialize)]
struct Claims {
    sub: String,
    iss: String,
    iat: usize,
    exp: usize,
}

#[derive(FromRow)]
struct AuthUser {
    id: Uuid,
    email: String,
    password_hash: Option<String>,
    status: String,
}

#[derive(FromRow)]
struct RefreshSession {
    id: Uuid,
    user_id: Uuid,
    expires_at: chrono::DateTime<Utc>,
    revoked_at: Option<chrono::DateTime<Utc>>,
    email: String,
    status: String,
}

fn normalize_email(email: &str) -> Result<String, AppError> {
    let value = email.trim().to_ascii_lowercase();
    let mut parts = value.split('@');
    let valid = parts.next().is_some_and(|p| !p.is_empty())
        && parts.next().is_some_and(|p| p.contains('.') && !p.starts_with('.') && !p.ends_with('.'))
        && parts.next().is_none()
        && value.len() <= 254;
    if !valid {
        return Err(AppError::BadRequest("email is invalid"));
    }
    Ok(value)
}

async fn hash_password(password: String) -> Result<String, AppError> {
    tokio::task::spawn_blocking(move || {
        let salt = SaltString::generate(&mut OsRng);
        Argon2::default()
            .hash_password(password.as_bytes(), &salt)
            .map(|hash| hash.to_string())
            .map_err(|_| AppError::Internal)
    }).await.map_err(|_| AppError::Internal)?
}

async fn verify_password(password: String, encoded_hash: String) -> Result<bool, AppError> {
    tokio::task::spawn_blocking(move || {
        let parsed = PasswordHash::new(&encoded_hash).map_err(|_| AppError::Internal)?;
        Ok(Argon2::default().verify_password(password.as_bytes(), &parsed).is_ok())
    }).await.map_err(|_| AppError::Internal)?
}

fn new_refresh_token() -> String {
    let mut bytes = [0_u8; 32];
    OsRng.fill_bytes(&mut bytes);
    hex::encode(bytes)
}

fn token_hash(token: &str) -> String {
    hex::encode(Sha256::digest(token.as_bytes()))
}

fn create_access_token(state: &AppState, user_id: Uuid) -> Result<String, AppError> {
    let now = Utc::now().timestamp();
    let claims = Claims {
        sub: user_id.to_string(),
        iss: "laopy.ai".into(),
        iat: now as usize,
        exp: (now + state.access_token_ttl_seconds) as usize,
    };
    encode(
        &Header::default(),
        &claims,
        &EncodingKey::from_secret(state.jwt_secret.as_bytes()),
    ).map_err(|_| AppError::Internal)
}

async fn create_session(
    tx: &mut Transaction<'_, Postgres>,
    state: &AppState,
    user_id: Uuid,
) -> Result<(String, String), AppError> {
    let refresh_token = new_refresh_token();
    let digest = token_hash(&refresh_token);
    let expires_at = Utc::now() + Duration::days(state.refresh_token_ttl_days);
    sqlx::query(
        "INSERT INTO auth_sessions (user_id, refresh_token_hash, expires_at) VALUES ($1, $2, $3)"
    )
    .bind(user_id)
    .bind(digest)
    .bind(expires_at)
    .execute(&mut **tx)
    .await?;
    let access_token = create_access_token(state, user_id)?;
    Ok((access_token, refresh_token))
}

pub async fn register(
    State(state): State<AppState>,
    Json(input): Json<RegisterRequest>,
) -> Result<(StatusCode, Json<AuthResponse>), AppError> {
    let email = normalize_email(&input.email)?;
    if input.password.len() < 12 || input.password.len() > 128 {
        return Err(AppError::BadRequest("password must be 12 to 128 bytes"));
    }
    let password_hash = hash_password(input.password).await?;
    let mut tx = state.db.begin().await?;
    let user = sqlx::query_as::<_, (Uuid, String)>(
        "INSERT INTO users (email, password_hash, status) VALUES ($1, $2, 'active') RETURNING id, email"
    )
    .bind(email)
    .bind(password_hash)
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query("INSERT INTO wallets (user_id) VALUES ($1)")
        .bind(user.0)
        .execute(&mut *tx)
        .await?;
    let (access_token, refresh_token) = create_session(&mut tx, &state, user.0).await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(AuthResponse {
        access_token,
        token_type: "Bearer",
        expires_in: state.access_token_ttl_seconds,
        refresh_token,
        user: UserView { id: user.0, email: user.1 },
    })))
}

pub async fn login(
    State(state): State<AppState>,
    Json(input): Json<LoginRequest>,
) -> Result<Json<AuthResponse>, AppError> {
    let email = normalize_email(&input.email)?;
    let user = sqlx::query_as::<_, AuthUser>(
        "SELECT id, email, password_hash, status FROM users WHERE email = $1"
    )
    .bind(email)
    .fetch_optional(&state.db)
    .await?
    .ok_or(AppError::Unauthorized)?;

    let encoded = user.password_hash.ok_or(AppError::Unauthorized)?;
    if user.status != "active" || !verify_password(input.password, encoded).await? {
        return Err(AppError::Unauthorized);
    }

    let mut tx = state.db.begin().await?;
    let (access_token, refresh_token) = create_session(&mut tx, &state, user.id).await?;
    tx.commit().await?;
    Ok(Json(AuthResponse {
        access_token,
        token_type: "Bearer",
        expires_in: state.access_token_ttl_seconds,
        refresh_token,
        user: UserView { id: user.id, email: user.email },
    }))
}

pub async fn refresh(
    State(state): State<AppState>,
    Json(input): Json<RefreshRequest>,
) -> Result<Json<AuthResponse>, AppError> {
    if input.refresh_token.len() != 64 {
        return Err(AppError::Unauthorized);
    }
    let digest = token_hash(&input.refresh_token);
    let mut tx = state.db.begin().await?;
    let session = sqlx::query_as::<_, RefreshSession>(
        "SELECT s.id, s.user_id, s.expires_at, s.revoked_at, u.email, u.status
         FROM auth_sessions s JOIN users u ON u.id = s.user_id
         WHERE s.refresh_token_hash = $1 FOR UPDATE OF s"
    )
    .bind(digest)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(AppError::Unauthorized)?;

    if session.revoked_at.is_some() || session.expires_at <= Utc::now() || session.status != "active" {
        return Err(AppError::Unauthorized);
    }
    sqlx::query("UPDATE auth_sessions SET revoked_at = now() WHERE id = $1")
        .bind(session.id)
        .execute(&mut *tx)
        .await?;
    let (access_token, refresh_token) = create_session(&mut tx, &state, session.user_id).await?;
    tx.commit().await?;
    Ok(Json(AuthResponse {
        access_token,
        token_type: "Bearer",
        expires_in: state.access_token_ttl_seconds,
        refresh_token,
        user: UserView { id: session.user_id, email: session.email },
    }))
}

pub async fn logout(
    State(state): State<AppState>,
    Json(input): Json<RefreshRequest>,
) -> Result<Json<MessageResponse>, AppError> {
    if input.refresh_token.len() != 64 {
        return Err(AppError::Unauthorized);
    }
    sqlx::query("UPDATE auth_sessions SET revoked_at = now() WHERE refresh_token_hash = $1 AND revoked_at IS NULL")
        .bind(token_hash(&input.refresh_token))
        .execute(&state.db)
        .await?;
    Ok(Json(MessageResponse { message: "logged_out" }))
}

pub async fn authenticated_user(state: &AppState, headers: &HeaderMap) -> Result<Uuid, AppError> {
    let value = headers.get(AUTHORIZATION).and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer ")).ok_or(AppError::Unauthorized)?;
    let mut validation = Validation::default();
    validation.set_issuer(&["laopy.ai"]);
    let claims = decode::<Claims>(
        value,
        &DecodingKey::from_secret(state.jwt_secret.as_bytes()),
        &validation,
    ).map_err(|_| AppError::Unauthorized)?.claims;
    let user_id = Uuid::parse_str(&claims.sub).map_err(|_| AppError::Unauthorized)?;
    sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM users WHERE id = $1 AND status = 'active'"
    )
    .bind(user_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or(AppError::Unauthorized)
}

pub async fn me(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<UserView>, AppError> {
    let user_id = authenticated_user(&state, &headers).await?;
    let user = sqlx::query_as::<_, (Uuid, String)>(
        "SELECT id, email FROM users WHERE id = $1 AND status = 'active'"
    )
    .bind(user_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or(AppError::Unauthorized)?;
    Ok(Json(UserView { id: user.0, email: user.1 }))
}
