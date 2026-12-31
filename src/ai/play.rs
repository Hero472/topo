use std::fmt;

use crate::core::game::actions::Action;

use super::{
    Bot,
    sim::{Game, Passed, Step},
};

/// How a game between two bots ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// The seat that won, 0 or 1.
    Won(usize),
    /// Neither player could do anything any more: a draw.
    NoMovesLeft,
    /// It reached the turn limit. Not a draw: nobody knows how it would have ended.
    Unfinished,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Finished {
    pub outcome: Outcome,
    /// Turns begun, both players' together.
    pub turns: u32,
}

/// A bot broke the contract by answering with an action that was not on its list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BadAnswer {
    pub bot: String,
    pub seat: usize,
    pub action: Action,
}

impl fmt::Display for BadAnswer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "bot {:?} in seat {} answered {:?}, which is not a legal action", self.bot, self.seat, self.action)
    }
}

impl std::error::Error for BadAnswer {}

/// Plays `game` to its end, or until `max_turns` turns were played. `bots` are in seat order.
///
/// It follows a live room, without what depends on time or connections: no turn clock, no
/// missed turns, and nobody leaves.
pub fn play(game: &mut Game, bots: [&mut dyn Bot; 2], max_turns: u32) -> Result<Finished, BadAnswer> {
    play_watched(game, bots, max_turns, |_, _, _| {})
}

/// [`play`], calling `watch` after every action, the draws included, with the game, the seat
/// that acted and what the action led to. Training uses it to learn from each position.
pub fn play_watched(
    game: &mut Game,
    bots: [&mut dyn Bot; 2],
    max_turns: u32,
    mut watch: impl FnMut(&Game, usize, Step),
) -> Result<Finished, BadAnswer> {
    let mut turns = 1;
    let mut action = Action::Draw;
    loop {
        let seat = game.turn();
        let step = game.apply(&action).map_err(|_| BadAnswer { bot: bots[seat].name().into(), seat, action })?;
        watch(game, seat, step);
        if step == Step::Won {
            return Ok(Finished { outcome: Outcome::Won(seat), turns });
        }
        let turn_ended = step == Step::TurnEnded;
        turns += u32::from(turn_ended);
        let passed = game.pass_if_stuck();
        if passed == Passed::NoMovesLeft {
            return Ok(Finished { outcome: Outcome::NoMovesLeft, turns });
        }
        // A skipped turn counts as one, as it does in a room
        turns += u32::from(passed == Passed::Skipped);

        if turn_ended || passed == Passed::Skipped {
            if turns > max_turns {
                return Ok(Finished { outcome: Outcome::Unfinished, turns: max_turns });
            }
            action = Action::Draw;
            continue;
        }

        let seat = game.turn();
        let view = game.view(seat);
        let legal = view.legal_actions();
        action = bots[seat].choose(&view, &legal);
        if !legal.contains(&action) {
            return Err(BadAnswer { bot: bots[seat].name().into(), seat, action });
        }
    }
}
