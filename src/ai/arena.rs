//! Says whether one bot is really better than another, or only luckier.
//!
//! Each deal is played twice, with the bots in swapped seats, so a deal that favours a seat,
//! or whoever starts, favours both bots once. The seeds are fixed: the same deals give the same
//! result, however many threads play them and in whatever order.

use std::fmt::{self, Write};
use std::time::{Duration, Instant};

use crate::core::game::actions::Action;

use super::bots::MakeBot;
use super::play::{BadAnswer, Outcome, play};
use super::sim::{Game, Rules};
use super::{Bot, BotView};

/// Two bots, and the rules they play by. Bot 0 is the first one named.
pub struct Arena {
    pub bots: [MakeBot; 2],
    pub rules: Rules,
    /// Games still going after this many turns end as unfinished.
    pub max_turns: u32,
}

/// A bot broke the contract. Playing this deal again shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DealError {
    pub seed: u64,
    pub error: BadAnswer,
}

impl fmt::Display for DealError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "deal {}: {}", self.seed, self.error)
    }
}

impl std::error::Error for DealError {}

impl Arena {
    /// Plays the deal with this seed from both seats, and adds both games to `tally`, or
    /// neither if a bot broke the contract.
    pub fn play_deal(&self, seed: u64, tally: &mut Tally) -> Result<(), DealError> {
        let mut deal = Tally { deals: 1, ..Tally::default() };
        let mut points = 0; // bot 0's, in half points
        let mut finished = true;
        for first_seat in 0..2 {
            let mut game = Game::new(seed, self.rules);
            let [mut bot0, mut bot1] = [0, 1].map(|bot| (self.bots[bot])(bot_seed(seed, bot)));
            let [moves0, moves1] = &mut deal.moves;
            let mut bot0 = Timed { bot: bot0.as_mut(), moves: moves0 };
            let mut bot1 = Timed { bot: bot1.as_mut(), moves: moves1 };
            let seats: [&mut dyn Bot; 2] =
                if first_seat == 0 { [&mut bot0, &mut bot1] } else { [&mut bot1, &mut bot0] };
            let result = play(&mut game, seats, self.max_turns).map_err(|error| DealError { seed, error })?;
            deal.turns += u64::from(result.turns);
            match result.outcome {
                Outcome::Won(seat) => {
                    let bot = seat ^ first_seat;
                    deal.wins[bot] += 1;
                    points += if bot == 0 { 2 } else { 0 };
                }
                Outcome::NoMovesLeft => {
                    deal.draws += 1;
                    points += 1;
                }
                Outcome::Unfinished => {
                    deal.unfinished += 1;
                    finished = false;
                }
            }
        }
        if finished {
            deal.scored = 1;
            deal.points = points;
            deal.points_squared = points * points;
        }
        tally.merge(deal);
        Ok(())
    }
}

/// Each bot's own seed for a deal. Both games of a deal use the same ones.
fn bot_seed(seed: u64, bot: usize) -> u64 {
    // splitmix64, so that close deal seeds give unrelated bot seeds
    let mut z = seed.wrapping_add(0x9E37_79B9_7F4A_7C15_u64.wrapping_mul(bot as u64 + 1));
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// How long one bot took to choose.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Moves {
    pub count: u64,
    pub total: Duration,
    pub slowest: Duration,
}

/// Times a bot's choices.
struct Timed<'a> {
    bot: &'a mut dyn Bot,
    moves: &'a mut Moves,
}

impl Bot for Timed<'_> {
    fn name(&self) -> &str {
        self.bot.name()
    }

    fn choose(&mut self, view: &BotView, legal: &[Action]) -> Action {
        let start = Instant::now();
        let action = self.bot.choose(view, legal);
        let took = start.elapsed();
        self.moves.count += 1;
        self.moves.total += took;
        self.moves.slowest = self.moves.slowest.max(took);
        action
    }
}

/// The results so far. Wins and moves are by bot, not by seat.
///
/// Points are counted in whole numbers, so adding tallies up in any order gives the same total.
#[derive(Debug, Clone, Default)]
pub struct Tally {
    pub deals: u64,
    pub wins: [u64; 2],
    pub draws: u64,
    pub unfinished: u64,
    pub turns: u64,
    pub moves: [Moves; 2],
    /// Deals where both games finished. Only these count towards the score.
    pub(in crate::ai) scored: u64,
    /// Bot 0's half points over the scored deals: 2 for a win, 1 for a draw, 0 to 4 a deal.
    pub(in crate::ai) points: u64,
    pub(in crate::ai) points_squared: u64,
}

/// Bot 0's score: wins plus half the draws, out of the games, in the scored deals.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Score {
    /// From 0 to 1. Bot 1's is `1 - share`.
    pub share: f64,
    /// The true share is within `share ± margin`, 95 times out of 100.
    pub margin: f64,
}

impl Score {
    /// Whether the bots are far enough apart for the difference not to be luck.
    pub fn is_clear(&self) -> bool {
        (self.share - 0.5).abs() > self.margin
    }
}

impl Tally {
    pub fn games(&self) -> u64 {
        self.deals * 2
    }

    pub fn merge(&mut self, other: Tally) {
        self.deals += other.deals;
        self.draws += other.draws;
        self.unfinished += other.unfinished;
        self.turns += other.turns;
        self.scored += other.scored;
        self.points += other.points;
        self.points_squared += other.points_squared;
        for bot in 0..2 {
            self.wins[bot] += other.wins[bot];
            let (moves, more) = (&mut self.moves[bot], other.moves[bot]);
            moves.count += more.count;
            moves.total += more.total;
            moves.slowest = moves.slowest.max(more.slowest);
        }
    }

    /// `None` before any deal was scored.
    ///
    /// The margin comes from how much the deals' scores vary. A deal is one sample, not two
    /// games, because its two games are played on the same cards.
    pub fn score(&self) -> Option<Score> {
        let n = self.scored as f64;
        if self.scored == 0 {
            return None;
        }
        // A deal's score is its half points / 4
        let share = self.points as f64 / 4.0 / n;
        let variance = if self.scored < 2 {
            0.0
        } else {
            (self.points_squared as f64 / 16.0 - n * share * share).max(0.0) / (n - 1.0)
        };
        Some(Score { share, margin: 1.96 * (variance / n).sqrt() })
    }

    /// The results as text. `names` are the bots', in order.
    pub fn report(&self, names: [&str; 2]) -> String {
        let width = names.iter().map(|name| name.chars().count()).max().unwrap_or(0);
        let score = self.score();
        let mut text = String::new();
        for (bot, name) in names.iter().enumerate() {
            let share = match score {
                Some(Score { share, margin }) => {
                    let share = if bot == 0 { share } else { 1.0 - share };
                    format!("{:>5.1}% ± {:.1}%", share * 100.0, margin * 100.0)
                }
                None => "    -".into(),
            };
            let moves = self.moves[bot];
            let average = if moves.count == 0 { Duration::ZERO } else { moves.total.div_f64(moves.count as f64) };
            let _ = writeln!(
                text,
                "{name:<width$}  {:>9} wins  {share}   {} a move, slowest {}",
                thousands(self.wins[bot]),
                duration(average),
                duration(moves.slowest),
            );
        }
        let turns = if self.deals == 0 { 0 } else { self.turns / self.games() };
        let _ = write!(
            text,
            "draws {}, unfinished {}, {turns} turns a game",
            thousands(self.draws),
            thousands(self.unfinished)
        );
        if self.unfinished > 0 {
            text.push_str(" (deals with an unfinished game are left out of the percentages)");
        }
        text.push('\n');
        match score {
            None => text.push_str("no deal finished, so there is no score\n"),
            Some(score) if score.is_clear() => {
                let better = if score.share > 0.5 { names[0] } else { names[1] };
                let _ = writeln!(text, "{better} is better");
            }
            Some(_) => text.push_str("too close to tell apart yet: play more games\n"),
        }
        text
    }
}

/// 1234567 as "1,234,567".
pub fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut text = String::new();
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            text.push(',');
        }
        text.push(digit);
    }
    text
}

fn duration(d: Duration) -> String {
    let micros = d.as_secs_f64() * 1e6;
    if micros < 1000.0 { format!("{micros:.1} µs") } else { format!("{:.1} ms", micros / 1000.0) }
}
