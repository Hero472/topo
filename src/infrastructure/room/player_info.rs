use tokio::sync::mpsc;
use crate::{core::player::{PlayerId, PlayerIdx}, infrastructure::message::GameMessage};

/// Identifies one WebSocket connection. A new socket for the same player gets a new id,
/// so events from an old socket (like its disconnect) can be recognised and ignored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConnId(pub u64);

/// What a room answers when a player asks to connect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JoinStatus {
    New,
    Returning,
    Full,
}

#[derive(Debug)]
pub struct PlayerInfo {
    pub username: String,
    pub tx: mpsc::UnboundedSender<GameMessage>,
    pub conn_id: ConnId,
    pub player_id: PlayerId,
    pub player_idx: PlayerIdx,
    pub connected: bool,
    pub is_ready: bool
}