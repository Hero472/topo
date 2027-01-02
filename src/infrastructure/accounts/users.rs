use std::time::SystemTime;

use smith_auth::{NewUser, StoreError, UserChange, UserRecord, UserStore, async_trait};
use uuid::Uuid;

use super::AccountStore;
use super::queries::{Timestamp, store_error};
use crate::core::player::PlayerId;

/// A row of `users`, without what only Topo needs.
#[derive(sqlx::FromRow)]
struct UserRow {
    id: Uuid,
    username: Option<String>,
    email: String,
    email_verified_at: Option<Timestamp>,
    password_hash: Option<String>,
    role: String,
    blocked_at: Option<Timestamp>,
    blocked_until: Option<Timestamp>,
    blocked_reason: Option<String>,
    created_at: Timestamp,
    updated_at: Timestamp,
}

impl From<UserRow> for UserRecord {
    fn from(row: UserRow) -> Self {
        Self {
            id: row.id.to_string(),
            username: row.username,
            email: Some(row.email),
            email_verified_at: row.email_verified_at.map(SystemTime::from),
            password_hash: row.password_hash,
            role: row.role,
            blocked_at: row.blocked_at.map(SystemTime::from),
            blocked_until: row.blocked_until.map(SystemTime::from),
            blocked_reason: row.blocked_reason,
            created_at: row.created_at.into(),
            updated_at: row.updated_at.into(),
        }
    }
}

/// What only Topo needs.
impl AccountStore {
    /// The name an account plays under, if it chose one.
    pub async fn display_name(&self, player: PlayerId) -> Result<Option<String>, sqlx::Error> {
        let name: Option<Option<String>> = sqlx::query_scalar("SELECT display_name FROM users WHERE id = $1")
            .bind(player.0)
            .fetch_optional(&self.pool)
            .await?;
        Ok(name.flatten())
    }

    pub async fn set_display_name(&self, player: PlayerId, name: &str) -> Result<(), sqlx::Error> {
        sqlx::query("UPDATE users SET updated_at = now(), display_name = $2 WHERE id = $1")
            .bind(player.0)
            .bind(name)
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}

#[async_trait]
impl UserStore for AccountStore {
    async fn find_by_id(&self, id: &str) -> Result<Option<UserRecord>, StoreError> {
        // Ids are UUIDs, so anything else is nobody's.
        let Ok(id) = Uuid::parse_str(id) else { return Ok(None) };
        let row: Option<UserRow> = self.find_row(sqlx::query_as("SELECT * FROM users WHERE id = $1").bind(id)).await?;
        Ok(row.map(UserRecord::from))
    }

    async fn find_by_username(&self, username: &str) -> Result<Option<UserRecord>, StoreError> {
        let row: Option<UserRow> =
            self.find_row(sqlx::query_as("SELECT * FROM users WHERE username = $1").bind(username)).await?;
        Ok(row.map(UserRecord::from))
    }

    async fn find_by_email(&self, email: &str) -> Result<Option<UserRecord>, StoreError> {
        let row: Option<UserRow> =
            self.find_row(sqlx::query_as("SELECT * FROM users WHERE email = $1").bind(email)).await?;
        Ok(row.map(UserRecord::from))
    }

    async fn find_by_role(&self, role: &str) -> Result<Vec<UserRecord>, StoreError> {
        let rows: Vec<UserRow> =
            self.find_rows(sqlx::query_as("SELECT * FROM users WHERE role = $1").bind(role)).await?;
        Ok(rows.into_iter().map(UserRecord::from).collect())
    }

    async fn create(&self, user: NewUser) -> Result<UserRecord, StoreError> {
        let row: UserRow = sqlx::query_as(
            "INSERT INTO users (id, username, email, email_verified_at, password_hash, role)
             VALUES ($1, $2, $3, $4, $5, $6)
             RETURNING *",
        )
        .bind(Uuid::new_v4())
        .bind(user.username)
        .bind(user.email)
        .bind(user.email_verified_at.map(Timestamp::from))
        .bind(user.password_hash)
        .bind(user.role)
        .fetch_one(&self.pool)
        .await
        .map_err(store_error)?;
        Ok(row.into())
    }

    /// Each change is one query on its own columns, so two at once can't undo each other.
    async fn update(&self, id: &str, change: UserChange) -> Result<bool, StoreError> {
        let Ok(id) = Uuid::parse_str(id) else { return Ok(false) };
        let query = match change {
            UserChange::Password(hash) => {
                sqlx::query("UPDATE users SET updated_at = now(), password_hash = $2 WHERE id = $1").bind(id).bind(hash)
            }
            UserChange::Role(role) => {
                sqlx::query("UPDATE users SET updated_at = now(), role = $2 WHERE id = $1").bind(id).bind(role)
            }
            UserChange::Username(username) => {
                sqlx::query("UPDATE users SET updated_at = now(), username = $2 WHERE id = $1").bind(id).bind(username)
            }
            UserChange::Email { address, verified_at } => {
                sqlx::query("UPDATE users SET updated_at = now(), email = $2, email_verified_at = $3 WHERE id = $1")
                    .bind(id)
                    .bind(address)
                    .bind(verified_at.map(Timestamp::from))
            }
            // Only if it is still their address: the link may be for an older one.
            UserChange::VerifyEmail { address, at } => {
                sqlx::query("UPDATE users SET updated_at = now(), email_verified_at = $3 WHERE id = $1 AND email = $2")
                    .bind(id)
                    .bind(address)
                    .bind(Timestamp::from(at))
            }
            UserChange::Block { at, until, reason } => sqlx::query(
                "UPDATE users SET updated_at = now(), blocked_at = $2, blocked_until = $3, blocked_reason = $4 WHERE id = $1",
            )
            .bind(id)
            .bind(Timestamp::from(at))
            .bind(until.map(Timestamp::from))
            .bind(reason),
            UserChange::Unblock => sqlx::query(
                "UPDATE users SET updated_at = now(), blocked_at = NULL, blocked_until = NULL, blocked_reason = NULL WHERE id = $1",
            )
            .bind(id),
        };
        self.run(query).await
    }

    /// Their logins go with them (`ON DELETE CASCADE`), and so do the games where nobody else
    /// has an account. The other games stay for the other player, without them.
    async fn delete(&self, id: &str) -> Result<bool, StoreError> {
        let Ok(id) = Uuid::parse_str(id) else { return Ok(false) };
        let mut tx = self.pool.begin().await.map_err(store_error)?;
        let deleted =
            sqlx::query("DELETE FROM users WHERE id = $1").bind(id).execute(&mut *tx).await.map_err(store_error)?;
        // After the user, so that of two players who leave at once, the last one sees it.
        sqlx::query("DELETE FROM games WHERE player1_id IS NULL AND player2_id IS NULL")
            .execute(&mut *tx)
            .await
            .map_err(store_error)?;
        tx.commit().await.map_err(store_error)?;
        Ok(deleted.rows_affected() > 0)
    }
}
