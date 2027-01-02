//! A fast copy of the rules in `core::game`, for playing millions of games.
//!
//! Cards are only their value, 1 (Ace) to 13 (King): suits and deck colours never change what
//! a card can do. The rules therefore exist twice; `tests/engine.rs` plays the same games on
//! both and fails if they ever differ.

mod dealer;
mod game;
mod legal;
mod scale;

pub use crate::core::game::state::Passed;
pub use game::{Board, Game, IllegalAction, Rules, Step};
pub use scale::Scale;

/// A card's value, 1 (Ace) to 13 (King).
pub type Value = u8;

/// A card nobody knows yet, in a game made from what one player can see: see
/// [`Game::from_view`]. Real games never hold one.
pub const UNKNOWN: Value = 0;
pub const ACE: Value = 1;
pub const KING: Value = 13;
/// How many cards of each value there are: two decks of four suits.
pub const COPIES: u8 = 8;
pub const SCALES: usize = 8;
pub const SIDE_STACKS: usize = 4;
