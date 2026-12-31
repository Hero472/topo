//! How good a position is, for bots that look ahead, such as [`crate::ai::bots::SearchBot`].

mod formula;
mod inputs;
mod network;

pub use formula::{FEATURES, FEATURES_VERSION, Formula, features};
pub use inputs::{Active, DEPTH, INPUTS, INPUTS_VERSION, inputs};
pub use network::{Layer, Network};

use std::sync::Arc;

use super::BotView;
use super::sim::{KING, SCALES, Scale, Value};

/// Gives a position a score: the higher, the better for the player whose view it is.
///
/// The position can be from a game a bot made up with [`crate::ai::sim::Game::from_view`], so
/// the player's hand can hold [`crate::ai::sim::UNKNOWN`] cards, and a personal pile can have
/// cards left but no known top.
pub trait Evaluator {
    /// `still_mine` says whether the player goes on playing this turn, or the opponent is next.
    fn score(&self, view: &BotView, still_mine: bool) -> f32;
}

impl<E: Evaluator> Evaluator for &E {
    fn score(&self, view: &BotView, still_mine: bool) -> f32 {
        (*self).score(view, still_mine)
    }
}

impl<E: Evaluator> Evaluator for Arc<E> {
    fn score(&self, view: &BotView, still_mine: bool) -> f32 {
        (**self).score(view, still_mine)
    }
}

/// What a trained bot thinks with: a [`Formula`] or a [`Network`].
#[derive(Debug, Clone, PartialEq)]
pub enum Brain {
    Formula(Formula),
    Network(Network),
}

impl Brain {
    /// `formula`, or `network 64,32`.
    pub fn describe(&self) -> String {
        match self {
            Self::Formula(_) => "formula".into(),
            Self::Network(network) => {
                let hidden: Vec<String> = network.hidden().iter().map(usize::to_string).collect();
                format!("network {}", hidden.join(","))
            }
        }
    }

    pub fn is_finite(&self) -> bool {
        match self {
            Self::Formula(formula) => formula.weights.iter().chain([&formula.bias]).all(|w| w.is_finite()),
            Self::Network(network) => network.is_finite(),
        }
    }
}

impl Evaluator for Brain {
    fn score(&self, view: &BotView, still_mine: bool) -> f32 {
        match self {
            Self::Formula(formula) => formula.score(view, still_mine),
            Self::Network(network) => network.score(view, still_mine),
        }
    }
}

impl From<Formula> for Brain {
    fn from(formula: Formula) -> Self {
        Self::Formula(formula)
    }
}

impl From<Network> for Brain {
    fn from(network: Network) -> Self {
        Self::Network(network)
    }
}

/// How many cards have to go on the scales before `card` can: 0 if one takes it now, and
/// [`NEVER`] if no scale can ever lead to it, such as when every scale has gone past it.
pub fn steps_to(scales: &[Scale; SCALES], card: Value) -> u8 {
    if card == KING {
        return if scales.iter().any(|scale| scale.accepts(KING)) { 0 } else { 1 };
    }
    scales
        .iter()
        .filter(|scale| scale.next_value() <= card)
        .map(|scale| card - scale.next_value())
        .min()
        .unwrap_or(NEVER)
}

/// What [`steps_to`] gives for a card no scale can lead to.
pub const NEVER: u8 = 12;
