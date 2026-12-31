//! Turns a successful move into the events that show it: each card that moved, in order,
//! then what changed around it.

use crate::core::{
    game::{
        actions::{Action, MoveSuccess, move_result::MoveResult},
        card::Card,
        state::GameState,
    },
    player::PlayerIdx,
};
use crate::infrastructure::{
    protocol::{
        server_event::ServerEvent,
        views::{CardView, Zone, dealer_view, personal_pile_view},
    },
    room::room::Room,
};

/// One card going from one place to another.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Move {
    pub from: Zone,
    pub to: Zone,
    pub card: Card,
}

impl Move {
    /// A card dealt into a hand is seen only by that hand's owner; every other move is public.
    pub fn seen_by(&self, viewer: Option<PlayerIdx>) -> CardView {
        match (self.from, self.to) {
            (Zone::Dealer, Zone::Hand { seat, .. }) if viewer != Some(seat) => CardView::back(&self.card),
            _ => CardView::Face(self.card),
        }
    }
}

/// Sends everyone the events for `seat`'s successful `action`, as each of them may see them.
pub fn announce(room: &Room, game: &GameState, seat: PlayerIdx, action: &Action, result: &MoveResult) {
    for mv in moves(game, seat, action, result) {
        room.send_views(|viewer| ServerEvent::CardMoved { from: mv.from, to: mv.to, card: mv.seen_by(viewer) });
        if mv.from == (Zone::Personal { seat }) {
            let pile = personal_pile_view(game.player(seat).expect("seated"));
            room.broadcast(&ServerEvent::PersonalPileUpdated { seat, pile });
        }
    }
    if let MoveSuccess::ScalePlaced { scale_id, completed: true, .. } = result.success {
        room.broadcast(&ServerEvent::ScaleCompleted { scale: scale_id });
    }
    if changes_dealer(result) {
        room.broadcast(&ServerEvent::DealerUpdated { dealer: dealer_view(game) });
    }
}

/// Whether a move drew cards or sent a finished scale to the discard.
fn changes_dealer(result: &MoveResult) -> bool {
    [&result.drawn_cards, &result.discarded_cards].into_iter().flatten().any(|cards| !cards.is_empty())
}

/// The cards `action` moved, in order: the card played (if any), then the cards drawn.
/// `game` is the state after the move.
pub fn moves(game: &GameState, seat: PlayerIdx, action: &Action, result: &MoveResult) -> Vec<Move> {
    let board = game.player(seat).expect("seated");
    let from = match *action {
        Action::Draw => None,
        Action::OpenScale { hand_idx } | Action::PlayHand { hand_idx, .. } | Action::MoveToSide { hand_idx, .. } => {
            Some(Zone::Hand { seat, index: hand_idx.as_usize() })
        }
        Action::PlayPersonal { .. } | Action::MovePersonalToSide { .. } => Some(Zone::Personal { seat }),
        Action::PlaySide { stack_idx, .. } => Some(Zone::Side { seat, stack: stack_idx }),
    };
    let to = match (&result.success, action) {
        (
            MoveSuccess::ScaleOpened { scale_id, placed_card } | MoveSuccess::ScalePlaced { scale_id, placed_card, .. },
            _,
        ) => Some((Zone::Scale { scale: *scale_id }, *placed_card)),
        (_, Action::MoveToSide { stack_idx, .. } | Action::MovePersonalToSide { stack_idx }) => {
            let top = board.side.get(stack_idx.as_usize()).and_then(|stack| stack.last());
            top.map(|card| (Zone::Side { seat, stack: *stack_idx }, *card))
        }
        _ => None,
    };

    let mut moves = vec![];
    if let (Some(from), Some((to, card))) = (from, to) {
        moves.push(Move { from, to, card });
    }
    // Drawn cards were added at the end of the hand.
    let drawn = result.drawn_cards.as_deref().unwrap_or_default();
    let first = board.hand.len() - drawn.len();
    for (i, card) in drawn.iter().enumerate() {
        moves.push(Move { from: Zone::Dealer, to: Zone::Hand { seat, index: first + i }, card: *card });
    }
    moves
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::game::{
        board::PlayerBoard,
        card::Suit,
        dealer::CardDealer,
        deck::DeckColor,
        state::{Seconds, state_types::Seed},
    };
    use crate::core::game_index::{HandIdx, ScaleIdx, StackIdx};

    fn card() -> Card {
        Card { deck: DeckColor::Red, suit: Suit::Hearts, value: 7 }
    }

    fn nth(value: u8) -> Card {
        Card { deck: DeckColor::Blue, suit: Suit::Clubs, value }
    }

    /// The state after a move: seat 0 holds `hand`, with `side_top` on side stack 1.
    fn after(hand: Vec<Card>, side_top: Option<Card>) -> GameState {
        let mut board = PlayerBoard::new(PlayerIdx(0), "A".into());
        board.hand = hand;
        board.side[1].extend(side_top);
        GameState::test_new(vec![board], PlayerIdx(0), CardDealer::new(Seed(0)), Seconds(30))
    }

    fn result(success: MoveSuccess, drawn: Option<Vec<Card>>) -> MoveResult {
        MoveResult { success, drawn_cards: drawn, discarded_cards: None }
    }

    const SEAT: PlayerIdx = PlayerIdx(0);

    #[test]
    fn playing_the_last_card_in_hand_moves_it_then_deals_a_new_hand() {
        let refill: Vec<Card> = (2..7).map(nth).collect();
        let placed = ScaleIdx(2);
        let success = MoveSuccess::ScalePlaced { scale_id: placed, completed: false, placed_card: card() };
        let action = Action::PlayHand { hand_idx: HandIdx(0), scale_idx: placed };

        let moves = moves(&after(refill.clone(), None), SEAT, &action, &result(success, Some(refill.clone())));

        assert_eq!(
            moves[0],
            Move { from: Zone::Hand { seat: SEAT, index: 0 }, to: Zone::Scale { scale: placed }, card: card() }
        );
        let dealt: Vec<_> = moves[1..].iter().map(|m| (m.from, m.to, m.card)).collect();
        let expected: Vec<_> =
            refill.iter().enumerate().map(|(i, c)| (Zone::Dealer, Zone::Hand { seat: SEAT, index: i }, *c)).collect();
        assert_eq!(dealt, expected);
    }

    #[test]
    fn the_dealer_changes_when_cards_are_drawn_or_discarded() {
        let placed = |drawn, discarded_cards| MoveResult { discarded_cards, ..result(MoveSuccess::Success, drawn) };
        assert!(changes_dealer(&placed(Some(vec![card()]), None)));
        assert!(changes_dealer(&placed(None, Some(vec![card()]))));
        assert!(!changes_dealer(&placed(Some(vec![]), None)));
        assert!(!changes_dealer(&placed(None, None)));
    }

    #[test]
    fn drawing_adds_to_the_end_of_the_hand() {
        let hand: Vec<Card> = (1..7).map(nth).collect(); // 4 kept + 2 drawn
        let drawn = hand[4..].to_vec();
        let moves = moves(&after(hand, None), SEAT, &Action::Draw, &result(MoveSuccess::Success, Some(drawn)));
        let to: Vec<_> = moves.iter().map(|m| m.to).collect();
        assert_eq!(to, vec![Zone::Hand { seat: SEAT, index: 4 }, Zone::Hand { seat: SEAT, index: 5 }]);
    }

    #[test]
    fn moving_to_a_side_stack_shows_the_card_on_top_of_it() {
        let action = Action::MoveToSide { hand_idx: HandIdx(3), stack_idx: StackIdx(1) };
        let moves = moves(&after(vec![], Some(card())), SEAT, &action, &result(MoveSuccess::TurnEnded, None));
        assert_eq!(
            moves,
            vec![Move {
                from: Zone::Hand { seat: SEAT, index: 3 },
                to: Zone::Side { seat: SEAT, stack: StackIdx(1) },
                card: card(),
            }]
        );
    }

    #[test]
    fn a_personal_card_opens_a_scale() {
        let success = MoveSuccess::ScaleOpened { scale_id: ScaleIdx(0), placed_card: card() };
        let action = Action::PlayPersonal { scale_idx: ScaleIdx(5) };
        let moves = moves(&after(vec![nth(2)], None), SEAT, &action, &result(success, Some(vec![])));
        assert_eq!(
            moves,
            vec![Move { from: Zone::Personal { seat: SEAT }, to: Zone::Scale { scale: ScaleIdx(0) }, card: card() }]
        );
    }

    #[test]
    fn a_dealt_card_is_face_up_only_for_its_owner() {
        let dealt = Move { from: Zone::Dealer, to: Zone::Hand { seat: PlayerIdx(1), index: 0 }, card: card() };
        assert_eq!(dealt.seen_by(Some(PlayerIdx(1))), CardView::Face(card()));
        assert_eq!(dealt.seen_by(Some(PlayerIdx(0))), CardView::Back { deck: DeckColor::Red });
        assert_eq!(dealt.seen_by(None), CardView::Back { deck: DeckColor::Red });
    }

    #[test]
    fn a_played_card_is_face_up_for_everyone() {
        let played = Move {
            from: Zone::Hand { seat: PlayerIdx(1), index: 3 },
            to: Zone::Side { seat: PlayerIdx(1), stack: StackIdx(0) },
            card: card(),
        };
        assert_eq!(played.seen_by(None), CardView::Face(card()));
    }
}
