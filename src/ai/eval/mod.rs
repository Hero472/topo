//! How good a position is, for bots that look ahead, such as [`crate::ai::bots::SearchBot`].

mod formula;

pub use formula::{FEATURES, Formula, features};

use super::BotView;
use super::sim::{KING, SCALES, Scale, Value};

/// Gives a position a score: the higher, the better for the player whose view it is. Only
/// comparisons between scores matter, not their size.
///
/// The position can be from a game a bot made up with [`crate::ai::sim::Game::from_view`], so
/// the player's hand can hold [`crate::ai::sim::UNKNOWN`] cards, and a personal pile can have
/// cards left but no known top.
pub trait Evaluator {
    fn score(&self, view: &BotView) -> f32;
}

/// How many cards have to go on the scales before `card` can: 0 if one takes it now, and
/// [`NEVER`] if no scale can ever lead to it, such as when every scale has gone past it.
pub fn steps_to(scales: &[Scale; SCALES], card: Value) -> u8 {
    if card == KING {
        return if scales.iter().any(|scale| scale.accepts(KING)) { 0 } else { 1 };
    }
    scales.iter()
        .filter(|scale| scale.next_value() <= card)
        .map(|scale| card - scale.next_value())
        .min()
        .unwrap_or(NEVER)
}

/// What [`steps_to`] gives for a card no scale can lead to.
pub const NEVER: u8 = 12;
