use smith_auth::{Identity, IdentityStore, LoginAttempt, StoreError, async_trait};
use sqlx::types::chrono::{DateTime, Utc};
use uuid::Uuid;

use super::{AccountStore, store_error};

#[derive(sqlx::FromRow)]
struct IdentityRow {
    provider: String,
    subject: String,
    user_id: Uuid,
    connected_at: DateTime<Utc>,
}

impl From<IdentityRow> for Identity {
    fn from(row: IdentityRow) -> Self {
        Self {
            provider: row.provider,
            subject: row.subject,
            user_id: row.user_id.to_string(),
            connected_at: row.connected_at.into(),
        }
    }
}

#[derive(sqlx::FromRow)]
struct AttemptRow {
    state_hash: String,
    browser_hash: String,
    provider: String,
    session_id: Option<String>,
    expires_at: DateTime<Utc>,
}

#[async_trait]
impl IdentityStore for AccountStore {
    /// Also deletes the expired ones of everyone, in the same trip to the database.
    async fn create_attempt(&self, attempt: LoginAttempt) -> Result<(), StoreError> {
        sqlx::query(
            "WITH expired AS (DELETE FROM login_attempts WHERE expires_at <= now())
             INSERT INTO login_attempts (state_hash, browser_hash, provider, session_id, expires_at)
             VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(attempt.state_hash)
        .bind(attempt.browser_hash)
        .bind(attempt.provider)
        .bind(attempt.session_id)
        .bind(DateTime::<Utc>::from(attempt.expires_at))
        .execute(&self.pool)
        .await
        .map_err(store_error)?;
        Ok(())
    }

    /// One query, so that each login works once: of two at the same moment, only one gets it.
    async fn take_attempt(&self, state_hash: &str) -> Result<Option<LoginAttempt>, StoreError> {
        let row: Option<AttemptRow> = sqlx::query_as("DELETE FROM login_attempts WHERE state_hash = $1 RETURNING *")
            .bind(state_hash)
            .fetch_optional(&self.pool)
            .await
            .map_err(store_error)?;
        Ok(row.map(|row| LoginAttempt {
            state_hash: row.state_hash,
            browser_hash: row.browser_hash,
            provider: row.provider,
            session_id: row.session_id,
            expires_at: row.expires_at.into(),
        }))
    }

    /// `false` if this Google account is someone's already, or the user has another one.
    async fn connect(&self, new: Identity) -> Result<bool, StoreError> {
        let user_id = Uuid::parse_str(&new.user_id).map_err(|e| StoreError::Other(e.to_string()))?;
        let done = sqlx::query(
            "INSERT INTO identities (provider, subject, user_id, connected_at) VALUES ($1, $2, $3, $4) ON CONFLICT DO NOTHING",
        )
        .bind(new.provider)
        .bind(new.subject)
        .bind(user_id)
        .bind(DateTime::<Utc>::from(new.connected_at))
        .execute(&self.pool)
        .await
        .map_err(store_error)?;
        Ok(done.rows_affected() > 0)
    }

    async fn find(&self, provider: &str, subject: &str) -> Result<Option<Identity>, StoreError> {
        let row: Option<IdentityRow> = sqlx::query_as("SELECT * FROM identities WHERE provider = $1 AND subject = $2")
            .bind(provider)
            .bind(subject)
            .fetch_optional(&self.pool)
            .await
            .map_err(store_error)?;
        Ok(row.map(Identity::from))
    }

    async fn find_for_user(&self, user_id: &str) -> Result<Vec<Identity>, StoreError> {
        let Ok(user_id) = Uuid::parse_str(user_id) else { return Ok(vec![]) };
        let rows: Vec<IdentityRow> =
            sqlx::query_as("SELECT * FROM identities WHERE user_id = $1 ORDER BY connected_at")
                .bind(user_id)
                .fetch_all(&self.pool)
                .await
                .map_err(store_error)?;
        Ok(rows.into_iter().map(Identity::from).collect())
    }

    async fn disconnect(&self, user_id: &str, provider: &str) -> Result<bool, StoreError> {
        let Ok(user_id) = Uuid::parse_str(user_id) else { return Ok(false) };
        let done = sqlx::query("DELETE FROM identities WHERE user_id = $1 AND provider = $2")
            .bind(user_id)
            .bind(provider)
            .execute(&self.pool)
            .await
            .map_err(store_error)?;
        Ok(done.rows_affected() > 0)
    }

    async fn disconnect_all(&self, user_id: &str) -> Result<(), StoreError> {
        let Ok(user_id) = Uuid::parse_str(user_id) else { return Ok(()) };
        sqlx::query("DELETE FROM identities WHERE user_id = $1")
            .bind(user_id)
            .execute(&self.pool)
            .await
            .map_err(store_error)?;
        Ok(())
    }
}
