use crate::ai::BotView;
use crate::ai::sim::{UNKNOWN, Value};

use super::{Evaluator, NEVER, steps_to};

/// How many things [`features`] counts.
pub const FEATURES: usize = 7;

/// A score that adds up a few things anyone can count, each times a weight.
///
/// The default weights are guesses. Learning better ones from games comes later.
#[derive(Debug, Clone, PartialEq)]
pub struct Formula {
    /// One for each of [`features`], in the same order.
    pub weights: [f32; FEATURES],
}

impl Default for Formula {
    fn default() -> Self {
        Self { weights: [-8.0, -1.0, -0.5, -0.5, -0.25, 8.0, -2.0] }
    }
}

impl Evaluator for Formula {
    fn score(&self, view: &BotView) -> f32 {
        features(view).iter().zip(self.weights).map(|(feature, weight)| feature * weight).sum()
    }
}

/// What [`Formula`] counts, from the point of view of the view's player:
/// 0. cards left in my personal pile, which has to be emptied to win
/// 1. cards in my hand, which has to be emptied too
/// 2. cards buried under the tops of my side stacks
/// 3. cards that have to go on the scales before my pile's top card can
/// 4. the same for each card in my hand, on average
/// 5. cards left in the opponent's personal pile
/// 6. the opponent's top cards a scale takes now, their pile's and side stacks'
pub fn features(view: &BotView) -> [f32; FEATURES] {
    let steps = |card: Value| f32::from(steps_to(view.scales, card));
    // As far as an average card is, when the top is hidden
    let pile_top = match view.me.personal_top {
        Some(card) => steps(card),
        None if view.me.personal_left > 0 => f32::from(NEVER) / 2.0,
        None => 0.0,
    };
    let known: Vec<f32> = view.hand.iter().filter(|card| **card != UNKNOWN).map(|card| steps(*card)).collect();
    let hand = if known.is_empty() { 0.0 } else { known.iter().sum::<f32>() / known.len() as f32 };
    let opponent_tops = view.opponent.personal_top.iter()
        .chain(view.opponent.side.iter().filter_map(|stack| stack.last()))
        .filter(|card| steps_to(view.scales, **card) == 0)
        .count();
    [
        view.me.personal_left as f32,
        view.hand.len() as f32,
        view.me.side.iter().map(|stack| stack.len().saturating_sub(1)).sum::<usize>() as f32,
        pile_top,
        hand,
        view.opponent.personal_left as f32,
        opponent_tops as f32,
    ]
}
