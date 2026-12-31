use crate::ai::view::BotView;
use crate::core::game::actions::Action;
use crate::core::game_index::{HandIdx, ScaleIdx, StackIdx};

use super::{ACE, KING, Value};

impl BotView<'_> {
    /// Everything the player can do once they have drawn. It is worked out from the view, so
    /// it can't give away a hidden card.
    ///
    /// Choices that come to the same are listed once: equal cards in the hand, and which of
    /// several free scales or empty side stacks to use.
    pub fn legal_actions(&self) -> Vec<Action> {
        let mut actions = Vec::new();

        if let Some(card) = self.me.personal_top {
            actions.extend(self.scales_for(card).map(|scale_idx| Action::PlayPersonal { scale_idx }));
            if card == KING {
                actions.extend(self.stacks().map(|stack_idx| Action::MovePersonalToSide { stack_idx }));
            }
        }

        for (stack, cards) in self.me.side.iter().enumerate() {
            let Some(&card) = cards.last() else { continue };
            actions.extend(
                self.scales_for(card).map(|scale_idx| Action::PlaySide { stack_idx: StackIdx(stack), scale_idx }),
            );
        }

        for (i, &card) in self.hand.iter().enumerate() {
            if self.hand[..i].contains(&card) {
                continue;
            }
            let hand_idx = HandIdx(i);
            actions.extend(self.scales_for(card).map(|scale_idx| match card {
                ACE => Action::OpenScale { hand_idx },
                _ => Action::PlayHand { hand_idx, scale_idx },
            }));
            actions.extend(self.stacks().map(|stack_idx| Action::MoveToSide { hand_idx, stack_idx }));
        }

        actions
    }

    /// The scales `card` fits on: only the first free one for an Ace.
    fn scales_for(&self, card: Value) -> impl Iterator<Item = ScaleIdx> {
        let limit = if card == ACE { 1 } else { usize::MAX };
        self.scales
            .iter()
            .enumerate()
            .filter(move |(_, scale)| scale.accepts(card))
            .map(|(i, _)| ScaleIdx(i))
            .take(limit)
    }

    /// The side stacks a card can go to: only the first of the empty ones.
    fn stacks(&self) -> impl Iterator<Item = StackIdx> {
        let first_empty = self.me.side.iter().position(|stack| stack.is_empty());
        self.me
            .side
            .iter()
            .enumerate()
            .filter(move |(i, stack)| !stack.is_empty() || first_empty == Some(*i))
            .map(|(i, _)| StackIdx(i))
    }
}
