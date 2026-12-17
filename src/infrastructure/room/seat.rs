use tokio::sync::mpsc;
use crate::{core::player::PlayerId, infrastructure::message::ServerMsg};

/// Identifies one WebSocket connection. A new socket for the same player gets a new id,
/// so events from an old socket (like its disconnect) can be recognised and ignored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConnId(pub u64);

/// What a room answers when a player asks to connect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JoinStatus {
    New,
    Returning,
    /// Both seats are taken, but the room lets this visitor watch.
    Spectator,
    Full,
}

/// Events a socket may have waiting to be sent. A client that falls this far behind
/// is disconnected (and can reconnect for a fresh snapshot) instead of piling up memory.
pub const OUTBOX: usize = 64;

/// One open WebSocket.
#[derive(Debug)]
pub struct Conn {
    pub id: ConnId,
    pub tx: mpsc::Sender<ServerMsg>,
}

/// A player sitting in one of the room's two seats. The seat's position is the player's `PlayerIdx`.
#[derive(Debug)]
pub struct Seat {
    pub player_id: PlayerId,
    pub username: String,
    /// `None` while the player is disconnected.
    pub conn: Option<Conn>,
    pub ready: bool,
}

/// Someone watching without a seat.
#[derive(Debug)]
pub struct Watcher {
    pub name: String,
    pub conn: Conn,
}
