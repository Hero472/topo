//! Plays a recorded game again, by the same rules as a live one.

use std::fmt;

use super::{Entry, From, GameRecord, HAND_CARDS, PERSONAL_CARDS, To};
use crate::core::game::{
    actions::{Action, MoveSuccess, TurnPhase},
    state::GameState,
};

/// The entry at this position is against the rules, so no game was played like this.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReplayError(pub usize);

impl fmt::Display for ReplayError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "entry {} is against the rules", self.0)
    }
}

impl std::error::Error for ReplayError {}

/// An entry is against the rules.
struct Refused;

impl GameRecord {
    /// The game after its last entry, with every card where it was.
    pub fn replay(&self) -> Result<GameState, ReplayError> {
        let mut game = GameState::new(self.seed(), PERSONAL_CARDS, HAND_CARDS);
        game.set_first_turn(self.starter);
        for (i, entry) in self.entries.iter().enumerate() {
            step(&mut game, *entry).map_err(|Refused| ReplayError(i))?;
        }
        Ok(game)
    }
}

fn step(game: &mut GameState, entry: Entry) -> Result<(), Refused> {
    if game.is_over() {
        return Err(Refused);
    }
    match entry {
        Entry::Drew => {
            act(game, Action::Draw)?;
        }
        Entry::Timeout { drawn, .. } => {
            if drawn {
                draw_if_needed(game)?;
            } else if game.turn_phase() == TurnPhase::Play {
                return Err(Refused);
            }
            game.advance_turn();
            game.pass_if_stuck();
        }
        Entry::Move { from, to, .. } => {
            draw_if_needed(game)?;
            let success = act(game, action(from, to)?)?;
            // An Ace from the personal pile opens the first free scale, whatever the move says.
            if let (To::Scale(scale), MoveSuccess::ScaleOpened { scale_id, .. }) = (to, success)
                && scale != scale_id
            {
                return Err(Refused);
            }
        }
    }
    Ok(())
}

fn draw_if_needed(game: &mut GameState) -> Result<(), Refused> {
    if game.turn_phase() == TurnPhase::Draw {
        act(game, Action::Draw)?;
    }
    Ok(())
}

/// What a room does with an action.
fn act(game: &mut GameState, action: Action) -> Result<MoveSuccess, Refused> {
    let result = game.apply_move(game.current_turn(), action).map_err(|_| Refused)?;
    game.pass_if_stuck();
    Ok(result.success)
}

fn action(from: From, to: To) -> Result<Action, Refused> {
    Ok(match (from, to) {
        // Also opens a scale, if the card is an Ace and the scale is free.
        (From::Hand(hand_idx), To::Scale(scale_idx)) => Action::PlayHand { hand_idx, scale_idx },
        (From::Hand(hand_idx), To::Side(stack_idx)) => Action::MoveToSide { hand_idx, stack_idx },
        (From::Personal, To::Scale(scale_idx)) => Action::PlayPersonal { scale_idx },
        (From::Personal, To::Side(stack_idx)) => Action::MovePersonalToSide { stack_idx },
        (From::Side(stack_idx), To::Scale(scale_idx)) => Action::PlaySide { stack_idx, scale_idx },
        (From::Side(_), To::Side(_)) => return Err(Refused),
    })
}
