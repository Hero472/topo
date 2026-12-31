use super::*;
use crate::ai::sim::{ACE, KING};
use crate::core::game_index::{HandIdx, ScaleIdx, StackIdx};

fn legal(game: &Game) -> Vec<Action> {
    game.view(0).legal_actions()
}

#[test]
fn equal_choices_are_listed_once() {
    let game = game_with([board(&[5, 5], &[9]), board(&[7], &[9])]);
    // Two equal 5s and four equal empty stacks
    assert_eq!(legal(&game), [Action::MoveToSide { hand_idx: HandIdx(0), stack_idx: StackIdx(0) }]);
}

#[test]
fn an_ace_opens_the_first_free_scale() {
    let mut game = game_with([board(&[ACE], &[ACE]), board(&[7], &[9])]);
    game.boards[0].side[2] = vec![ACE];
    game.apply(&Action::Draw).unwrap();
    game.apply(&Action::PlayPersonal { scale_idx: ScaleIdx(7) }).unwrap();
    assert_eq!(game.scales[0].next_value(), 2, "whichever scale was named");
    assert_eq!(
        legal(&game)[..2],
        [
            Action::PlaySide { stack_idx: StackIdx(2), scale_idx: ScaleIdx(1) },
            Action::OpenScale { hand_idx: HandIdx(0) },
        ]
    );
}

#[test]
fn a_king_from_the_pile_can_go_to_a_side_stack_but_not_open_a_scale() {
    let game = game_with([board(&[], &[KING]), board(&[7], &[9])]);
    assert_eq!(legal(&game), [Action::MovePersonalToSide { stack_idx: StackIdx(0) }]);
}
