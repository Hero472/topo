//! Learning a [`Formula`]'s weights by self-play, with TD learning.
//!
//! A bot plays itself. After each action, the win chance it gave its position is nudged toward
//! the one it gives its next position, and at the end toward what really happened: 1 for a
//! win, 0 for a loss, ½ for a draw. Better guesses make better moves, which make better games
//! to learn from.
//!
//! Games are played in batches with the weights fixed, so they can run on any number of
//! threads. Each game depends only on the weights, the seed and its number, and a batch's
//! changes are added up in game order, so the same seed always trains the same bot.

use std::ops::Range;

use rand::{RngExt, SeedableRng, rngs::StdRng};

use super::bots::SearchBot;
use super::eval::{FEATURES, Formula, features};
use super::play::{Outcome, play_watched};
use super::sim::{Game, Rules, Step};
use super::{Bot, BotView};
use crate::core::game::actions::Action;

/// How a bot is trained. Saved with it, so `--resume` goes on the same way.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Settings {
    /// Picks the deals, and the random moves.
    pub seed: u64,
    /// How far each batch moves the weights.
    pub rate: f32,
    /// How often a training game plays a random move instead of the best one, from 0 to 1, so
    /// the bot tries moves it doesn't like yet.
    pub explore: f32,
    /// Positions a move may look at: see [`crate::ai::bots::search::LIMIT`].
    pub limit: u32,
    /// Games still going after this many turns teach nothing at the end.
    pub max_turns: u32,
    /// Games played with the same weights, before they change.
    pub batch: u64,
}

impl Default for Settings {
    fn default() -> Self {
        Self { seed: 0, rate: 0.5, explore: 0.05, limit: 1_000, max_turns: 500, batch: 64 }
    }
}

/// How one game wants the weights to change, and how many positions it learned from.
#[derive(Debug, Clone, PartialEq)]
pub struct Change {
    /// For each weight, then the bias.
    pub sum: [f32; FEATURES + 1],
    pub positions: u32,
}

impl Default for Change {
    fn default() -> Self {
        Self { sum: [0.0; FEATURES + 1], positions: 0 }
    }
}

impl Change {
    /// Adds what one player's positions, in order, teach. `result` is how the game ended for
    /// them, or `None` if it didn't end.
    pub fn learn(&mut self, formula: &Formula, positions: &[[f32; FEATURES]], result: Option<f32>) {
        let chances: Vec<f32> = positions.iter().map(|features| formula.win_chance(features)).collect();
        let targets = chances.iter().skip(1).copied().map(Some).chain([result]);
        for ((features, chance), target) in positions.iter().zip(&chances).zip(targets) {
            let Some(target) = target else { continue };
            // The gradient of the log loss, as in logistic regression
            let error = target - chance;
            for (sum, feature) in self.sum.iter_mut().zip(features) {
                *sum += error * feature;
            }
            self.sum[FEATURES] += error;
            self.positions += 1;
        }
    }

    pub fn add(&mut self, other: &Change) {
        for (sum, more) in self.sum.iter_mut().zip(&other.sum) {
            *sum += more;
        }
        self.positions += other.positions;
    }

    /// Moves the weights by `rate` times the average change.
    pub fn apply(&self, formula: &mut Formula, rate: f32) {
        if self.positions == 0 {
            return;
        }
        let step = rate / self.positions as f32;
        for (weight, sum) in formula.weights.iter_mut().zip(&self.sum) {
            *weight += step * sum;
        }
        formula.bias += step * self.sum[FEATURES];
    }
}

/// Plays training game number `game` with these weights, and says how it wants them changed.
pub fn play_game(formula: &Formula, settings: &Settings, game: u64) -> Change {
    let seed = deal_seed(settings, game);
    let mut positions: [Vec<[f32; FEATURES]>; 2] = Default::default();
    let mut deal = Game::new(seed, Rules::default());
    let [mut first, mut second] = [0, 1].map(|seat| Explorer {
        search: SearchBot { limit: settings.limit as usize, ..SearchBot::new("training", formula) },
        rng: StdRng::seed_from_u64(seed ^ seat),
        explore: settings.explore,
    });
    let finished = play_watched(&mut deal, [&mut first, &mut second], settings.max_turns, |game, seat, step| {
        if step != Step::Won {
            positions[seat].push(features(&game.view(seat), step == Step::Continues));
        }
    })
    .expect("bots only answer with legal actions");
    let result = |seat: usize| match finished.outcome {
        Outcome::Won(winner) => Some(if winner == seat { 1.0 } else { 0.0 }),
        Outcome::NoMovesLeft => Some(0.5),
        Outcome::Unfinished => None,
    };
    let mut change = Change::default();
    for (seat, positions) in positions.iter().enumerate() {
        change.learn(formula, positions, result(seat));
    }
    change
}

/// The training games from `from` up to `to`, a batch at a time. Batches start at multiples of
/// the batch size, so a run that stops and goes on plays the same batches as one that doesn't.
pub fn batches(from: u64, to: u64, batch: u64) -> impl Iterator<Item = Range<u64>> {
    let batch = batch.max(1);
    std::iter::successors(Some(from), move |start| Some((start / batch + 1) * batch))
        .take_while(move |start| *start < to)
        .map(move |start| start..((start / batch + 1) * batch).min(to))
}

/// The deal of training game number `game`. Never one of [`TEST_DEALS`].
pub fn deal_seed(settings: &Settings, game: u64) -> u64 {
    mix(settings.seed ^ mix(game)) & !TEST_DEALS
}

/// Deals never used for training, with the top bit set: for measuring a bot while it trains.
pub const TEST_DEALS: u64 = 1 << 63;

/// SplitMix64: neighbouring numbers give unrelated seeds.
fn mix(n: u64) -> u64 {
    let mut z = n.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Plays the search's move, or now and then a random one.
struct Explorer<'a> {
    search: SearchBot<&'a Formula>,
    rng: StdRng,
    explore: f32,
}

impl Bot for Explorer<'_> {
    fn name(&self) -> &str {
        self.search.name()
    }

    fn choose(&mut self, view: &BotView, legal: &[Action]) -> Action {
        if self.rng.random::<f32>() < self.explore {
            return legal[self.rng.random_range(0..legal.len())].clone();
        }
        self.search.choose(view, legal)
    }
}

/// Adds up one batch's changes, in game order, and moves the weights by them.
pub fn learn(formula: &mut Formula, settings: &Settings, changes: impl IntoIterator<Item = Change>) {
    let mut total = Change::default();
    for change in changes {
        total.add(&change);
    }
    total.apply(formula, settings.rate);
}
