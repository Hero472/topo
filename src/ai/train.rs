//! Learning a [`Formula`]'s or a [`Network`]'s weights by self-play, with TD learning.
//!
//! A bot plays itself. After each action, the win chance it gave its position is nudged toward
//! the one it gives its next position, and at the end toward what really happened: 1 for a
//! win, 0 for a loss, ½ for a draw. With TD(λ) it is nudged toward a mix of every later
//! position too, so the result reaches early moves sooner. Better guesses make better moves,
//! which make better games to learn from.
//!
//! Games are played in batches with the weights fixed, so they can run on any number of
//! threads. Each game depends only on the weights, the seed and its number, and a batch's
//! changes are added up in game order, so the same seed always trains the same bot.

use std::ops::Range;

use rand::{RngExt, SeedableRng, rngs::StdRng};

use super::bots::SearchBot;
use super::eval::{Active, Evaluator, FEATURES, Formula, Network, features, inputs};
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
    /// How far ahead a position learns from, from 0 to 1: 0 only from the next position, 1
    /// straight from the result. See [`Change::learn_with`].
    pub lambda: f32,
}

impl Default for Settings {
    fn default() -> Self {
        Self { seed: 0, rate: 0.5, explore: 0.05, limit: 1_000, max_turns: 500, batch: 64, lambda: 0.0 }
    }
}

/// The default rate for a [`Network`]: it has far more weights than a [`Formula`], so each
/// step has to be smaller.
pub const NETWORK_RATE: f32 = 0.01;

/// What can learn by self-play: a [`Formula`] or a [`Network`].
pub trait Learner: Evaluator + Clone + Send + Sync {
    /// What it reads from a position.
    type Position: Send + Sync;
    /// Changes to its weights, added up.
    type Sums: Clone + PartialEq + std::fmt::Debug + Send;

    fn read(view: &BotView, still_mine: bool) -> Self::Position;
    fn chance(&self, position: &Self::Position) -> f32;
    /// Sums that are all 0, in the shape of these weights.
    fn zero(&self) -> Self::Sums;
    /// Adds how this position wants the weights to move, times `error`: the chance it should
    /// have given minus the one it gave.
    fn push(&self, sums: &mut Self::Sums, position: &Self::Position, error: f32);
    fn merge(sums: &mut Self::Sums, other: &Self::Sums);
    /// Moves the weights by `step` times `sums`.
    fn step(&mut self, sums: &Self::Sums, step: f32);
}

impl Learner for Formula {
    type Position = [f32; FEATURES];
    /// For each weight, then the bias.
    type Sums = [f32; FEATURES + 1];

    fn read(view: &BotView, still_mine: bool) -> Self::Position {
        features(view, still_mine)
    }

    fn chance(&self, position: &Self::Position) -> f32 {
        self.win_chance(position)
    }

    fn zero(&self) -> Self::Sums {
        [0.0; FEATURES + 1]
    }

    fn push(&self, sums: &mut Self::Sums, position: &Self::Position, error: f32) {
        // The gradient of the log loss, as in logistic regression
        for (sum, feature) in sums.iter_mut().zip(position) {
            *sum += error * feature;
        }
        sums[FEATURES] += error;
    }

    fn merge(sums: &mut Self::Sums, other: &Self::Sums) {
        for (sum, more) in sums.iter_mut().zip(other) {
            *sum += more;
        }
    }

    fn step(&mut self, sums: &Self::Sums, step: f32) {
        for (weight, sum) in self.weights.iter_mut().zip(sums) {
            *weight += step * sum;
        }
        self.bias += step * sums[FEATURES];
    }
}

impl Learner for Network {
    type Position = Active;
    /// The same shape as the network.
    type Sums = Network;

    fn read(view: &BotView, still_mine: bool) -> Self::Position {
        inputs(view, still_mine)
    }

    fn chance(&self, position: &Self::Position) -> f32 {
        self.win_chance(position)
    }

    fn zero(&self) -> Self::Sums {
        self.zero_like()
    }

    fn push(&self, sums: &mut Self::Sums, position: &Self::Position, error: f32) {
        self.add_gradient(sums, position, error);
    }

    fn merge(sums: &mut Self::Sums, other: &Self::Sums) {
        sums.add_scaled(other, 1.0);
    }

    fn step(&mut self, sums: &Self::Sums, step: f32) {
        self.add_scaled(sums, step);
    }
}

/// How one game wants the weights to change, and how many positions it learned from.
#[derive(Debug, Clone, PartialEq)]
pub struct Change<L: Learner> {
    pub sums: L::Sums,
    pub positions: u32,
}

impl<L: Learner> Change<L> {
    pub fn new(learner: &L) -> Self {
        Self { sums: learner.zero(), positions: 0 }
    }

    /// Adds what one player's positions, in order, teach. `result` is how the game ended for
    /// them, or `None` if it didn't end. Each position learns only from the next one.
    pub fn learn(&mut self, learner: &L, positions: &[L::Position], result: Option<f32>) {
        self.learn_with(learner, positions, result, 0.0);
    }

    /// [`Self::learn`] with TD(λ): each position's target is `(1 − λ)` times the next
    /// position's chance plus `λ` times the next position's own target, and the last one's is
    /// the result. So λ = 0 learns from the next position only, and λ = 1 from the result only.
    /// A game that didn't end has no result: its last position teaches nothing, and the one
    /// before it learns toward the last one's chance.
    pub fn learn_with(&mut self, learner: &L, positions: &[L::Position], result: Option<f32>, lambda: f32) {
        let chances: Vec<f32> = positions.iter().map(|position| learner.chance(position)).collect();
        let mut targets = vec![None; positions.len()];
        let mut later = result;
        for t in (0..positions.len()).rev() {
            if t + 1 < positions.len() {
                let next = chances[t + 1];
                later = Some((1.0 - lambda) * next + lambda * later.unwrap_or(next));
            }
            targets[t] = later;
        }
        for ((position, chance), target) in positions.iter().zip(&chances).zip(targets) {
            let Some(target) = target else { continue };
            learner.push(&mut self.sums, position, target - chance);
            self.positions += 1;
        }
    }

    pub fn add(&mut self, other: &Self) {
        L::merge(&mut self.sums, &other.sums);
        self.positions += other.positions;
    }

    /// Moves the weights by `rate` times the average change.
    pub fn apply(&self, learner: &mut L, rate: f32) {
        if self.positions == 0 {
            return;
        }
        learner.step(&self.sums, rate / self.positions as f32);
    }
}

/// Plays training game number `game` with these weights, and says how it wants them changed.
pub fn play_game<L: Learner>(learner: &L, settings: &Settings, game: u64) -> Change<L> {
    let seed = deal_seed(settings, game);
    let mut positions: [Vec<L::Position>; 2] = Default::default();
    let mut deal = Game::new(seed, Rules::default());
    let [mut first, mut second] = [0, 1].map(|seat| Explorer {
        search: SearchBot { limit: settings.limit as usize, ..SearchBot::new("training", learner) },
        rng: StdRng::seed_from_u64(seed ^ seat),
        explore: settings.explore,
    });
    let finished = play_watched(&mut deal, [&mut first, &mut second], settings.max_turns, |game, seat, step| {
        if step != Step::Won {
            positions[seat].push(L::read(&game.view(seat), step == Step::Continues));
        }
    })
    .expect("bots only answer with legal actions");
    let result = |seat: usize| match finished.outcome {
        Outcome::Won(winner) => Some(if winner == seat { 1.0 } else { 0.0 }),
        Outcome::NoMovesLeft => Some(0.5),
        Outcome::Unfinished => None,
    };
    let mut change = Change::new(learner);
    for (seat, positions) in positions.iter().enumerate() {
        change.learn_with(learner, positions, result(seat), settings.lambda);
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
struct Explorer<'a, L: Learner> {
    search: SearchBot<&'a L>,
    rng: StdRng,
    explore: f32,
}

impl<L: Learner> Bot for Explorer<'_, L> {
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
pub fn learn<L: Learner>(learner: &mut L, settings: &Settings, changes: impl IntoIterator<Item = Change<L>>) {
    add_up(learner, changes).apply(learner, settings.rate);
}

/// One batch's changes, added up in game order.
pub fn add_up<L: Learner>(learner: &L, changes: impl IntoIterator<Item = Change<L>>) -> Change<L> {
    let mut total = Change::new(learner);
    for change in changes {
        total.add(&change);
    }
    total
}

/// The usual first rate for [`Adam`].
pub const ADAM_RATE: f32 = 0.001;

/// Adam: a [`Network`] learning where every weight gets its own step size.
///
/// It keeps a running average of each weight's changes (`first`) and of their squares
/// (`second`). A weight whose changes keep pointing the same way moves by about `rate` each
/// batch, however small they are; one whose changes are noisy moves less. So weights of rare
/// inputs learn as fast as common ones, and the rate needs far less guessing.
#[derive(Debug, Clone, PartialEq)]
pub struct Adam {
    /// Batches learned from, which corrects the averages while they are young.
    pub updates: u64,
    pub first: Network,
    pub second: Network,
}

impl Adam {
    const FIRST: f64 = 0.9;
    const SECOND: f64 = 0.999;
    const TINY: f32 = 1e-8;

    /// Starts with no history, for this network's shape.
    pub fn new(network: &Network) -> Self {
        Self { updates: 0, first: network.zero_like(), second: network.zero_like() }
    }

    /// Moves `network` by one batch's added-up `change`.
    pub fn apply(&mut self, network: &mut Network, change: &Change<Network>, rate: f32) {
        if change.positions == 0 {
            return;
        }
        self.updates += 1;
        let scale = 1.0 / change.positions as f32;
        let young_first = (1.0 - Self::FIRST.powf(self.updates as f64)) as f32;
        let young_second = (1.0 - Self::SECOND.powf(self.updates as f64)) as f32;
        let (first, second) = (Self::FIRST as f32, Self::SECOND as f32);
        let numbers = network.numbers_mut().zip(self.first.numbers_mut()).zip(self.second.numbers_mut());
        for (((weight, m), v), sum) in numbers.zip(change.sums.numbers()) {
            let g = sum * scale;
            *m = first * *m + (1.0 - first) * g;
            *v = second * *v + (1.0 - second) * g * g;
            *weight += rate * (*m / young_first) / ((*v / young_second).sqrt() + Self::TINY);
        }
    }
}
