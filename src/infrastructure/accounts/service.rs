//! `smith-auth`, set up for Topo.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use smith_auth::{Accounts, AccountsConfig, AuthRoutes, SessionConfig};
use tokio::sync::Semaphore;

use super::AccountStore;
use crate::infrastructure::limits::allowed_origins::AllowedOrigins;

/// Requests that may check or store a password at once. Each keeps the CPU busy for a good part
/// of a second, on purpose, and the games share that CPU.
const PASSWORDS_AT_ONCE: usize = 2;
/// How long to wait before trying again to reach a database that doesn't answer.
const RETRY_AFTER: Duration = Duration::from_secs(30);
/// As long as a name in the game may be.
const MAX_USERNAME: usize = 20;
/// Names that would pass for the site itself, or for a bot of the ladder.
const RESERVED: &[&str] =
    &["admin", "administrator", "moderator", "support", "topo", "playtopo", "rex", "lenora", "joule", "winston"];

/// Accounts, for the server. Clones share everything.
#[derive(Clone)]
pub struct AccountService {
    pub(super) accounts: Accounts,
    pub(super) routes: AuthRoutes,
    pub(super) cookie: SessionConfig,
    pub(super) passwords: Arc<Semaphore>,
    store: AccountStore,
    /// Whether the tables are there and up to date.
    ready: Arc<AtomicBool>,
}

impl AccountService {
    /// `None` without `DATABASE_URL`, or if it is wrong: a mistake in it must not stop the games.
    pub fn from_env(allowed_origins: &AllowedOrigins) -> Option<Self> {
        let Ok(url) = std::env::var("DATABASE_URL") else {
            log::warn!("No DATABASE_URL: there are no accounts, everyone is a guest");
            return None;
        };
        match AccountStore::open(&url) {
            Ok(store) => Some(Self::new(store, allowed_origins)),
            Err(error) => {
                log::error!("there are no accounts, DATABASE_URL is wrong: {error}");
                None
            }
        }
    }

    pub fn new(store: AccountStore, allowed_origins: &AllowedOrigins) -> Self {
        let config = AccountsConfig {
            max_username_length: MAX_USERNAME,
            reserved_usernames: RESERVED.to_vec(),
            ..Default::default()
        };
        let accounts = Accounts::with_config(store.clone(), store.clone(), config);
        // Browsers only send a secure cookie over HTTPS, which `cargo run` doesn't have.
        let cookie = SessionConfig { secure: !cfg!(debug_assertions), ..Default::default() };
        let routes = AuthRoutes::cookies(accounts.clone(), cookie.clone())
            .allowed_origins(allowed_origins.iter())
            // The address comes from us, see `http::guard`.
            .behind_proxy();
        Self {
            accounts,
            routes,
            cookie,
            passwords: Arc::new(Semaphore::new(PASSWORDS_AT_ONCE)),
            store,
            ready: Arc::default(),
        }
    }

    /// Brings the tables up to date, however long the database takes to answer.
    pub async fn prepare(&self) {
        while let Err(error) = self.store.migrate().await {
            log::error!("accounts are not ready, trying again in {}s: {error}", RETRY_AFTER.as_secs());
            tokio::time::sleep(RETRY_AFTER).await;
        }
        self.ready.store(true, Ordering::Release);
        log::info!("accounts are ready");
    }

    pub fn is_ready(&self) -> bool {
        self.ready.load(Ordering::Acquire)
    }
}
