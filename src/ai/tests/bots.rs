//! Positions with one right answer, for the bots that try to win.

use rand::{SeedableRng, rngs::StdRng, seq::SliceRandom};

use super::{board, game_in_progress, game_with};
use crate::ai::Bot;
use crate::ai::bots::{RulesBot, SearchBot};
use crate::ai::eval::{FEATURES, features};
use crate::ai::sim::{Board, Game, Rules, Scale, UNKNOWN};
use crate::core::game::actions::Action;
use crate::core::game_index::{HandIdx, ScaleIdx, StackIdx};

/// A game where seat 0, with this board, has drawn and plays. The opponent's pile shows a Queen.
fn position(me: Board, scales: &[(usize, u8)]) -> Game {
    let mut game = game_with([me, board(&[2, 3, 4], &[1, 12])]);
    for &(scale, next) in scales {
        game.scales[scale] = Scale::needing(next);
    }
    game
}

/// What each bot plays, rules first.
fn choices(game: &Game) -> [Action; 2] {
    let view = game.view(0);
    let legal = view.legal_actions();
    [RulesBot.choose(&view, &legal), SearchBot::default().choose(&view, &legal)]
}

#[test]
fn they_take_the_win() {
    // The 9 could go on the scale, but that refills the hand instead of winning
    let game = position(board(&[9], &[]), &[(0, 9)]);
    for action in choices(&game) {
        assert!(matches!(action, Action::MoveToSide { .. }), "{action:?}");
    }
}

#[test]
fn they_keep_a_card_to_win_with() {
    // The 3 goes on the scale, and the 9 wins. The other way round, the turn ends with the 3
    let game = position(board(&[3, 9], &[]), &[(0, 3)]);
    assert_eq!(choices(&game), [(); 2].map(|_| Action::PlayHand { hand_idx: HandIdx(0), scale_idx: ScaleIdx(0) }));
}

#[test]
fn they_play_the_pile_top_first() {
    // A 5 in hand fits too, but then the pile's 5 doesn't
    let game = position(board(&[5, 8], &[12, 5]), &[(0, 5)]);
    assert_eq!(choices(&game), [(); 2].map(|_| Action::PlayPersonal { scale_idx: ScaleIdx(0) }));
}

#[test]
fn a_king_lets_the_pile_top_go_next() {
    // The scale needs 5 and the pile shows 6: the King stands in for the 5
    let game = position(board(&[13, 9], &[12, 6]), &[(0, 5)]);
    assert_eq!(choices(&game), [(); 2].map(|_| Action::PlayHand { hand_idx: HandIdx(0), scale_idx: ScaleIdx(0) }));
}

#[test]
fn the_rules_bot_puts_a_card_on_one_higher() {
    let mut me = board(&[7], &[12, 12]);
    me.side = [vec![8], vec![3], vec![], vec![]];
    let game = position(me, &[]);
    let view = game.view(0);
    assert_eq!(
        RulesBot.choose(&view, &view.legal_actions()),
        Action::MoveToSide { hand_idx: HandIdx(0), stack_idx: StackIdx(0) }
    );
}

/// The same game, with the cards the player in `seat` can't see shuffled among themselves.
fn shuffle_hidden(game: &Game, seat: usize, seed: u64) -> Game {
    let mut game = game.clone();
    let [first, second] = &mut game.boards;
    let (me, opponent) = if seat == 0 { (first, second) } else { (second, first) };
    let mut hidden: Vec<&mut u8> = below_top(&mut me.personal);
    hidden.extend(below_top(&mut opponent.personal));
    hidden.extend(opponent.hand.iter_mut());
    hidden.extend(game.dealer.pile.iter_mut());
    let mut values: Vec<u8> = hidden.iter().map(|card| **card).collect();
    values.shuffle(&mut StdRng::seed_from_u64(seed));
    for (card, value) in hidden.into_iter().zip(values) {
        *card = value;
    }
    game
}

/// A personal pile's cards under its top.
fn below_top(pile: &mut [u8]) -> Vec<&mut u8> {
    let n = pile.len().saturating_sub(1);
    pile[..n].iter_mut().collect()
}

#[test]
fn hidden_cards_never_change_a_choice() {
    let mut changed = 0;
    for seed in 0..40 {
        let Some(game) = game_in_progress(seed, 40) else { continue };
        let seat = game.turn();
        let other = shuffle_hidden(&game, seat, seed);
        changed += usize::from(other != game);
        let (view, other_view) = (game.view(seat), other.view(seat));
        assert_eq!(view, other_view, "only hidden cards may differ");
        let legal = view.legal_actions();
        let mut search = SearchBot::default();
        assert_eq!(search.choose(&view, &legal), search.choose(&other_view, &legal), "seed {seed}");
        assert_eq!(RulesBot.choose(&view, &legal), RulesBot.choose(&other_view, &legal), "seed {seed}");
    }
    assert!(changed > 30, "the hidden cards should really differ: {changed}");
}

#[test]
fn a_game_made_from_a_view_looks_the_same() {
    for seed in 0..60 {
        let Some(game) = game_in_progress(seed, 30) else { continue };
        let view = game.view(game.turn());
        let made = Game::from_view(&view);
        assert_eq!(made.view(0), view, "seed {seed}");
        assert_eq!(made.view(0).legal_actions(), view.legal_actions());
        // It knows no more than the view does
        assert!(made.boards[1].hand.iter().chain(&made.dealer.pile).all(|card| *card == UNKNOWN));
    }
}

#[test]
fn the_formula_counts_what_it_says() {
    let mut me = board(&[5, 13, UNKNOWN], &[1, 1, 9]);
    me.side = [vec![2, 3, 4], vec![6], vec![], vec![]];
    let mut opponent = board(&[1, 1], &[1, 1, 1, 7]);
    opponent.side[0] = vec![13];
    let mut game = game_with([me, opponent]);
    game.scales[0] = Scale::needing(7);
    game.scales[1] = Scale::needing(3);
    let expected: [f32; FEATURES] = [
        3.0 / 13.0,               // pile
        3.0 / 5.0,                // hand, the unknown card included
        2.0 / 10.0,               // the 2 and 3 under the 4
        2.0 / 12.0,               // the 9 waits for the 7 and the 8
        (2.0 / 12.0 + 0.0) / 2.0, // the 5 waits for the 3 and the 4, and a King goes anywhere
        4.0 / 13.0,               // their pile
        2.0 / 5.0,                // their 7 and their King fit now
        1.0 / 2.0,                // a King in hand
        0.0,                      // no Ace
        2.0 / 5.0,                // their hand
        0.0,                      // their 7 fits now
        6.0 / 8.0,                // 6 of the 8 scales are free
        0.0,                      // neither the 4 nor the 6 fits now
        2.0 / 4.0,                // 2 empty side stacks
        1.0,                      // still my turn
    ];
    assert_eq!(features(&game.view(0), true), expected);
    assert_eq!(features(&game.view(0), false)[14], 0.0);
}

#[test]
fn a_game_made_from_a_view_refills_hands_as_the_real_one() {
    let mut game = Game::new(0, Rules { hand: 3, ..Rules::default() });
    game.boards[0].hand = vec![1];
    let mut made = Game::from_view(&game.view(0));
    made.apply(&Action::OpenScale { hand_idx: HandIdx(0) }).unwrap();
    assert_eq!(made.view(0).hand.len(), 3);
}
