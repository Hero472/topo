//! The record of a game: everything needed to play it again, in very few bytes.
//!
//! The seed decides every card, so the cards are not recorded: only who started, each move and
//! each turn lost to the clock. Draws and skipped turns are not either, the rules imply them.

mod bytes;
mod replay;
#[cfg(test)]
mod tests;
mod text;

pub use bytes::ReadError;
pub use replay::ReplayError;
pub use text::TextError;

use std::time::Duration;

use crate::core::{
    game::{
        actions::{Action, MoveSuccess, TurnPhase, move_result::MoveResult},
        state::{GameState, state_types::Seed},
    },
    game_index::{HandIdx, ScaleIdx, StackIdx},
    player::PlayerIdx,
};

/// The deal of every recorded game. Another deal needs another version of the format.
const PERSONAL_CARDS: usize = 13;
const HAND_CARDS: usize = 5;

/// A game as it was played, or so far. Kept next to the [`GameState`], never inside it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameRecord {
    seed: u64,
    starter: PlayerIdx,
    entries: Vec<Entry>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Entry {
    /// A card went from one place to another.
    Move {
        from: From,
        to: To,
        /// How long the turn took, if this move ended it.
        seconds: Option<u8>,
    },
    /// The player ran out of time, before or after drawing.
    Timeout { drawn: bool, seconds: u8 },
    /// The player drew and has not done anything else. Only ever the last entry: a move or a
    /// timeout after it already says that they drew.
    Drew,
}

impl Entry {
    fn ends_turn(&self) -> bool {
        matches!(self, Entry::Move { seconds: Some(_), .. } | Entry::Timeout { .. })
    }
}

/// Where a card was. Hand and side stack are of the player whose turn it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum From {
    Hand(HandIdx),
    Personal,
    Side(StackIdx),
}

/// Where a card went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum To {
    /// The scale it landed on, also for an Ace that opened it.
    Scale(ScaleIdx),
    Side(StackIdx),
}

impl GameRecord {
    /// Starts the record of a game nobody has played in yet. `None` if the game was not dealt
    /// like the ones this format knows.
    pub fn start(game: &GameState) -> Option<Self> {
        let known = game.hand_count() == HAND_CARDS
            && game.players().iter().all(|board| board.personal.len() == PERSONAL_CARDS);
        known.then(|| Self { seed: game.seed().as_u64(), starter: game.current_turn(), entries: vec![] })
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// Adds an action the game accepted. `turn_time` is how long the turn has lasted.
    pub fn played(&mut self, action: &Action, result: &MoveResult, turn_time: Duration) {
        let (from, side) = match *action {
            Action::Draw => return self.entries.push(Entry::Drew),
            Action::OpenScale { hand_idx } | Action::PlayHand { hand_idx, .. } => (From::Hand(hand_idx), None),
            Action::PlayPersonal { .. } => (From::Personal, None),
            Action::PlaySide { stack_idx, .. } => (From::Side(stack_idx), None),
            Action::MoveToSide { hand_idx, stack_idx } => (From::Hand(hand_idx), Some(stack_idx)),
            Action::MovePersonalToSide { stack_idx } => (From::Personal, Some(stack_idx)),
        };
        let to = match (side, &result.success) {
            (Some(stack), _) => To::Side(stack),
            (None, MoveSuccess::ScalePlaced { scale_id, .. } | MoveSuccess::ScaleOpened { scale_id, .. }) => {
                To::Scale(*scale_id)
            }
            (None, other) => unreachable!("a card played on a scale gave {other:?}"),
        };
        let seconds = result.success.turn_ended().then(|| whole_seconds(turn_time));
        self.add(Entry::Move { from, to, seconds });
    }

    /// Adds a turn lost to the clock. Call it before `game` moves on to the next turn.
    pub fn timed_out(&mut self, game: &GameState, turn_time: Duration) {
        let drawn = game.turn_phase() == TurnPhase::Play;
        self.add(Entry::Timeout { drawn, seconds: whole_seconds(turn_time) });
    }

    fn add(&mut self, entry: Entry) {
        self.entries.pop_if(|last| *last == Entry::Drew);
        self.entries.push(entry);
    }

    fn seed(&self) -> Seed {
        Seed(self.seed)
    }
}

/// 255 means 255 or more.
fn whole_seconds(time: Duration) -> u8 {
    u8::try_from(time.as_secs()).unwrap_or(u8::MAX)
}
