//! What a client is shown. Every snapshot is built for one viewer, so hidden cards are
//! hidden in one place: a player sees their own hand, everyone else sees card backs.

use serde::Serialize;

use crate::ai::ladder::BotChoice;
use crate::core::{
    game::{board::PlayerBoard, card::Card, deck::DeckColor, scale::Scale, state::GameState},
    game_index::{ScaleIdx, StackIdx},
    player::{PlayerId, PlayerIdx},
};
use crate::infrastructure::{
    clock::UnixMs,
    room::{
        result::{GameResult, Score},
        settings::RoomSettings,
    },
};

const PERSONAL_PREVIEW_SIZE: usize = 7;
const DEALER_PREVIEW_SIZE: usize = 7;

/// Who the viewer is in this room. `seat` is null for a spectator.
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct You {
    pub player_id: PlayerId,
    pub seat: Option<PlayerIdx>,
}

/// Everything about a room, as one viewer may see it.
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct RoomView {
    pub settings: RoomSettings,
    /// The seat that may change the settings; `None` while nobody is seated.
    pub host: Option<PlayerIdx>,
    pub seats: [Option<SeatView>; 2],
    pub spectators: usize,
    /// Spectators asking for the free seat. Only shown to seated players.
    pub seat_requests: Vec<SeatRequestView>,
    /// The invite link's key, shown only to the host: `/join/{code}#k={key}` seats its holder.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, ts(optional))]
    pub invite_key: Option<String>,
    /// Who is watching, shown only to the host (so they can remove someone).
    pub watchers: Vec<SeatRequestView>,
    /// How the last game ended, until the next one starts.
    pub last_result: Option<GameResult>,
    pub score: Score,
    /// Recent chat lines this viewer may see, oldest first.
    pub chat: Vec<ChatLine>,
    #[serde(flatten)]
    pub phase: PhaseView,
}

/// A chat line. `seat` is null for a spectator.
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ChatLine {
    pub seat: Option<PlayerIdx>,
    pub name: String,
    pub text: String,
    pub at: UnixMs,
}

#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct SeatRequestView {
    pub player_id: PlayerId,
    pub name: String,
}

#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct SeatView {
    pub player_id: PlayerId,
    pub name: String,
    pub ready: bool,
    pub connected: bool,
    /// When a disconnected player loses the seat.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, ts(optional))]
    pub grace_until: Option<UnixMs>,
    /// Which bot sits here, if it is a bot. A bot is always connected and ready.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, ts(optional))]
    pub bot: Option<BotChoice>,
}

#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(tag = "phase", rename_all = "snake_case")]
pub enum PhaseView {
    Lobby,
    Countdown { starts_at: UnixMs },
    Playing { game: GameView },
}

#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct GameView {
    /// Indexed by seat.
    pub boards: Vec<BoardView>,
    pub scales: Vec<Option<Scale>>,
    pub dealer: DealerView,
    pub turn: TurnView,
}

#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
pub struct TurnView {
    pub seat: PlayerIdx,
    /// Counts up from 1, so an event for an older turn can be told apart.
    pub number: u32,
    pub ends_at: UnixMs,
}

/// Where a card is. Hand indexes are positions at the time of the move.
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(tag = "zone", rename_all = "snake_case")]
pub enum Zone {
    Dealer,
    Hand { seat: PlayerIdx, index: usize },
    Personal { seat: PlayerIdx },
    Side { seat: PlayerIdx, stack: StackIdx },
    Scale { scale: ScaleIdx },
}

#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct BoardView {
    pub seat: PlayerIdx,
    pub hand: Vec<CardView>,
    pub personal: PersonalPileView,
    pub side: [Vec<Card>; 4],
}

#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct PersonalPileView {
    pub count: usize,
    pub top: Option<Card>,
    /// The deck colours of the cards under the top one, nearest first.
    pub colors: Vec<DeckColor>,
}

#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct DealerView {
    pub count: usize,
    /// The deck colours of the next cards, nearest first.
    pub preview: Vec<DeckColor>,
    /// The cards of finished scales, oldest first: the last one is on top. Everyone saw them
    /// played. It empties when they are shuffled back under the draw pile.
    pub discard: Vec<Card>,
}

/// A card face up, or face down: a back only shows which deck the card is from.
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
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
pub fn game_view(game: &GameState, viewer: Option<PlayerIdx>, turn: TurnView) -> GameView {
    board_views(game, turn, |seat| viewer == Some(seat))
}

/// The board once the game is over: every hand face up, for everyone.
pub fn final_view(game: &GameState, turn: TurnView) -> GameView {
    board_views(game, turn, |_| true)
}

fn board_views(game: &GameState, turn: TurnView, hand_shown: impl Fn(PlayerIdx) -> bool) -> GameView {
    let mut boards: Vec<BoardView> =
        game.players().iter().map(|board| board_view(board, hand_shown(board.player_idx))).collect();
    boards.sort_by_key(|b| b.seat.as_usize());
    GameView { boards, scales: game.scale_manager().scales.to_vec(), dealer: dealer_view(game), turn }
}

pub fn dealer_view(game: &GameState) -> DealerView {
    DealerView {
        count: game.card_dealer().remaining(),
        preview: game.card_dealer().draw_pile.iter().rev().take(DEALER_PREVIEW_SIZE).map(|card| card.deck).collect(),
        discard: game.card_dealer().discard_pile.clone(),
    }
}

fn board_view(board: &PlayerBoard, own: bool) -> BoardView {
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
    use crate::core::game::{
        actions::Action,
        card::Suit,
        dealer::CardDealer,
        state::{Seconds, state_types::Seed},
    };
    use crate::core::game_index::HandIdx;

    const TURN: TurnView = TurnView { seat: PlayerIdx(0), number: 1, ends_at: 1_000 };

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
            board(
                0,
                vec![card(DeckColor::Red, 5)],
                vec![card(DeckColor::Red, 1), card(DeckColor::Blue, 2), card(DeckColor::Red, 3)],
            ),
        ];
        GameState::test_new(boards, PlayerIdx(0), dealer, Seconds(30))
    }

    fn hands(view: &GameView) -> Vec<Vec<CardView>> {
        view.boards.iter().map(|b| b.hand.clone()).collect()
    }

    #[test]
    fn a_player_sees_their_own_hand_and_the_backs_of_the_other() {
        let view = game_view(&game(), Some(PlayerIdx(0)), TURN);
        assert_eq!(
            hands(&view),
            vec![vec![CardView::Face(card(DeckColor::Red, 5))], vec![CardView::Back { deck: DeckColor::Blue }],]
        );
    }

    #[test]
    fn a_spectator_sees_only_backs() {
        let view = game_view(&game(), None, TURN);
        assert_eq!(
            hands(&view),
            vec![vec![CardView::Back { deck: DeckColor::Red }], vec![CardView::Back { deck: DeckColor::Blue }],]
        );
    }

    #[test]
    fn boards_are_in_seat_order_with_public_piles() {
        let view = game_view(&game(), None, TURN);
        assert_eq!(view.boards.iter().map(|b| b.seat).collect::<Vec<_>>(), vec![PlayerIdx(0), PlayerIdx(1)]);

        let personal = &view.boards[0].personal;
        assert_eq!(personal.count, 3);
        assert_eq!(personal.top, Some(card(DeckColor::Red, 3)));
        assert_eq!(personal.colors, vec![DeckColor::Blue, DeckColor::Red]);

        assert_eq!(view.dealer.count, 10);
        assert_eq!(view.dealer.preview[0], DeckColor::Red);
        assert_eq!(view.dealer.preview.len(), DEALER_PREVIEW_SIZE);
        assert_eq!(view.turn, TURN);
    }

    #[test]
    fn a_finished_scale_shows_in_the_discard_until_it_is_reshuffled() {
        let run: Vec<Card> = (1..=12).map(|value| card(DeckColor::Blue, value)).collect();
        let mut dealer = CardDealer::new(Seed(0));
        dealer.draw_pile.cards.truncate(10);
        // The 13 keeps the hand from emptying, so nothing is drawn until the next turn.
        let hand = [run.clone(), vec![card(DeckColor::Red, 13)]].concat();
        let boards =
            vec![board(0, hand, vec![card(DeckColor::Red, 1)]), board(1, vec![], vec![card(DeckColor::Red, 2)])];
        let mut game = GameState::test_new(boards, PlayerIdx(0), dealer, Seconds(30));
        let first = HandIdx(0);

        game.apply_move(PlayerIdx(0), Action::Draw).unwrap();
        game.apply_move(PlayerIdx(0), Action::OpenScale { hand_idx: first }).unwrap();
        for _ in 2..=12 {
            assert!(dealer_view(&game).discard.is_empty());
            game.apply_move(PlayerIdx(0), Action::PlayHand { hand_idx: first, scale_idx: ScaleIdx(0) }).unwrap();
        }
        assert_eq!(game_view(&game, Some(PlayerIdx(1)), TURN).dealer.discard, run);
        assert_eq!(game_view(&game, None, TURN).dealer.discard, run);

        // Only ten cards are left to draw, so the next draw shuffles the discard back in.
        game.apply_move(PlayerIdx(0), Action::MoveToSide { hand_idx: first, stack_idx: StackIdx(0) }).unwrap();
        game.apply_move(PlayerIdx(1), Action::Draw).unwrap();
        let after = dealer_view(&game);
        assert!(after.discard.is_empty());
        assert_eq!(after.count, 10 + 12 - 6, "a first hand is 6 cards");
    }

    #[test]
    fn zones_are_tagged() {
        let zone = Zone::Hand { seat: PlayerIdx(1), index: 2 };
        assert_eq!(serde_json::to_value(zone).unwrap(), json!({ "zone": "hand", "seat": 1, "index": 2 }));
        assert_eq!(serde_json::to_value(Zone::Dealer).unwrap(), json!({ "zone": "dealer" }));
    }

    #[test]
    fn a_card_back_is_only_its_deck() {
        assert_eq!(serde_json::to_value(CardView::Back { deck: DeckColor::Red }).unwrap(), json!({ "deck": "red" }));
    }
}
