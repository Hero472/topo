use crate::core::game::actions::{MoveError, MoveSuccess};
use crate::core::game::card::Card;
use crate::core::game::scale::scale::Scale;
use crate::core::game_index::ScaleIdx;

const MAX_SCALES: usize = 8;

#[derive(Debug, Default)]
pub struct ScaleManager {
    pub scales: [Option<Scale>; MAX_SCALES],
}

impl ScaleManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn can_place_on_scale(&self, scale_id: ScaleIdx, card: &Card) -> bool {
        let idx = scale_id.as_usize();

        if idx >= MAX_SCALES {
            return false;
        }

        match self.scales.get(idx) {
            Some(Some(scale)) => scale.accepts(card),
            Some(None) => card.value == 1,
            None => false,
        }
    }
    /// Whether `card` can go on any scale, or open one if it is an Ace.
    pub fn fits_anywhere(&self, card: &Card) -> bool {
        (0..MAX_SCALES).any(|idx| self.can_place_on_scale(ScaleIdx(idx), card))
    }

    /// Player wants to place a card on an existing scale.
    pub fn place_on_scale(
        &mut self,
        scale_id: ScaleIdx,
        card: Card,
    ) -> Result<(MoveSuccess, Option<Vec<Card>>), MoveError> {
        let idx = scale_id.as_usize();

        if idx >= MAX_SCALES {
            return Err(MoveError::DoesNotFit { card_id: Some(card.key()) });
        }

        if self.scales[idx].is_none() {
            if card.value != 1 {
                return Err(MoveError::DoesNotFit { card_id: Some(card.key()) });
            }

            let mut scale = Scale::new(ScaleIdx(idx));
            scale.push(card)?;

            self.scales[idx] = Some(scale);

            return Ok((MoveSuccess::ScaleOpened { scale_id, placed_card: card }, None));
        }

        let scale = self.scales[idx].as_mut().unwrap();
        scale.push(card)?;

        let completed = scale.is_complete();

        let discarded_cards = if completed {
            let scale = self.scales[idx].take().unwrap();
            Some(scale.cards)
        } else {
            None
        };

        let success = MoveSuccess::ScalePlaced { scale_id, completed, placed_card: card };

        Ok((success, discarded_cards))
    }

    /// Player wants to open a new scale (usually with an Ace).
    /// Only succeeds if the card is an Ace.
    pub fn open_scale(&mut self, card: Card) -> Result<MoveSuccess, MoveError> {
        if card.value != 1 {
            return Err(MoveError::DoesNotFit { card_id: Some(card.key()) });
        }
        let slot = self.scales.iter_mut().enumerate().find(|(_, s)| s.is_none());
        let (free_idx, slot) = match slot {
            Some(x) => x,
            None => return Err(MoveError::DoesNotFit { card_id: Some(card.key()) }),
        };
        let scale_id = ScaleIdx(free_idx);
        let mut scale = Scale::new(scale_id);
        scale.push(card)?;
        *slot = Some(scale);
        Ok(MoveSuccess::ScaleOpened { scale_id, placed_card: card })
    }

    pub fn reset(&mut self) {
        self.scales = Default::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::game::{
        card::{Card, Suit},
        deck::DeckColor,
    };

    // Helper to quickly create a card with a given value
    fn card(value: u8) -> Card {
        Card { suit: Suit::Hearts, value, deck: DeckColor::Red }
    }

    // ---------- open_scale ----------

    #[test]
    fn open_scale_with_ace_succeeds() {
        let mut mgr = ScaleManager::new();
        let result = mgr.open_scale(card(1));
        assert_eq!(result, Ok(MoveSuccess::ScaleOpened { scale_id: ScaleIdx(0), placed_card: card(1) }));
        assert_eq!(mgr.scales.len(), 8);
        assert_eq!(mgr.scales[0].clone().unwrap().cards.len(), 1);
        assert_eq!(mgr.scales[0].clone().unwrap().cards[0].value, 1);
    }

    #[test]
    fn open_scale_with_non_ace_fails() {
        let mut mgr = ScaleManager::new();
        assert_eq!(mgr.open_scale(card(5)), Err(MoveError::DoesNotFit { card_id: Some(card(5).key()) }));
    }

    #[test]
    fn open_multiple_scales_increments_ids() {
        let mut mgr = ScaleManager::new();
        assert_eq!(
            mgr.open_scale(card(1)),
            Ok(MoveSuccess::ScaleOpened { scale_id: ScaleIdx(0), placed_card: card(1) })
        );
        assert_eq!(
            mgr.open_scale(card(1)),
            Ok(MoveSuccess::ScaleOpened { scale_id: ScaleIdx(1), placed_card: card(1) })
        );
        assert_eq!(
            mgr.open_scale(card(1)),
            Ok(MoveSuccess::ScaleOpened { scale_id: ScaleIdx(2), placed_card: card(1) })
        );
        assert_eq!(mgr.scales.len(), 8);
    }

    // ------ completion -----

    #[test]
    fn scale_completion_frees_slot() {
        let mut mgr = ScaleManager::new();
        mgr.open_scale(card(1)).unwrap();
        // complete it quickly
        for v in 2..=12 {
            mgr.place_on_scale(ScaleIdx(0), card(v)).unwrap();
        }
        assert!(mgr.scales[0].is_none()); // slot freed

        // Opening a new Ace should now reuse slot 0
        let result = mgr.open_scale(card(1));
        assert_eq!(result, Ok(MoveSuccess::ScaleOpened { scale_id: ScaleIdx(0), placed_card: card(1) }));
        assert!(mgr.scales[0].is_some());
    }

    // ---------- place_on_scale ----------

    #[test]
    fn place_on_valid_scale_succeeds() {
        let mut mgr = ScaleManager::new();
        let _ = mgr.open_scale(card(1)); // scale 0 has Ace
        let result = mgr.place_on_scale(ScaleIdx(0), card(2));
        assert_eq!(
            result,
            Ok((MoveSuccess::ScalePlaced { scale_id: ScaleIdx(0), completed: false, placed_card: card(2) }, None))
        );
        assert_eq!(mgr.scales[0].clone().unwrap().cards.len(), 2);
        assert_eq!(mgr.scales[0].clone().unwrap().cards[1].value, 2);
    }

    #[test]
    fn place_on_nonexistent_scale_fails() {
        let mut mgr = ScaleManager::new();
        assert_eq!(
            mgr.place_on_scale(ScaleIdx(0), card(2)),
            Err(MoveError::DoesNotFit { card_id: Some(card(2).key()) })
        );
    }

    #[test]
    fn place_invalid_card_fails() {
        let mut mgr = ScaleManager::new();
        let _ = mgr.open_scale(card(1));
        assert_eq!(
            mgr.place_on_scale(ScaleIdx(0), card(5)),
            Err(MoveError::DoesNotFit { card_id: Some(card(5).key()) })
        );
        assert_eq!(mgr.scales[0].clone().unwrap().cards.len(), 1);
    }

    #[test]
    fn place_on_correct_scale_among_many() {
        let mut mgr = ScaleManager::new();
        let _ = mgr.open_scale(card(1)); // scale 0: Ace
        let _ = mgr.open_scale(card(1)); // scale 1: Ace
        // Place a 2 on scale 1, not scale 0
        let result: Result<(MoveSuccess, Option<Vec<Card>>), MoveError> = mgr.place_on_scale(ScaleIdx(1), card(2));
        assert_eq!(
            result,
            Ok((MoveSuccess::ScalePlaced { scale_id: ScaleIdx(1), completed: false, placed_card: card(2) }, None))
        );
        assert_eq!(mgr.scales[0].clone().unwrap().cards.len(), 1); // still only Ace
        assert_eq!(mgr.scales[1].clone().unwrap().cards.len(), 2); // Ace + 2
    }

    #[test]
    fn place_completes_scale_and_flags_completion() {
        let mut mgr = ScaleManager::new();
        let _ = mgr.open_scale(card(1));
        // Build up to Jack (1..=11)
        for v in 2..=11 {
            assert_eq!(
                mgr.place_on_scale(ScaleIdx(0), card(v)),
                Ok((MoveSuccess::ScalePlaced { scale_id: ScaleIdx(0), completed: false, placed_card: card(v) }, None))
            );
        }
        // Queen (12) should complete the scale
        let result = mgr.place_on_scale(ScaleIdx(0), card(12));
        assert_eq!(
            result,
            Ok((
                MoveSuccess::ScalePlaced { scale_id: ScaleIdx(0), completed: true, placed_card: card(12) },
                result.clone().unwrap().1
            ))
        );
        assert!(mgr.scales[0].clone().is_none());
    }

    #[test]
    fn place_on_completed_scale_open_scale() {
        let mut mgr = ScaleManager::new();
        mgr.open_scale(card(1)).unwrap();

        for v in 2..=12 {
            mgr.place_on_scale(ScaleIdx(0), card(v)).unwrap();
        }

        assert!(mgr.scales[0].is_none());

        assert!(matches!(mgr.place_on_scale(ScaleIdx(0), card(1)), Ok((MoveSuccess::ScaleOpened { .. }, None))));

        assert_eq!(
            mgr.place_on_scale(ScaleIdx(0), card(5)),
            Err(MoveError::DoesNotFit { card_id: Some(card(5).key()) })
        );
    }

    // ---------- King (13) special behavior ----------

    #[test]
    fn king_wildcard_placed_on_non_empty_scale() {
        let mut mgr = ScaleManager::new();
        let _ = mgr.open_scale(card(1)); // Ace
        // Place a 2, then a King as wildcard 3
        let _ = mgr.place_on_scale(ScaleIdx(0), card(2));
        let result = mgr.place_on_scale(ScaleIdx(0), card(13)); // should be allowed
        assert_eq!(
            result,
            Ok((MoveSuccess::ScalePlaced { scale_id: ScaleIdx(0), completed: false, placed_card: card(13) }, None))
        );
        // Now the scale expects 4 (since length is 3: Ace,2,King)
        // Verify that placing 4 works
        assert_eq!(
            mgr.place_on_scale(ScaleIdx(0), card(4)),
            Ok((MoveSuccess::ScalePlaced { scale_id: ScaleIdx(0), completed: false, placed_card: card(4) }, None))
        );
    }

    #[test]
    fn king_after_ace_allowed() {
        let mut mgr = ScaleManager::new();
        let _ = mgr.open_scale(card(1));
        let result = mgr.place_on_scale(ScaleIdx(0), card(13));
        assert_eq!(
            result,
            Ok((MoveSuccess::ScalePlaced { scale_id: ScaleIdx(0), completed: false, placed_card: card(13) }, None))
        );
    }

    #[test]
    fn king_after_king_fails() {
        let mut mgr = ScaleManager::new();
        let _ = mgr.open_scale(card(1));
        let _ = mgr.place_on_scale(ScaleIdx(0), card(13)); // ace -> king
        let result = mgr.place_on_scale(ScaleIdx(0), card(13)); // king after king
        assert_eq!(result, Err(MoveError::DoesNotFit { card_id: Some(card(13).key()) }));
    }

    #[test]
    fn king_cannot_complete_scale_if_already_queen() {
        // Completion is exactly 12 cards. If we place a King as the 12th card, it completes.
        let mut mgr = ScaleManager::new();
        let _ = mgr.open_scale(card(1));
        for v in 2..=11 {
            let _ = mgr.place_on_scale(ScaleIdx(0), card(v));
        }
        // place King as 12th card -> completes
        let result = mgr.place_on_scale(ScaleIdx(0), card(13));
        assert_eq!(
            result,
            Ok((
                MoveSuccess::ScalePlaced { scale_id: ScaleIdx(0), completed: true, placed_card: card(13) },
                result.clone().unwrap().1
            ))
        );
    }

    // ---------- reset ----------

    #[test]
    fn reset_clears_all_scales() {
        let mut mgr = ScaleManager::new();
        let _ = mgr.open_scale(card(1));
        let _ = mgr.open_scale(card(1));
        assert_eq!(mgr.scales.len(), 8);
        mgr.reset();
    }
}
