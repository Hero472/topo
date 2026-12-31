use std::time::SystemTime;

use smith_auth::{Session, SessionStore, StoreError, async_trait};
use sqlx::types::chrono::{DateTime, Utc};
use uuid::Uuid;

use super::{AccountStore, store_error};

/// Logins with a cookie only. A login with tokens (JWT) needs columns we don't have, so it is refused.
#[async_trait]
impl SessionStore for AccountStore {
    /// Also deletes the expired logins of everyone, in the same trip to the database.
    async fn create(&self, session: Session) -> Result<(), StoreError> {
        if session.refresh_id.is_some() {
            return Err(StoreError::Other("only logins with a cookie are supported".into()));
        }
        let user_id = Uuid::parse_str(&session.user_id).map_err(|e| StoreError::Other(e.to_string()))?;
        sqlx::query(
            "WITH expired AS (DELETE FROM sessions WHERE expires_at <= now())
             INSERT INTO sessions (id, user_id, created_at, expires_at) VALUES ($1, $2, $3, $4)",
        )
        .bind(session.id)
        .bind(user_id)
        .bind(DateTime::<Utc>::from(session.created_at))
        .bind(DateTime::<Utc>::from(session.expires_at))
        .execute(&self.pool)
        .await
        .map_err(store_error)?;
        Ok(())
    }

    async fn find(&self, id: &str) -> Result<Option<Session>, StoreError> {
        let row: Option<(Uuid, DateTime<Utc>, DateTime<Utc>)> =
            sqlx::query_as("SELECT user_id, created_at, expires_at FROM sessions WHERE id = $1")
                .bind(id)
                .fetch_optional(&self.pool)
                .await
                .map_err(store_error)?;
        Ok(row.map(|(user_id, created_at, expires_at)| Session {
            id: id.into(),
            user_id: user_id.to_string(),
            refresh_id: None,
            previous_refresh_id: None,
            rotated_at: None,
            created_at: created_at.into(),
            expires_at: expires_at.into(),
        }))
    }

    /// Only for logins with tokens, and there are none.
    async fn rotate(&self, _id: &str, _from: &str, _to: &str, _expires_at: SystemTime) -> Result<bool, StoreError> {
        Ok(false)
    }

    async fn extend(&self, id: &str, expires_at: SystemTime) -> Result<bool, StoreError> {
        let done = sqlx::query("UPDATE sessions SET expires_at = $2 WHERE id = $1 AND expires_at > now()")
            .bind(id)
            .bind(DateTime::<Utc>::from(expires_at))
            .execute(&self.pool)
            .await
            .map_err(store_error)?;
        Ok(done.rows_affected() > 0)
    }

    async fn delete(&self, id: &str) -> Result<(), StoreError> {
        sqlx::query("DELETE FROM sessions WHERE id = $1").bind(id).execute(&self.pool).await.map_err(store_error)?;
        Ok(())
    }

    async fn delete_for_user(&self, user_id: &str) -> Result<(), StoreError> {
        let Ok(user_id) = Uuid::parse_str(user_id) else { return Ok(()) };
        sqlx::query("DELETE FROM sessions WHERE user_id = $1")
            .bind(user_id)
            .execute(&self.pool)
            .await
            .map_err(store_error)?;
        Ok(())
    }
}
