use std::collections::HashMap;
use std::time::{Duration, Instant};

use rand::RngExt;
use uuid::Uuid;

use crate::core::player::PlayerId;
use crate::infrastructure::rate_limit::TokenBucket;
use crate::utils::invite_code::random_string;

/// Shortest and longest player name, in characters.
const NAME_CHARS: std::ops::RangeInclusive<usize> = 2..=20;
/// Renames a session may make at once, then one every 5 minutes: enough to fix a typo,
/// too few to flicker a name in front of others.
const RENAME_BURST: f64 = 3.0;
const RENAMES_PER_SECOND: f64 = 1.0 / 300.0;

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
    /// What the other players see. Every room takes it from here.
    name: String,
    last_used: Instant,
    renames: TokenBucket,
}

/// Why a rename was refused.
#[derive(Debug, PartialEq, Eq)]
pub enum RenameRefused {
    UnknownSession,
    TooFast,
}

/// A name for a guest who has not chosen one, like `guest-k3m9p`.
pub fn guest_name() -> String {
    format!("guest-{}", random_string(5))
}

/// Others will read the name, so it is cleaned the way chat lines are.
pub fn clean_player_name(raw: &str) -> Result<String, &'static str> {
    let name: String = raw.trim().chars().filter(|c| !c.is_control()).collect();
    if !NAME_CHARS.contains(&name.chars().count()) {
        return Err("name must be 2 to 20 characters");
    }
    Ok(name)
}

/// A session unused for this long is forgotten; its owner gets a new one.
pub const SESSION_IDLE_TTL: Duration = Duration::from_secs(24 * 60 * 60);

impl SessionStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Starts a session for a new guest and returns its token and player id.
    pub fn create(&mut self, now: Instant, name: String) -> (String, PlayerId) {
        let token = new_token();
        let player_id = PlayerId(Uuid::new_v4());
        let renames = TokenBucket::new(RENAMES_PER_SECOND, RENAME_BURST, now);
        self.sessions.insert(token.clone(), Session { player_id, name, last_used: now, renames });
        (token, player_id)
    }

    /// The player a token belongs to, if the token is known. Counts as a use.
    pub fn resolve(&mut self, token: &str, now: Instant) -> Option<PlayerId> {
        self.guest(token, now).map(|(player_id, _)| player_id)
    }

    /// The player and name a token belongs to. Counts as a use.
    pub fn guest(&mut self, token: &str, now: Instant) -> Option<(PlayerId, String)> {
        let session = self.sessions.get_mut(token)?;
        session.last_used = now;
        Some((session.player_id, session.name.clone()))
    }

    /// Gives the session a new, already cleaned, name.
    pub fn rename(&mut self, token: &str, name: String, now: Instant) -> Result<PlayerId, RenameRefused> {
        let session = self.sessions.get_mut(token).ok_or(RenameRefused::UnknownSession)?;
        session.last_used = now;
        if !session.renames.try_take(now) {
            return Err(RenameRefused::TooFast);
        }
        session.name = name;
        Ok(session.player_id)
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
        let (token, player_id) = store.create(Instant::now(), guest_name());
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
        let (token_a, player_a) = store.create(Instant::now(), guest_name());
        let (token_b, player_b) = store.create(Instant::now(), guest_name());
        assert_ne!(token_a, token_b);
        assert_ne!(player_a, player_b);
        assert_eq!(token_a.len(), 64);
    }

    #[test]
    fn only_idle_sessions_are_pruned() {
        let start = Instant::now();
        let mut store = SessionStore::new();
        let (idle, _) = store.create(start, guest_name());
        let (used, player) = store.create(start, guest_name());
        let hour = Duration::from_secs(3600);
        store.resolve(&used, start + 12 * hour);

        store.prune(start + 25 * hour);

        assert_eq!(store.resolve(&idle, start + 25 * hour), None);
        assert_eq!(store.resolve(&used, start + 25 * hour), Some(player));
    }

    #[test]
    fn guests_get_a_name_and_may_rename_a_few_times() {
        let now = Instant::now();
        let mut store = SessionStore::new();
        let (token, player) = store.create(now, guest_name());
        let (_, name) = store.guest(&token, now).unwrap();
        assert!(name.starts_with("guest-") && name.len() == 11, "{name}");

        for n in 0..3 {
            assert_eq!(store.rename(&token, format!("Pedro {n}"), now), Ok(player));
        }
        assert_eq!(store.rename(&token, "Spam".into(), now), Err(RenameRefused::TooFast));
        assert_eq!(store.guest(&token, now).unwrap().1, "Pedro 2");
        assert_eq!(store.rename(&token, "Pedro".into(), now + Duration::from_secs(300)), Ok(player), "one more after 5 minutes");
    }

    #[test]
    fn player_names_are_cleaned_and_limited() {
        assert_eq!(clean_player_name("  Pe\u{7}dro "), Ok("Pedro".into()));
        assert!(clean_player_name(" a ").is_err());
        assert!(clean_player_name(&"x".repeat(21)).is_err());
    }
}
