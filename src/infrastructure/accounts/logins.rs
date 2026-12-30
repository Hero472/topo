use std::sync::{Arc, Mutex, PoisonError};
use std::time::SystemTime;

use smith_auth::{Session, SessionStore, StoreError, async_trait};
use uuid::Uuid;

use super::AccountStore;
use crate::core::player::PlayerId;
use crate::infrastructure::stores::session_store::SessionStore as PlayerSessions;

/// The logins in the database. Ending one also ends what it started in memory: otherwise a
/// player could go on as an account after logging out of it.
///
/// `smith-auth` ends logins here whatever the reason: logging out, a new password, a block or
/// a deleted account.
pub struct Logins {
    store: AccountStore,
    players: Arc<Mutex<PlayerSessions>>,
}

impl Logins {
    pub fn new(store: AccountStore, players: Arc<Mutex<PlayerSessions>>) -> Self {
        Self { store, players }
    }

    fn forget(&self, forget: impl FnOnce(&mut PlayerSessions)) {
        forget(&mut self.players.lock().unwrap_or_else(PoisonError::into_inner));
    }
}

#[async_trait]
impl SessionStore for Logins {
    async fn create(&self, session: Session) -> Result<(), StoreError> {
        SessionStore::create(&self.store, session).await
    }

    async fn find(&self, id: &str) -> Result<Option<Session>, StoreError> {
        self.store.find(id).await
    }

    async fn rotate(&self, id: &str, from: &str, to: &str, expires_at: SystemTime) -> Result<bool, StoreError> {
        self.store.rotate(id, from, to, expires_at).await
    }

    async fn extend(&self, id: &str, expires_at: SystemTime) -> Result<bool, StoreError> {
        self.store.extend(id, expires_at).await
    }

    async fn delete(&self, id: &str) -> Result<(), StoreError> {
        let deleted = SessionStore::delete(&self.store, id).await;
        self.forget(|players| players.forget_login(id));
        deleted
    }

    async fn delete_for_user(&self, user_id: &str) -> Result<(), StoreError> {
        let deleted = SessionStore::delete_for_user(&self.store, user_id).await;
        if let Ok(id) = Uuid::parse_str(user_id) {
            self.forget(|players| players.forget_account(PlayerId(id)));
        }
        deleted
    }
}
