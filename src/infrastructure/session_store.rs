use std::collections::HashMap;
use std::time::{Duration, Instant};

use rand::RngExt;
use uuid::Uuid;

use crate::core::player::PlayerId;

/// Guest sessions: a secret token, known only to its owner, mapped to the
/// public `PlayerId` that the other players see.
///
/// Kept in memory, so a restart forgets them, as it forgets the rooms.
#[derive(Default)]
pub struct SessionStore {
    sessions: HashMap<String, Session>,
}

struct Session {
    player_id: PlayerId,
    last_used: Instant,
}

/// A session unused for this long is forgotten; its owner gets a new one.
pub const SESSION_IDLE_TTL: Duration = Duration::from_secs(24 * 60 * 60);

impl SessionStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Starts a session for a new guest and returns its token and player id.
    pub fn create(&mut self, now: Instant) -> (String, PlayerId) {
        let token = new_token();
        let player_id = PlayerId(Uuid::new_v4());
        self.sessions.insert(token.clone(), Session { player_id, last_used: now });
        (token, player_id)
    }

    /// The player a token belongs to, if the token is known. Counts as a use.
    pub fn resolve(&mut self, token: &str, now: Instant) -> Option<PlayerId> {
        let session = self.sessions.get_mut(token)?;
        session.last_used = now;
        Some(session.player_id)
    }

    pub fn len(&self) -> usize {
        self.sessions.len()
    }

    /// Forgets the sessions unused for `SESSION_IDLE_TTL`.
    pub fn prune(&mut self, now: Instant) {
        self.sessions.retain(|_, s| now.duration_since(s.last_used) < SESSION_IDLE_TTL);
    }
}

/// 32 random bytes from a cryptographic RNG, as 64 hex characters.
fn new_token() -> String {
    let bytes: [u8; 32] = rand::rng().random();
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_token_resolves_to_its_player() {
        let mut store = SessionStore::new();
        let (token, player_id) = store.create(Instant::now());
        assert_eq!(store.resolve(&token, Instant::now()), Some(player_id));
    }

    #[test]
    fn an_unknown_token_resolves_to_nobody() {
        let mut store = SessionStore::new();
        assert_eq!(store.resolve("not-a-token", Instant::now()), None);
    }

    #[test]
    fn each_session_gets_its_own_token_and_player() {
        let mut store = SessionStore::new();
        let (token_a, player_a) = store.create(Instant::now());
        let (token_b, player_b) = store.create(Instant::now());
        assert_ne!(token_a, token_b);
        assert_ne!(player_a, player_b);
        assert_eq!(token_a.len(), 64);
    }

    #[test]
    fn only_idle_sessions_are_pruned() {
        let start = Instant::now();
        let mut store = SessionStore::new();
        let (idle, _) = store.create(start);
        let (used, player) = store.create(start);
        let hour = Duration::from_secs(3600);
        store.resolve(&used, start + 12 * hour);

        store.prune(start + 25 * hour);

        assert_eq!(store.resolve(&idle, start + 25 * hour), None);
        assert_eq!(store.resolve(&used, start + 25 * hour), Some(player));
    }
}
