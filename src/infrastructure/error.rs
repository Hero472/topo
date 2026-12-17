use serde::Serialize;

/// Why a request was refused. Sent in a reply's `error.code`.
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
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
    /// There is no free seat to take.
    NoFreeSeat,
    /// Only spectators can ask for a seat.
    AlreadySeated,
    /// No such seat request is waiting.
    NoSeatRequest,
    /// Too many chat lines or reactions; wait a moment.
    TooFast,
    /// The room has chat turned off.
    ChatDisabled,
    /// Only the host can do this.
    NotHost,
    /// The settings break a limit; the message says which.
    InvalidSettings,
    /// The message could not be read.
    BadMessage,
    /// The room is gone; the socket is about to close.
    RoomClosed,
}
