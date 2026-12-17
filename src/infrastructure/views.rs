//! What a client is shown. Every snapshot is built for one viewer, so hidden cards are
//! hidden in one place: a player sees their own hand, everyone else sees card backs.

use serde::Serialize;

use crate::core::{
    game::{board::PlayerBoard, card::Card, deck::DeckColor, scale::Scale, state::{GameState, Seconds}},
    player::{PlayerId, PlayerIdx},
};
use crate::infrastructure::clock::UnixMs;

const PERSONAL_PREVIEW_SIZE: usize = 7;
const DEALER_PREVIEW_SIZE: usize = 7;

/// Who the viewer is in this room. `seat` is null for a spectator.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct You {
    pub player_id: PlayerId,
    pub seat: Option<PlayerIdx>,
}

/// Everything about a room, as one viewer may see it.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct RoomView {
    pub settings: SettingsView,
    pub seats: [Option<SeatView>; 2],
    pub spectators: usize,
    #[serde(flatten)]
    pub phase: PhaseView,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct SettingsView {
    pub turn_seconds: Seconds,
    pub allow_spectators: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct SeatView {
    pub name: String,
    pub ready: bool,
    pub connected: bool,
    /// When a disconnected player loses the seat.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub grace_until: Option<UnixMs>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(tag = "phase", rename_all = "snake_case")]
pub enum PhaseView {
    Lobby,
    Countdown { starts_at: UnixMs },
    Playing { game: GameView },
    Over { winner: PlayerIdx, reason: String, rematch: [bool; 2] },
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct GameView {
    /// Indexed by seat.
    pub boards: Vec<BoardView>,
    pub scales: Vec<Option<Scale>>,
    pub dealer: DealerView,
    pub turn: PlayerIdx,
    pub turn_seconds_remaining: Seconds,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct BoardView {
    pub seat: PlayerIdx,
    pub hand: Vec<CardView>,
    pub personal: PersonalPileView,
    pub side: [Vec<Card>; 4],
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct PersonalPileView {
    pub count: usize,
    pub top: Option<Card>,
    /// The deck colours of the cards under the top one, nearest first.
    pub colors: Vec<DeckColor>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct DealerView {
    pub count: usize,
    /// The deck colours of the next cards, nearest first.
    pub preview: Vec<DeckColor>,
}

/// A card face up, or face down: a back only shows which deck the card is from.
#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(untagged)]
pub enum CardView {
    Face(Card),
    Back { deck: DeckColor },
}

impl CardView {
    pub fn back(card: &Card) -> Self {
        Self::Back { deck: card.deck }
    }
}

/// The game as `viewer` sees it: `None` is a spectator.
pub fn game_view(game: &GameState, viewer: Option<PlayerIdx>, turn_seconds_remaining: Seconds) -> GameView {
    let mut boards: Vec<BoardView> = game.players().iter().map(|board| board_view(board, viewer)).collect();
    boards.sort_by_key(|b| b.seat.as_usize());
    let draw_pile = &game.card_dealer().draw_pile;
    GameView {
        boards,
        scales: game.scale_manager().scales.to_vec(),
        dealer: DealerView {
            count: game.card_dealer().remaining(),
            preview: draw_pile.iter().rev().take(DEALER_PREVIEW_SIZE).map(|card| card.deck).collect(),
        },
        turn: game.current_turn(),
        turn_seconds_remaining,
    }
}

fn board_view(board: &PlayerBoard, viewer: Option<PlayerIdx>) -> BoardView {
    let own = viewer == Some(board.player_idx);
    BoardView {
        seat: board.player_idx,
        hand: board.hand.iter().map(|card| if own { CardView::Face(*card) } else { CardView::back(card) }).collect(),
        personal: personal_pile_view(board),
        side: board.side.clone(),
    }
}

pub fn personal_pile_view(board: &PlayerBoard) -> PersonalPileView {
    PersonalPileView {
        count: board.personal.len(),
        top: board.personal_top().cloned(),
        colors: board.personal.iter().rev().skip(1).take(PERSONAL_PREVIEW_SIZE).map(|card| card.deck).collect(),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::core::game::{card::Suit, dealer::CardDealer, state::state_types::Seed};

    fn card(deck: DeckColor, value: u8) -> Card {
        Card { deck, suit: Suit::Clubs, value }
    }

    fn board(seat: usize, hand: Vec<Card>, personal: Vec<Card>) -> PlayerBoard {
        let mut board = PlayerBoard::new(PlayerIdx(seat), format!("P{seat}"));
        board.hand = hand;
        board.set_personal(personal);
        board
    }

    /// Seat 0 holds a red 5, seat 1 a blue 9. The draw pile has 10 cards, a red one on top.
    fn game() -> GameState {
        let mut dealer = CardDealer::new(Seed(0));
        let mut pile = vec![card(DeckColor::Blue, 1); 9];
        pile.push(card(DeckColor::Red, 2));
        dealer.draw_pile.cards = pile;
        let boards = vec![
            board(1, vec![card(DeckColor::Blue, 9)], vec![]),
            board(0, vec![card(DeckColor::Red, 5)], vec![card(DeckColor::Red, 1), card(DeckColor::Blue, 2), card(DeckColor::Red, 3)]),
        ];
        GameState::test_new(boards, PlayerIdx(0), dealer, Seconds(30))
    }

    fn hands(view: &GameView) -> Vec<Vec<CardView>> {
        view.boards.iter().map(|b| b.hand.clone()).collect()
    }

    #[test]
    fn a_player_sees_their_own_hand_and_the_backs_of_the_other() {
        let view = game_view(&game(), Some(PlayerIdx(0)), Seconds(30));
        assert_eq!(hands(&view), vec![
            vec![CardView::Face(card(DeckColor::Red, 5))],
            vec![CardView::Back { deck: DeckColor::Blue }],
        ]);
    }

    #[test]
    fn a_spectator_sees_only_backs() {
        let view = game_view(&game(), None, Seconds(30));
        assert_eq!(hands(&view), vec![
            vec![CardView::Back { deck: DeckColor::Red }],
            vec![CardView::Back { deck: DeckColor::Blue }],
        ]);
    }

    #[test]
    fn boards_are_in_seat_order_with_public_piles() {
        let view = game_view(&game(), None, Seconds(12));
        assert_eq!(view.boards.iter().map(|b| b.seat).collect::<Vec<_>>(), vec![PlayerIdx(0), PlayerIdx(1)]);

        let personal = &view.boards[0].personal;
        assert_eq!(personal.count, 3);
        assert_eq!(personal.top, Some(card(DeckColor::Red, 3)));
        assert_eq!(personal.colors, vec![DeckColor::Blue, DeckColor::Red]);

        assert_eq!(view.dealer.count, 10);
        assert_eq!(view.dealer.preview[0], DeckColor::Red);
        assert_eq!(view.dealer.preview.len(), DEALER_PREVIEW_SIZE);
        assert_eq!((view.turn, view.turn_seconds_remaining), (PlayerIdx(0), Seconds(12)));
    }

    #[test]
    fn a_card_back_is_only_its_deck() {
        assert_eq!(serde_json::to_value(CardView::Back { deck: DeckColor::Red }).unwrap(), json!({ "deck": "red" }));
    }
}
