mod arena;
mod bots;
mod contract;
mod engine;
mod ladder;
mod legal;
mod live;
mod network;
mod play;
mod terminal;
mod train;
mod view;

use rand::{RngExt, SeedableRng, rngs::StdRng};

use crate::ai::sim::{Board, Game, Passed, Rules, Step, Value};
use crate::core::game::actions::Action;

/// A game with these boards, nothing left to draw and no scale open. Seat 0 is to draw.
fn game_with(boards: [Board; 2]) -> Game {
    let mut game = Game::new(0, Rules::default());
    game.boards = boards;
    game.dealer.pile.clear();
    game
}

fn board(hand: &[Value], personal: &[Value]) -> Board {
    Board { hand: hand.into(), personal: personal.into(), side: Default::default() }
}

/// A game after this many random actions, where the player can choose what to do. `None` if
/// it ended before that.
fn game_in_progress(seed: u64, actions: usize) -> Option<Game> {
    let mut rng = StdRng::seed_from_u64(seed);
    let mut game = Game::new(seed, Rules::default());
    game.apply(&Action::Draw).unwrap();
    for _ in 0..actions {
        let legal = game.view(game.turn()).legal_actions();
        let step = game.apply(&legal[rng.random_range(0..legal.len())]).unwrap();
        if step == Step::Won {
            return None;
        }
        let mut new_turn = step == Step::TurnEnded;
        loop {
            match game.pass_if_stuck() {
                Passed::NoMovesLeft => return None,
                Passed::Skipped => new_turn = true,
                Passed::No if new_turn => {
                    game.apply(&Action::Draw).unwrap();
                    new_turn = false;
                }
                Passed::No => break,
            }
        }
    }
    Some(game)
}
