//! How a game ended: shown when it ends, and to anyone who connects afterwards.

use serde::Serialize;

use crate::core::player::PlayerIdx;
use crate::infrastructure::protocol::views::GameView;

#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct GameResult {
    /// The winning seat; `None` for a draw.
    pub winner: Option<PlayerIdx>,
    pub reason: EndReason,
    /// Turns played, the last one included.
    pub turns: u32,
    pub duration_ms: u64,
    /// Indexed by seat.
    pub players: [PlayerStats; 2],
    /// The board as the game ended, every hand face up.
    pub board: GameView,
}

/// Why the game ended. A code, so the client can word it in any language.
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum EndReason {
    /// The winner emptied their hand and personal pile.
    Cleared,
    /// The loser left the game.
    OpponentLeft,
    /// The loser's connection dropped and they did not come back in time.
    OpponentGone,
    /// The loser let 3 of their turns in a row run out.
    MissedTurns,
    /// Neither player could do anything: a draw.
    NoMovesLeft,
}

impl EndReason {
    /// Its code, as clients and the database know it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Cleared => "cleared",
            Self::OpponentLeft => "opponent_left",
            Self::OpponentGone => "opponent_gone",
            Self::MissedTurns => "missed_turns",
            Self::NoMovesLeft => "no_moves_left",
        }
    }
}

#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
pub struct PlayerStats {
    /// Cards the player put on scales.
    pub cards_played: u32,
    /// Cards still in their hand and personal pile.
    pub cards_left: usize,
}

/// Games won by each seat, and draws, while the same two players keep playing.
/// Starts over when someone new sits down.
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[derive(Debug, Clone, Copy, Default, Serialize, PartialEq, Eq)]
pub struct Score {
    pub wins: [u32; 2],
    pub draws: u32,
}
