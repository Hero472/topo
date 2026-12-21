use rand::seq::SliceRandom;

use super::*;
use crate::ai::sim::{COPIES, KING};

/// Swaps the hidden cards around: the view must not change, or it gives something away.
#[test]
fn hidden_cards_never_show() {
    let mut checked = 0;
    for seed in 0..200 {
        let Some(game) = game_in_progress(seed, seed as usize % 80) else { continue };
        let seat = game.turn();
        let mut other = game.clone();

        let (mine, theirs) = (seat, 1 - seat);
        let mut hidden: Vec<Value> = std::mem::take(&mut other.dealer.pile);
        hidden.append(&mut other.boards[theirs].hand);
        for board in &mut other.boards {
            let under_top = board.personal.len().saturating_sub(1);
            hidden.extend(board.personal.drain(..under_top));
        }
        hidden.shuffle(&mut StdRng::seed_from_u64(seed));

        other.dealer.pile = hidden.split_off(hidden.len() - game.dealer.pile.len());
        other.boards[theirs].hand = hidden.split_off(hidden.len() - game.boards[theirs].hand.len());
        for board in [mine, theirs] {
            let under_top = game.boards[board].personal.len().saturating_sub(1);
            let cards = hidden.split_off(hidden.len() - under_top);
            other.boards[board].personal.splice(..0, cards);
        }
        assert!(hidden.is_empty());

        assert_eq!(game.view(seat), other.view(seat), "seed {seed}");
        assert_eq!(game.view(seat).unseen(), other.view(seat).unseen(), "seed {seed}");
        checked += u32::from(game != other);
    }
    assert!(checked > 100, "only {checked} games were different");
}

#[test]
fn unseen_counts_exactly_the_hidden_cards() {
    for seed in 0..200 {
        let Some(game) = game_in_progress(seed, seed as usize % 80) else { continue };
        let seat = game.turn();
        let mut hidden = [0; KING as usize];
        let piles = game.boards.iter().flat_map(|board| board.personal.iter().rev().skip(1));
        for card in game.dealer.pile.iter().chain(&game.boards[1 - seat].hand).chain(piles) {
            hidden[*card as usize - 1] += 1;
        }
        assert_eq!(game.view(seat).unseen(), hidden, "seed {seed}");
        assert!(hidden.iter().all(|count| *count <= COPIES));
    }
}
