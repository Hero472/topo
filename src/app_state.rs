use std::net::IpAddr;
use std::sync::{Arc, Mutex};

use tokio::sync::mpsc;

use crate::core::game_id::GameId;
use crate::infrastructure::invite_code_store::InviteCodeStore;
use crate::infrastructure::room::room_registry::RoomRegistry;
use crate::infrastructure::session_store::SessionStore;
use crate::infrastructure::allowed_origins::AllowedOrigins;
use crate::infrastructure::rate_limit::{KeyedLimiter, client_ip};

pub struct AppState {
    pub rooms: RoomRegistry,
    pub room_shutdown_tx: mpsc::UnboundedSender<GameId>,
    pub invite_codes: Arc<Mutex<InviteCodeStore>>,
    pub sessions: Arc<Mutex<SessionStore>>,
    pub allowed_origins: AllowedOrigins,
    /// Limits how many sessions and games each IP creates.
    pub create_limiter: Arc<Mutex<KeyedLimiter<IpAddr>>>,
}

impl AppState {
    /// Whether this caller may create one more session or game right now.
    pub fn may_create(&self, req: &actix_web::HttpRequest) -> bool {
        let Some(ip) = client_ip(req) else { return true };
        self.create_limiter.lock().unwrap().allow(ip, std::time::Instant::now())
    }
}