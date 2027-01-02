use smith_auth::{Purpose, StoreError, Verification, VerificationStore, async_trait};
use uuid::Uuid;

use super::AccountStore;
use super::queries::{Timestamp, other_error};

#[derive(sqlx::FromRow)]
struct TokenRow {
    token_hash: String,
    user_id: Uuid,
    purpose: String,
    email: String,
    code_hash: Option<String>,
    code_attempts: i32,
    sent_at: Timestamp,
    expires_at: Timestamp,
}

impl TryFrom<TokenRow> for Verification {
    type Error = StoreError;

    fn try_from(row: TokenRow) -> Result<Self, StoreError> {
        let unexpected = || StoreError::Other("unexpected row in email_tokens".into());
        Ok(Self {
            user_id: row.user_id.to_string(),
            purpose: Purpose::parse(&row.purpose).ok_or_else(unexpected)?,
            email: row.email,
            token_hash: row.token_hash,
            code_hash: row.code_hash,
            code_attempts: row.code_attempts.try_into().map_err(|_| unexpected())?,
            sent_at: row.sent_at.into(),
            expires_at: row.expires_at.into(),
        })
    }
}

#[async_trait]
impl VerificationStore for AccountStore {
    /// Also deletes the expired ones of everyone, in the same trip to the database.
    async fn create(&self, new: Verification) -> Result<(), StoreError> {
        let user_id = Uuid::parse_str(&new.user_id).map_err(other_error)?;
        let attempts = i32::try_from(new.code_attempts).map_err(other_error)?;
        let query = sqlx::query(
            "WITH expired AS (DELETE FROM email_tokens WHERE expires_at <= now())
             INSERT INTO email_tokens (token_hash, user_id, purpose, email, code_hash, code_attempts, sent_at, expires_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
        )
        .bind(new.token_hash)
        .bind(user_id)
        .bind(new.purpose.as_str())
        .bind(new.email)
        .bind(new.code_hash)
        .bind(attempts)
        .bind(Timestamp::from(new.sent_at))
        .bind(Timestamp::from(new.expires_at));
        self.run(query).await?;
        Ok(())
    }

    async fn find_by_email(&self, email: &str, purpose: Purpose) -> Result<Vec<Verification>, StoreError> {
        let query = sqlx::query_as("SELECT * FROM email_tokens WHERE email = $1 AND purpose = $2")
            .bind(email)
            .bind(purpose.as_str());
        let rows: Vec<TokenRow> = self.find_rows(query).await?;
        rows.into_iter().map(Verification::try_from).collect()
    }

    async fn find_by_token(&self, token_hash: &str) -> Result<Option<Verification>, StoreError> {
        let row: Option<TokenRow> =
            self.find_row(sqlx::query_as("SELECT * FROM email_tokens WHERE token_hash = $1").bind(token_hash)).await?;
        row.map(Verification::try_from).transpose()
    }

    /// One query, so that guesses at the same moment can't get past the limit.
    async fn count_attempt(&self, token_hash: &str, max: u32) -> Result<bool, StoreError> {
        let query = sqlx::query(
            "UPDATE email_tokens SET code_attempts = code_attempts + 1 WHERE token_hash = $1 AND code_attempts < $2",
        )
        .bind(token_hash)
        .bind(i32::try_from(max).unwrap_or(i32::MAX));
        self.run(query).await
    }

    /// One query, so that a link works once: of two at the same moment, only one deletes the row.
    async fn take(&self, token_hash: &str) -> Result<bool, StoreError> {
        self.run(sqlx::query("DELETE FROM email_tokens WHERE token_hash = $1").bind(token_hash)).await
    }

    async fn delete_for_user(&self, user_id: &str) -> Result<(), StoreError> {
        let Ok(user_id) = Uuid::parse_str(user_id) else { return Ok(()) };
        self.run(sqlx::query("DELETE FROM email_tokens WHERE user_id = $1").bind(user_id)).await?;
        Ok(())
    }
}
