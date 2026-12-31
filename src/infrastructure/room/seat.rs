use crate::{
    core::player::PlayerId,
    infrastructure::{protocol::message::ServerMsg, room::bot::BotChoice},
};
use tokio::sync::mpsc;

/// Identifies one WebSocket connection. A new socket for the same player gets a new id,
/// so events from an old socket (like its disconnect) can be recognised and ignored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConnId(pub u64);

/// How a player would join the room: in a free seat, back in their own, as a spectator, or not at all.
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum JoinStatus {
    New,
    /// The room is private and the caller has no valid link: they ask the host to let them in.
    Knock,
    /// The room is private, nobody is seated to let the caller in, and they have no valid link.
    NoHost,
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
    /// Set when a bot sits here. A bot is always connected and ready, has no socket, and
    /// can't be removed: changing the room's `bot` setting swaps it.
    pub bot: Option<BotChoice>,
}

/// Someone watching without a seat.
#[derive(Debug)]
pub struct Watcher {
    pub name: String,
    pub conn: Conn,
}
