use super::*;
use crate::ai::{
    Bot,
    bots::RandomBot,
    play::{Finished, Outcome, play},
    sim::KING,
};
use crate::core::game_index::{HandIdx, ScaleIdx, StackIdx};

fn play_random(game: &mut Game, max_turns: u32) -> Finished {
    let (mut a, mut b) = (RandomBot::new(1), RandomBot::new(2));
    let bots: [&mut dyn Bot; 2] = [&mut a, &mut b];
    play(game, bots, max_turns).unwrap()
}

#[test]
fn moving_the_last_card_to_a_side_stack_wins() {
    let mut game = game_with([board(&[5], &[]), board(&[7], &[9])]);
    assert_eq!(play_random(&mut game, 10), Finished { outcome: Outcome::Won(0), turns: 1 });
}

#[test]
fn emptying_the_hand_on_a_scale_does_not_win() {
    let mut game = game_with([board(&[1], &[]), board(&[7], &[9])]);
    game.apply(&Action::Draw).unwrap();
    game.apply(&Action::OpenScale { hand_idx: HandIdx(0) }).unwrap();
    // Nothing to draw either, so seat 0 is stuck and seat 1 plays
    assert_eq!(game.pass_if_stuck(), Passed::Skipped);
    assert_eq!(game.turn(), 1);
}

#[test]
fn a_hand_emptied_on_a_scale_is_refilled() {
    let mut game = game_with([board(&[1], &[]), board(&[7], &[9])]);
    game.apply(&Action::Draw).unwrap();
    game.dealer.pile = vec![3; 20];
    game.apply(&Action::OpenScale { hand_idx: HandIdx(0) }).unwrap();
    assert_eq!(game.boards[0].hand, [3; 5]);
}

#[test]
fn a_stuck_player_is_skipped_and_two_make_a_draw() {
    // Seat 0 can't do anything; seat 1 puts its 7 away, and then can't either
    let mut game = game_with([board(&[], &[5]), board(&[7], &[9])]);
    assert_eq!(play_random(&mut game, 10), Finished { outcome: Outcome::NoMovesLeft, turns: 3 });
}

#[test]
fn a_game_past_the_turn_limit_is_unfinished() {
    let mut game = Game::new(0, Rules::default());
    assert_eq!(play_random(&mut game, 3), Finished { outcome: Outcome::Unfinished, turns: 3 });
}

#[test]
fn a_king_does_not_go_on_a_king() {
    let mut game = game_with([board(&[1, KING, KING, 3], &[9]), board(&[7], &[9])]);
    game.apply(&Action::Draw).unwrap();
    game.apply(&Action::OpenScale { hand_idx: HandIdx(0) }).unwrap();
    let king = Action::PlayHand { hand_idx: HandIdx(0), scale_idx: ScaleIdx(0) };
    game.apply(&king).unwrap();
    assert!(game.apply(&king).is_err());
    assert!(
        game.apply(&Action::PlayHand { hand_idx: HandIdx(1), scale_idx: ScaleIdx(0) }).is_ok(),
        "the King stood in for a 2"
    );
    assert!(game.apply(&Action::MoveToSide { hand_idx: HandIdx(0), stack_idx: StackIdx(4) }).is_err());
}
