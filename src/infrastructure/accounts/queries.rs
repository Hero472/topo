//! How the stores of accounts run their queries, with errors `smith-auth` understands.

use std::fmt::Display;

use smith_auth::StoreError;
use sqlx::postgres::{PgArguments, PgRow};
use sqlx::query::{Query, QueryAs};
use sqlx::types::chrono::{DateTime, Utc};
use sqlx::{FromRow, Postgres};

use super::AccountStore;

/// A moment, as the tables keep it.
pub(super) type Timestamp = DateTime<Utc>;

impl AccountStore {
    /// Runs a query that changes rows. `false` if there was none to change.
    pub(super) async fn run(&self, query: Query<'_, Postgres, PgArguments>) -> Result<bool, StoreError> {
        let done = query.execute(&self.pool).await.map_err(store_error)?;
        Ok(done.rows_affected() > 0)
    }

    /// The row a query finds, if any.
    pub(super) async fn find_row<R>(
        &self,
        query: QueryAs<'_, Postgres, R, PgArguments>,
    ) -> Result<Option<R>, StoreError>
    where
        R: for<'r> FromRow<'r, PgRow> + Send + Unpin,
    {
        query.fetch_optional(&self.pool).await.map_err(store_error)
    }

    /// Every row a query finds.
    pub(super) async fn find_rows<R>(&self, query: QueryAs<'_, Postgres, R, PgArguments>) -> Result<Vec<R>, StoreError>
    where
        R: for<'r> FromRow<'r, PgRow> + Send + Unpin,
    {
        query.fetch_all(&self.pool).await.map_err(store_error)
    }
}

/// `smith-auth` has to know when a username or email is taken; the rest is only logged.
pub(super) fn store_error(error: sqlx::Error) -> StoreError {
    match error.as_database_error().and_then(|error| error.constraint()) {
        Some("users_username_key") => StoreError::DuplicateUsername,
        Some("users_email_key") => StoreError::DuplicateEmail,
        _ => other_error(error),
    }
}

/// An error nobody can do anything about, only log.
pub(super) fn other_error(error: impl Display) -> StoreError {
    StoreError::Other(error.to_string())
}
