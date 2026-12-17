use serde::Serialize;

/// Why a request was refused. Sent in a reply's `error.code`.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    NotYourTurn,
    InvalidMove,
    CardNotFound,
    NotAPlayer,
    GameOver,
    /// The request does not fit the room's current phase, like "ready" during a game.
    WrongPhase,
    /// The message could not be read.
    BadMessage,
    /// The room is gone; the socket is about to close.
    RoomClosed,
}
