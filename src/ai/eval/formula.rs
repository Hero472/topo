use crate::ai::BotView;
use crate::ai::sim::{ACE, KING, SIDE_STACKS, UNKNOWN, Value};

use super::{Evaluator, NEVER, steps_to};

/// How many things [`features`] counts.
pub const FEATURES: usize = 15;

/// Changes whenever [`features`] counts something else, so a saved [`Formula`] from before is
/// refused instead of misread.
pub const FEATURES_VERSION: u16 = 1;

/// A win chance from a few things anyone can count: each times a weight, added up with a bias,
/// then squeezed between 0 and 1.
///
/// Training learns the weights. The default ones are hand-picked, and leave the counts added
/// in training at 0.
#[derive(Debug, Clone, PartialEq)]
pub struct Formula {
    /// One for each of [`features`], in the same order.
    pub weights: [f32; FEATURES],
    pub bias: f32,
}

impl Default for Formula {
    fn default() -> Self {
        let mut weights = [0.0; FEATURES];
        weights[..7].copy_from_slice(&[-4.16, -0.2, -0.2, -0.24, -0.12, 4.16, -0.4]);
        Self { weights, bias: 0.0 }
    }
}

impl Formula {
    /// The win chance for these counts.
    pub fn win_chance(&self, features: &[f32; FEATURES]) -> f32 {
        let sum: f32 = features.iter().zip(self.weights).map(|(feature, weight)| feature * weight).sum();
        1.0 / (1.0 + (-(sum + self.bias)).exp())
    }
}

impl Evaluator for Formula {
    fn score(&self, view: &BotView, still_mine: bool) -> f32 {
        self.win_chance(&features(view, still_mine))
    }
}

/// What [`Formula`] counts, from the point of view of the view's player. Each is divided by
/// about its largest value, so all of them are around 0 to 1 and learn at the same pace.
///
/// 0. cards left in my personal pile, which has to be emptied to win
/// 1. cards in my hand, which has to be emptied too
/// 2. cards buried under the tops of my side stacks
/// 3. cards that have to go on the scales before my pile's top card can
/// 4. the same for each known card in my hand, on average
/// 5. cards left in the opponent's personal pile
/// 6. the opponent's top cards a scale takes now, their pile's and side stacks'
/// 7. Kings in my hand
/// 8. Aces in my hand
/// 9. cards in the opponent's hand
/// 10. cards that have to go on the scales before the opponent's pile's top card can
/// 11. free scales
/// 12. my side stacks' top cards a scale takes now
/// 13. my empty side stacks
/// 14. 1 if I go on playing this turn, 0 if the opponent is next
pub fn features(view: &BotView, still_mine: bool) -> [f32; FEATURES] {
    let steps = |card: Value| f32::from(steps_to(view.scales, card)) / f32::from(NEVER);
    let fits = |card: &&Value| steps_to(view.scales, **card) == 0;
    let in_hand = |value: Value| view.hand.iter().filter(|card| **card == value).count() as f32;
    let pile_top = match view.me.personal_top {
        Some(card) => steps(card),
        // As far as an average card is, when the top is hidden
        None if view.me.personal_left > 0 => 0.5,
        None => 0.0,
    };
    let known: Vec<f32> = view.hand.iter().filter(|card| **card != UNKNOWN).map(|card| steps(*card)).collect();
    let hand = if known.is_empty() { 0.0 } else { known.iter().sum::<f32>() / known.len() as f32 };
    let opponent_tops = view
        .opponent
        .personal_top
        .iter()
        .chain(view.opponent.side.iter().filter_map(|stack| stack.last()))
        .filter(fits)
        .count();
    let my_side_tops = view.me.side.iter().filter_map(|stack| stack.last()).filter(fits).count();
    let stacks = SIDE_STACKS as f32;
    [
        view.me.personal_left as f32 / 13.0,
        view.hand.len() as f32 / 5.0,
        view.me.side.iter().map(|stack| stack.len().saturating_sub(1)).sum::<usize>() as f32 / 10.0,
        pile_top,
        hand,
        view.opponent.personal_left as f32 / 13.0,
        opponent_tops as f32 / 5.0,
        in_hand(KING) / 2.0,
        in_hand(ACE) / 2.0,
        view.opponent_hand as f32 / 5.0,
        view.opponent.personal_top.map_or(0.0, steps),
        view.scales.iter().filter(|scale| scale.is_free()).count() as f32 / view.scales.len() as f32,
        my_side_tops as f32 / stacks,
        view.me.side.iter().filter(|stack| stack.is_empty()).count() as f32 / stacks,
        f32::from(u8::from(still_mine)),
    ]
}
