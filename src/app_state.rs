use std::sync::{Arc, Mutex};

use tokio::sync::mpsc;

use crate::core::game_id::GameId;
use crate::infrastructure::invite_code_store::InviteCodeStore;
use crate::infrastructure::room::room_registry::RoomRegistry;
use crate::infrastructure::session_store::SessionStore;
use crate::infrastructure::allowed_origins::AllowedOrigins;

pub struct AppState {
    pub rooms: RoomRegistry,
    pub room_shutdown_tx: mpsc::UnboundedSender<GameId>,
    pub invite_codes: Arc<Mutex<InviteCodeStore>>,
    pub sessions: Arc<Mutex<SessionStore>>,
    pub allowed_origins: AllowedOrigins,
}