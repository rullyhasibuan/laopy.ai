use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::error::AppError;

type ExistingEntry = (Uuid, i64, String, Uuid);

async fn lock_wallet(
    tx: &mut Transaction<'_, Postgres>,
    user_id: Uuid,
) -> Result<Uuid, AppError> {
    sqlx::query_scalar::<_, Uuid>("SELECT id FROM wallets WHERE user_id = $1 FOR UPDATE")
        .bind(user_id)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(AppError::Unauthorized)
}

async fn find_entry(
    tx: &mut Transaction<'_, Postgres>,
    key: &str,
) -> Result<Option<ExistingEntry>, AppError> {
    Ok(sqlx::query_as::<_, ExistingEntry>(
        "SELECT wallet_id, amount_credits, entry_type, reference_id
         FROM wallet_ledger WHERE idempotency_key = $1"
    )
    .bind(key)
    .fetch_optional(&mut **tx)
    .await?)
}

fn validate_operation(amount: i64, key: &str, suffix: usize) -> Result<(), AppError> {
    if amount <= 0 {
        return Err(AppError::BadRequest("credit amount must be positive"));
    }
    if key.trim().is_empty() || key.len() + suffix > 128 {
        return Err(AppError::BadRequest("idempotency key is invalid or too long"));
    }
    Ok(())
}

fn matches(entry: &ExistingEntry, wallet_id: Uuid, amount: i64, kind: &str, reference_id: Uuid) -> bool {
    entry.0 == wallet_id && entry.1 == amount && entry.2 == kind && entry.3 == reference_id
}

/// Reserve spendable credits before sending a billable request to an AI provider.
pub async fn reserve(
    pool: &PgPool,
    user_id: Uuid,
    reference_id: Uuid,
    amount: i64,
    idempotency_key: &str,
) -> Result<(), AppError> {
    validate_operation(amount, idempotency_key, 0)?;
    let mut tx = pool.begin().await?;
    let wallet_id = lock_wallet(&mut tx, user_id).await?;

    if let Some(existing) = find_entry(&mut tx, idempotency_key).await? {
        if !matches(&existing, wallet_id, amount, "reserve", reference_id) {
            return Err(AppError::Conflict);
        }
        tx.commit().await?;
        return Ok(());
    }

    let updated = sqlx::query(
        "UPDATE wallets
         SET balance_credits = balance_credits - $2,
             reserved_credits = reserved_credits + $2,
             updated_at = now()
         WHERE id = $1 AND balance_credits >= $2"
    )
    .bind(wallet_id)
    .bind(amount)
    .execute(&mut *tx)
    .await?;

    if updated.rows_affected() != 1 {
        return Err(AppError::InsufficientFunds);
    }

    sqlx::query(
        "INSERT INTO wallet_ledger
         (wallet_id, user_id, entry_type, amount_credits, reference_type, reference_id, idempotency_key, description)
         VALUES ($1, $2, 'reserve', $3, 'ai_request', $4, $5, 'AI request credit reservation')"
    )
    .bind(wallet_id).bind(user_id).bind(amount).bind(reference_id).bind(idempotency_key)
    .execute(&mut *tx).await?;

    tx.commit().await?;
    Ok(())
}

/// Capture actual usage and release unused reserved credits in one transaction.
/// Multiple reservations for one AI request are supported for conservative overage handling.
pub async fn settle(
    pool: &PgPool,
    user_id: Uuid,
    reference_id: Uuid,
    reserved: i64,
    captured: i64,
    idempotency_key: &str,
) -> Result<(), AppError> {
    validate_operation(reserved, idempotency_key, 8)?;
    if captured < 0 || captured > reserved {
        return Err(AppError::BadRequest("captured credits must be between zero and reserved credits"));
    }

    let capture_key = format!("{idempotency_key}:capture");
    let release_key = format!("{idempotency_key}:release");
    let released = reserved - captured;

    let mut tx = pool.begin().await?;
    let wallet_id = lock_wallet(&mut tx, user_id).await?;

    let reserve_total = sqlx::query_scalar::<_, i64>(
        "SELECT COALESCE(SUM(amount_credits), 0) FROM wallet_ledger
         WHERE wallet_id = $1 AND reference_id = $2 AND entry_type = 'reserve'"
    )
    .bind(wallet_id)
    .bind(reference_id)
    .fetch_one(&mut *tx)
    .await?;

    if reserve_total != reserved {
        return Err(AppError::Conflict);
    }

    let existing_capture = find_entry(&mut tx, &capture_key).await?;
    let existing_release = find_entry(&mut tx, &release_key).await?;
    if existing_capture.is_some() || existing_release.is_some() {
        let capture_ok = if captured == 0 {
            existing_capture.is_none()
        } else {
            existing_capture.as_ref().is_some_and(|e| matches(e, wallet_id, captured, "capture", reference_id))
        };
        let release_ok = if released == 0 {
            existing_release.is_none()
        } else {
            existing_release.as_ref().is_some_and(|e| matches(e, wallet_id, released, "release", reference_id))
        };
        if capture_ok && release_ok {
            tx.commit().await?;
            return Ok(());
        }
        return Err(AppError::Conflict);
    }

    let updated = sqlx::query(
        "UPDATE wallets
         SET reserved_credits = reserved_credits - $2,
             balance_credits = balance_credits + $3,
             updated_at = now()
         WHERE id = $1 AND reserved_credits >= $2"
    )
    .bind(wallet_id).bind(reserved).bind(released)
    .execute(&mut *tx).await?;

    if updated.rows_affected() != 1 {
        return Err(AppError::Conflict);
    }

    if captured > 0 {
        sqlx::query(
            "INSERT INTO wallet_ledger
             (wallet_id, user_id, entry_type, amount_credits, reference_type, reference_id, idempotency_key, description)
             VALUES ($1, $2, 'capture', $3, 'ai_request', $4, $5, 'AI request usage captured')"
        )
        .bind(wallet_id).bind(user_id).bind(captured).bind(reference_id).bind(&capture_key)
        .execute(&mut *tx).await?;
    }

    if released > 0 {
        sqlx::query(
            "INSERT INTO wallet_ledger
             (wallet_id, user_id, entry_type, amount_credits, reference_type, reference_id, idempotency_key, description)
             VALUES ($1, $2, 'release', $3, 'ai_request', $4, $5, 'Unused AI request reservation released')"
        )
        .bind(wallet_id).bind(user_id).bind(released).bind(reference_id).bind(&release_key)
        .execute(&mut *tx).await?;
    }

    tx.commit().await?;
    Ok(())
}

/// Credit a wallet only after trusted payment settlement has verified payment finality.
pub async fn credit(
    pool: &PgPool,
    user_id: Uuid,
    reference_id: Uuid,
    amount: i64,
    idempotency_key: &str,
    description: &str,
) -> Result<(), AppError> {
    validate_operation(amount, idempotency_key, 0)?;
    let mut tx = pool.begin().await?;
    let wallet_id = lock_wallet(&mut tx, user_id).await?;

    if let Some(existing) = find_entry(&mut tx, idempotency_key).await? {
        if !matches(&existing, wallet_id, amount, "credit", reference_id) {
            return Err(AppError::Conflict);
        }
        tx.commit().await?;
        return Ok(());
    }

    sqlx::query("UPDATE wallets SET balance_credits = balance_credits + $2, updated_at = now() WHERE id = $1")
        .bind(wallet_id).bind(amount).execute(&mut *tx).await?;
    sqlx::query(
        "INSERT INTO wallet_ledger
         (wallet_id, user_id, entry_type, amount_credits, reference_type, reference_id, idempotency_key, description)
         VALUES ($1, $2, 'credit', $3, 'payment', $4, $5, $6)"
    )
    .bind(wallet_id).bind(user_id).bind(amount).bind(reference_id).bind(idempotency_key).bind(description)
    .execute(&mut *tx).await?;

    tx.commit().await?;
    Ok(())
}

/// One-time free trial credits per account. Change here to adjust the amount.
pub const TRIAL_CREDITS: i64 = 10_000;

/// Returns true if credits were granted, false if the trial was already claimed.
pub async fn grant_trial(pool: &PgPool, user_id: Uuid) -> Result<bool, AppError> {
    let key = format!("trial:{user_id}");
    let mut tx = pool.begin().await?;
    let wallet_id = lock_wallet(&mut tx, user_id).await?;

    if find_entry(&mut tx, &key).await?.is_some() {
        return Ok(false);
    }

    sqlx::query("UPDATE wallets SET balance_credits = balance_credits + $2, updated_at = now() WHERE id = $1")
        .bind(wallet_id).bind(TRIAL_CREDITS).execute(&mut *tx).await?;
    sqlx::query(
        "INSERT INTO wallet_ledger
         (wallet_id, user_id, entry_type, amount_credits, reference_type, reference_id, idempotency_key, description)
         VALUES ($1, $2, 'credit', $3, 'trial', $4, $5, 'Free trial credits')"
    )
    .bind(wallet_id).bind(user_id).bind(TRIAL_CREDITS).bind(user_id).bind(&key)
    .execute(&mut *tx).await?;

    tx.commit().await?;
    Ok(true)
}
