//! Accounts: where `smith-auth` keeps its users and logins, in our own Postgres tables.
//! Guests don't have any of it, and play the same when there is no database.

mod email_tokens;
mod games;
#[cfg(test)]
mod games_tests;
pub mod http;
#[cfg(test)]
mod http_tests;
mod identities;
mod leaderboard;
#[cfg(test)]
mod leaderboard_tests;
mod logins;
mod profile;
#[cfg(test)]
mod profile_tests;
mod queries;
pub mod service;
mod sessions;
pub mod settings;
mod stats;
#[cfg(test)]
mod tests;
mod users;

use std::time::Duration;

use sqlx::PgPool;
use sqlx::migrate::Migrator;
use sqlx::postgres::PgPoolOptions;

/// The files in `migrations/`, built into the program.
static MIGRATIONS: Migrator = sqlx::migrate!();

/// Few on purpose: only logging in, starting to play and saving a finished game need the
/// database, never a move.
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
