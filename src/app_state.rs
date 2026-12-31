use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use actix_web::HttpRequest;
use tokio::sync::mpsc;

use crate::core::game_id::GameId;
use crate::core::player::PlayerId;
use crate::infrastructure::accounts::service::AccountService;
use crate::infrastructure::limits::allowed_origins::AllowedOrigins;
use crate::infrastructure::limits::rate_limit::{
    CONNECT_BURST, CONNECTS_PER_SECOND, KeyedLimiter, ProxySecret, SESSION_BURST, SESSIONS_PER_SECOND,
    WRONG_CODE_BURST, WRONG_CODES_PER_SECOND, client_ip,
};
use crate::infrastructure::room::handle::RoomHandle;
use crate::infrastructure::room::registry::RoomRegistry;
use crate::infrastructure::room::thinkers::Thinkers;
use crate::infrastructure::stores::invite_code_store::InviteCodeStore;
use crate::infrastructure::stores::session_store::SessionStore;
use crate::infrastructure::ws::open_sockets::OpenSockets;
use crate::utils::invite_code::InviteCode;

pub struct AppState {
    pub started_at: Instant,
    pub rooms: RoomRegistry,
    pub room_shutdown_tx: mpsc::UnboundedSender<GameId>,
    pub invite_codes: Arc<Mutex<InviteCodeStore>>,
    pub sessions: Arc<Mutex<SessionStore>>,
    pub allowed_origins: AllowedOrigins,
    /// Limits how many sessions each IP creates.
    pub session_limiter: Arc<Mutex<KeyedLimiter<IpAddr>>>,
    /// Limits how many wrong invite codes each IP tries.
    pub code_limiter: Arc<Mutex<KeyedLimiter<IpAddr>>>,
    /// Limits how often each player opens a WebSocket.
    pub connect_limiter: Arc<Mutex<KeyedLimiter<PlayerId>>>,
    /// Limits how many WebSockets each IP has open.
    pub open_sockets: OpenSockets,
    /// Limits how many bots think at once, in all rooms together.
    pub thinkers: Thinkers,
    /// Proves that a request comes through the site's proxy, which then says who the player is.
    pub proxy_secret: Option<ProxySecret>,
    /// `None` without a database: then everyone is a guest.
    pub accounts: Option<AccountService>,
}

/// This IP tried too many wrong invite codes.
#[derive(Debug, PartialEq, Eq)]
pub struct TooManyWrongCodes;

impl AppState {
    /// The state of a server that just started, set up from the environment variables.
    /// Rooms send their id to `room_shutdown_tx` when they shut down.
    pub fn from_env(room_shutdown_tx: mpsc::UnboundedSender<GameId>) -> Self {
        let allowed_origins = AllowedOrigins::from_env();
        let sessions = Arc::new(Mutex::new(SessionStore::new()));
        Self {
            accounts: AccountService::from_env(&allowed_origins, sessions.clone()),
            started_at: Instant::now(),
            rooms: Default::default(),
            room_shutdown_tx,
            invite_codes: Arc::new(Mutex::new(InviteCodeStore::new())),
            sessions,
            allowed_origins,
            session_limiter: Arc::new(Mutex::new(KeyedLimiter::new(SESSIONS_PER_SECOND, SESSION_BURST))),
            code_limiter: Arc::new(Mutex::new(KeyedLimiter::new(WRONG_CODES_PER_SECOND, WRONG_CODE_BURST))),
            connect_limiter: Arc::new(Mutex::new(KeyedLimiter::new(CONNECTS_PER_SECOND, CONNECT_BURST))),
            open_sockets: OpenSockets::default(),
            thinkers: Thinkers::default(),
            proxy_secret: ProxySecret::from_env(),
        }
    }

    /// The caller's IP, for the limits per IP.
    pub fn client_ip(&self, req: &HttpRequest) -> Option<IpAddr> {
        client_ip(req, self.proxy_secret.as_ref())
    }

    /// Whether this caller's IP may create one more session right now.
    pub fn may_create_session(&self, req: &HttpRequest) -> bool {
        let Some(ip) = self.client_ip(req) else { return true };
        self.session_limiter.lock().unwrap().allow(ip, Instant::now())
    }

    /// The open room behind an invite code, as a person typed it. Wrong codes count
    /// against the caller's IP; once it has none left, every lookup is refused, right
    /// or wrong, so a guesser can't tell them apart.
    pub fn room_by_code(&self, req: &HttpRequest, code: &str) -> Result<Option<Arc<RoomHandle>>, TooManyWrongCodes> {
        let (ip, now) = (self.client_ip(req), Instant::now());
        if ip.is_some_and(|ip| !self.code_limiter.lock().unwrap().has_left(&ip, now)) {
            return Err(TooManyWrongCodes);
        }
        let game_id = self.invite_codes.lock().unwrap().resolve(&InviteCode::from_input(code)).cloned();
        let room = game_id.and_then(|game_id| self.rooms.lock().unwrap().get(&game_id).cloned());
        if let (None, Some(ip)) = (&room, ip) {
            self.code_limiter.lock().unwrap().allow(ip, now);
        }
        Ok(room)
    }

    /// The player whose session token is in the `Authorization: Bearer` header.
    pub fn session_player(&self, req: &HttpRequest) -> Option<PlayerId> {
        self.sessions.lock().unwrap().resolve(bearer_token(req)?, Instant::now())
    }

    #[cfg(test)]
    pub fn for_tests(session_limiter: KeyedLimiter<IpAddr>) -> Self {
        let (room_shutdown_tx, _) = mpsc::unbounded_channel();
        Self {
            started_at: Instant::now(),
            rooms: Arc::new(Mutex::new(std::collections::HashMap::new())),
            room_shutdown_tx,
            invite_codes: Arc::new(Mutex::new(InviteCodeStore::new())),
            sessions: Arc::new(Mutex::new(SessionStore::new())),
            allowed_origins: AllowedOrigins::from_env(),
            session_limiter: Arc::new(Mutex::new(session_limiter)),
            code_limiter: Arc::new(Mutex::new(KeyedLimiter::new(WRONG_CODES_PER_SECOND, WRONG_CODE_BURST))),
            connect_limiter: Arc::new(Mutex::new(KeyedLimiter::new(CONNECTS_PER_SECOND, CONNECT_BURST))),
            open_sockets: OpenSockets::default(),
            thinkers: Thinkers::default(),
            proxy_secret: None,
            accounts: None,
        }
    }
}

/// The session token in `Authorization: Bearer …`.
pub fn bearer_token(req: &HttpRequest) -> Option<&str> {
    req.headers().get(actix_web::http::header::AUTHORIZATION)?.to_str().ok()?.strip_prefix("Bearer ")
}
