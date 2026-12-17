use std::collections::HashMap;

use rand::RngExt;
use uuid::Uuid;

use crate::core::player::PlayerId;

/// Guest sessions: a secret token, known only to its owner, mapped to the
/// public `PlayerId` that the other players see.
///
/// Kept in memory, so a restart forgets them, as it forgets the rooms.
/// Sessions never expire yet; that comes with the room TTLs.
#[derive(Default)]
pub struct SessionStore {
    players: HashMap<String, PlayerId>,
}

impl SessionStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Starts a session for a new guest and returns its token and player id.
    pub fn create(&mut self) -> (String, PlayerId) {
        let token = new_token();
        let player_id = PlayerId(Uuid::new_v4());
        self.players.insert(token.clone(), player_id);
        (token, player_id)
    }

    /// The player a token belongs to, if the token is known.
    pub fn resolve(&self, token: &str) -> Option<PlayerId> {
        self.players.get(token).copied()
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
        let (token, player_id) = store.create();
        assert_eq!(store.resolve(&token), Some(player_id));
    }

    #[test]
    fn an_unknown_token_resolves_to_nobody() {
        let store = SessionStore::new();
        assert_eq!(store.resolve("not-a-token"), None);
    }

    #[test]
    fn each_session_gets_its_own_token_and_player() {
        let mut store = SessionStore::new();
        let (token_a, player_a) = store.create();
        let (token_b, player_b) = store.create();
        assert_ne!(token_a, token_b);
        assert_ne!(player_a, player_b);
        assert_eq!(token_a.len(), 64);
    }
}
