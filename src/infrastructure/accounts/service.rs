//! `smith-auth`, set up for Topo.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use smith_auth::{Accounts, AccountsConfig, AuthRoutes, SessionConfig};
use tokio::sync::{Semaphore, mpsc};
use uuid::Uuid;

use super::AccountStore;
use super::games::GameSaver;
use super::leaderboard::LastLeaderboard;
use super::logins::Logins;
use super::settings::Extras;
use crate::ai::ladder::BotChoice;
use crate::core::player::PlayerId;
use crate::infrastructure::limits::allowed_origins::AllowedOrigins;
use crate::infrastructure::room::finished::FinishedGame;
use crate::infrastructure::stores::session_store::SessionStore;

/// Requests that may check or store a password at once. Each keeps the CPU busy for a good part
/// of a second, on purpose, and the games share that CPU.
const PASSWORDS_AT_ONCE: usize = 2;
/// The cookie of a login.
pub const LOGIN_COOKIE: &str = "session";
/// How long to wait before trying again to reach a database that doesn't answer.
const RETRY_AFTER: Duration = Duration::from_secs(30);
/// The page that opens after a login with Google, with the result after a `#`.
const AFTER_GOOGLE: &str = "/profile";
/// As long as a name in the game may be.
const MAX_USERNAME: usize = 20;
/// Names that would pass for the site itself. Those of the bots are reserved too.
const RESERVED: [&str; 6] = ["admin", "administrator", "moderator", "support", "topo", "playtopo"];

/// Someone who is logged in, as they play.
pub struct AccountPlayer {
    pub player_id: PlayerId,
    /// `None` until someone who came with Google picks a username.
    pub name: Option<String>,
    /// What identifies this login.
    pub login: String,
}

/// Accounts, for the server. Clones share everything.
#[derive(Clone)]
pub struct AccountService {
    pub(super) accounts: Accounts,
    pub(super) routes: AuthRoutes,
    pub(super) cookie: SessionConfig,
    pub(super) passwords: Arc<Semaphore>,
    pub(super) store: AccountStore,
    pub(super) leaderboard: LastLeaderboard,
    /// Whether the tables are there and up to date.
    ready: Arc<AtomicBool>,
}

impl AccountService {
    /// `None` without `DATABASE_URL`, or if it is wrong: a mistake in it must not stop the games.
    pub fn from_env(allowed_origins: &AllowedOrigins, players: Arc<Mutex<SessionStore>>) -> Option<Self> {
        let Ok(url) = std::env::var("DATABASE_URL") else {
            log::warn!("No DATABASE_URL: there are no accounts, everyone is a guest");
            return None;
        };
        match AccountStore::open(&url) {
            Ok(store) => Some(Self::new(store, allowed_origins, players, Extras::from_env())),
            Err(error) => {
                log::error!("there are no accounts, DATABASE_URL is wrong: {error}");
                None
            }
        }
    }

    /// `players` are the sessions to play with, which end together with the logins.
    pub fn new(
        store: AccountStore,
        allowed_origins: &AllowedOrigins,
        players: Arc<Mutex<SessionStore>>,
        extras: Extras,
    ) -> Self {
        let config = AccountsConfig {
            max_username_length: MAX_USERNAME,
            reserved_usernames: RESERVED.into_iter().chain(BotChoice::ALL.map(BotChoice::name)).collect(),
            // This is a card game, not a bank.
            login_emails: false,
            ..Default::default()
        };
        let mut accounts = Accounts::with_config(store.clone(), Logins::new(store.clone(), players), config);
        if let Some(mailer) = extras.mailer {
            accounts = accounts.with_email(store.clone(), mailer);
        }
        if let Some(google) = extras.google {
            let with_google = accounts.clone().with_providers(store.clone(), vec![google]);
            match with_google {
                Ok(with_google) => accounts = with_google,
                Err(error) => log::error!("logins with Google are off, a setting is wrong: {error}"),
            }
        }
        // Browsers only send a secure cookie over HTTPS, which `cargo run` doesn't have.
        let cookie =
            SessionConfig { cookie_name: LOGIN_COOKIE.into(), secure: !cfg!(debug_assertions), ..Default::default() };
        let routes = AuthRoutes::cookies(accounts.clone(), cookie.clone())
            .allowed_origins(allowed_origins.iter())
            .after_provider(AFTER_GOOGLE)
            // The address comes from us, see `http::guard`.
            .behind_proxy();
        Self {
            accounts,
            routes,
            cookie,
            passwords: Arc::new(Semaphore::new(PASSWORDS_AT_ONCE)),
            store,
            leaderboard: LastLeaderboard::default(),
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

    /// Who a login cookie belongs to. `None` too if the database doesn't answer: then they can
    /// at least play as a guest.
    pub async fn player(&self, cookie: &str) -> Option<AccountPlayer> {
        if !self.is_ready() {
            return None;
        }
        let user = match self.accounts.session_user(cookie).await {
            Ok(user) => user?,
            Err(error) => {
                log::error!("could not look up a login, they play as a guest: {error}");
                return None;
            }
        };
        let player_id = PlayerId(Uuid::parse_str(&user.id).ok()?);
        let chosen = self.store.display_name(player_id).await.unwrap_or_else(|error| {
            log::error!("could not look up a name, using the username: {error}");
            None
        });
        Some(AccountPlayer { player_id, name: chosen.or(user.username), login: user.session_id? })
    }

    /// Starts saving the games that come out of `finished`.
    pub fn save_games(&self, finished: mpsc::Receiver<FinishedGame>) -> GameSaver {
        GameSaver::start(self.store.clone(), finished)
    }

    /// Remembers the name an account plays under.
    pub async fn save_name(&self, player_id: PlayerId, name: &str) -> Result<(), sqlx::Error> {
        self.store.set_display_name(player_id, name).await
    }

    pub fn is_ready(&self) -> bool {
        self.ready.load(Ordering::Acquire)
    }
}
