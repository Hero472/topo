//! From a room's real game to the bots' copy of it, so a bot can play on the site.
//!
//! The copy keeps every card a player could know in the same places the engine has them, so
//! hand, scale and side stack indices mean the same in both. The draw pile is only counted:
//! nobody sees it, and the real game does the drawing.

use crate::core::game::{actions::TurnPhase, card::Card, state::GameState};
use crate::core::player::PlayerIdx;

use super::sim::{Board, Game, SCALES, Scale, Value};

/// The bots' copy of `state`. Ask it `view(seat)` for what a player in that seat sees.
pub fn game(state: &GameState) -> Game {
    let values = |cards: &[Card]| cards.iter().map(|card| card.value).collect::<Vec<Value>>();
    let board = |seat: usize| {
        let real = state.player(PlayerIdx(seat)).expect("two players");
        Board {
            hand: values(&real.hand),
            personal: values(&real.personal),
            side: real.side.each_ref().map(|stack| values(stack)),
        }
    };
    let mut scales = [Scale::default(); SCALES];
    for (scale, real) in scales.iter_mut().zip(&state.scale_manager().scales) {
        for card in real.iter().flat_map(|real| &real.cards) {
            scale.push(card.value);
        }
    }
    let dealer = state.card_dealer();
    Game::from_parts(
        [board(0), board(1)],
        scales,
        dealer.draw_pile.cards.len(),
        &values(&dealer.discard_pile),
        state.current_turn().as_usize(),
        state.turn_phase() == TurnPhase::Play,
        state.hand_count(),
    )
}
