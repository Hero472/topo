//! Accounts: where `smith-auth` keeps its users and logins, in our own Postgres tables.
//! Guests don't have any of it, and play the same when there is no database.

mod email_tokens;
pub mod http;
mod identities;
pub mod service;
mod sessions;
pub mod settings;
#[cfg(test)]
mod http_tests;
mod logins;
#[cfg(test)]
mod tests;
mod users;

use std::time::Duration;

use smith_auth::StoreError;
use sqlx::PgPool;
use sqlx::migrate::Migrator;
use sqlx::postgres::PgPoolOptions;

/// The files in `migrations/`, built into the program.
static MIGRATIONS: Migrator = sqlx::migrate!();

/// Few on purpose: only logging in and starting to play need the database, never a move.
const MAX_CONNECTIONS: u32 = 5;
/// Unused connections close after this, so that Neon can go to sleep.
const IDLE_TIMEOUT: Duration = Duration::from_secs(60);
/// How long a request waits for a connection. Waking Neon up takes about a second.
const ACQUIRE_TIMEOUT: Duration = Duration::from_secs(5);

/// The tables of accounts, for `smith_auth::Accounts`. Clones share their connections.
#[derive(Clone)]
pub struct AccountStore {
    pool: PgPool,
}

impl AccountStore {
    /// Connects when it is first needed, so the server starts without the database too.
    /// `url` must be Neon's direct address: the pooled one breaks the lock that keeps two
    /// servers from migrating at once.
    pub fn open(url: &str) -> Result<Self, sqlx::Error> {
        let pool = PgPoolOptions::new()
            .max_connections(MAX_CONNECTIONS)
            .idle_timeout(IDLE_TIMEOUT)
            .acquire_timeout(ACQUIRE_TIMEOUT)
            .connect_lazy(url)?;
        Ok(Self { pool })
    }

    /// Creates the tables, or brings them up to date.
    pub async fn migrate(&self) -> Result<(), sqlx::Error> {
        Ok(MIGRATIONS.run(&self.pool).await?)
    }
}

/// `smith-auth` has to know when a username or email is taken; the rest is only logged.
fn store_error(error: sqlx::Error) -> StoreError {
    match error.as_database_error().and_then(|error| error.constraint()) {
        Some("users_username_key") => StoreError::DuplicateUsername,
        Some("users_email_key") => StoreError::DuplicateEmail,
        _ => StoreError::Other(error.to_string()),
    }
}
