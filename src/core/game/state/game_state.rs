use serde::{Deserialize, Serialize};

use crate::core::{
    game::{
        actions::{Action, IndexKind, MoveError, MoveSuccess, TurnPhase, move_result::MoveResult},
        board::PlayerBoard,
        card::Card,
        dealer::CardDealer,
        scale::ScaleManager,
        state::state_types::Seed,
    },
    game_index::ScaleIdx,
    player::{PlayerId, PlayerIdx},
};

const PLAYERS: usize = 2;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum GamePhase {
    Playing,
    Finished,
}

/// What [`GameState::pass_if_stuck`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Passed {
    /// The player can play.
    No,
    /// They could do nothing, so it is the other player's turn.
    Skipped,
    /// Neither player can do anything: a draw.
    NoMovesLeft,
}

#[derive(Debug)]
pub struct GameState {
    phase: GamePhase,
    players: Vec<PlayerBoard>,
    card_dealer: CardDealer,
    scale_manager: ScaleManager,
    current_turn: PlayerIdx,
    turn_phase: TurnPhase,
    seed: Seed,
    /// The hand size refills go back up to.
    hand_count: usize,
}

impl GameState {
    /// Shuffles and deals a new game, ready for the first turn.
    pub fn new(seed: Seed, personal_count: usize, hand_count: usize) -> Self {
        let mut card_dealer = CardDealer::new(seed);
        let (personal_piles, hands) = card_dealer.deal_initial(PLAYERS, personal_count, hand_count);
        let players = personal_piles
            .into_iter()
            .zip(hands)
            .enumerate()
            .map(|(i, (personal, hand))| PlayerBoard {
                personal,
                hand,
                ..PlayerBoard::new(PlayerIdx(i), String::new())
            })
            .collect();

        Self {
            phase: GamePhase::Playing,
            players,
            card_dealer,
            scale_manager: ScaleManager::new(),
            // Even seed: player 0 starts. Odd seed: player 1 starts.
            current_turn: PlayerIdx((seed.0 & 1) as usize),
            turn_phase: TurnPhase::Draw,
            seed,
            hand_count,
        }
    }

    /// A game in progress with exactly these boards and dealer, for tests.
    #[cfg(test)]
    pub fn test_new(players: Vec<PlayerBoard>, current_turn: PlayerIdx, card_dealer: CardDealer) -> Self {
        Self {
            phase: GamePhase::Playing,
            players,
            card_dealer,
            scale_manager: ScaleManager::new(),
            current_turn,
            turn_phase: TurnPhase::Draw,
            seed: Seed(0),
            hand_count: crate::core::game::board::player_board::NORMAL_HAND_SIZE,
        }
    }

    // ── Read access ───────────────────────────────────────────

    pub fn players(&self) -> &[PlayerBoard] {
        &self.players
    }

    /// The shuffle. Secret while the game runs: it tells every card.
    pub fn seed(&self) -> Seed {
        self.seed
    }

    /// Whether someone won or neither can play. A game whose player left is not over here.
    pub fn is_over(&self) -> bool {
        self.phase == GamePhase::Finished
    }

    pub fn current_turn(&self) -> PlayerIdx {
        self.current_turn
    }

    /// Whether the player whose turn it is still has to draw.
    pub fn turn_phase(&self) -> TurnPhase {
        self.turn_phase
    }

    /// The hand size refills go back up to.
    pub fn hand_count(&self) -> usize {
        self.hand_count
    }

    pub fn card_dealer(&self) -> &CardDealer {
        &self.card_dealer
    }

    pub fn scale_manager(&self) -> &ScaleManager {
        &self.scale_manager
    }

    pub fn player(&self, idx: PlayerIdx) -> Option<&PlayerBoard> {
        self.players.iter().find(|p| p.player_idx == idx)
    }

    /// Whether `seat` can do nothing at all: an empty hand that can't be refilled, and no
    /// card on top of their personal pile or side stacks that fits a scale (or, for a King
    /// on the personal pile, could go to a side stack). Only a hand card ends a turn, so a
    /// stuck player could never end theirs. The rules are unchanged; this only reads them.
    pub fn is_stuck(&self, seat: PlayerIdx) -> bool {
        let Some(board) = self.player(seat) else {
            return false;
        };
        if !board.hand.is_empty() || !self.card_dealer.is_out() {
            return false;
        }
        if board.personal_top().is_some_and(|card| card.is_king()) {
            return false;
        }
        let mut tops = board.personal_top().into_iter().chain(board.side.iter().filter_map(|stack| stack.last()));
        !tops.any(|card| self.scale_manager.fits_anywhere(card))
    }

    // ── Setting up ────────────────────────────────────────────

    /// Links a connected player to the board at `player_idx`.
    pub fn assign_player(&mut self, player_idx: PlayerIdx, player_id: PlayerId, username: String) {
        if let Some(board) = self.players.iter_mut().find(|b| b.player_idx == player_idx) {
            board.player_id = Some(player_id);
            board.username = username;
        }
    }

    /// Chooses who plays first, instead of the seed. Call it before the first move.
    pub fn set_first_turn(&mut self, seat: PlayerIdx) {
        self.current_turn = seat;
    }

    // ── Playing ───────────────────────────────────────────────

    pub fn advance_turn(&mut self) -> PlayerIdx {
        assert_eq!(self.phase, GamePhase::Playing, "Cannot advance turn: not playing");
        let current_raw = self.current_turn.0;
        let next_raw = (current_raw + 1) % self.players.len();
        self.current_turn = PlayerIdx(next_raw);
        self.turn_phase = TurnPhase::Draw;
        self.players[next_raw].player_idx
    }

    /// Skips a player who can do nothing at all. If the other one can't either, nothing can
    /// ever change: a draw. Call it after every move and every turn lost to the clock.
    pub fn pass_if_stuck(&mut self) -> Passed {
        if self.phase != GamePhase::Playing || !self.is_stuck(self.current_turn) {
            return Passed::No;
        }
        self.advance_turn();
        if self.is_stuck(self.current_turn) {
            self.phase = GamePhase::Finished;
            return Passed::NoMovesLeft;
        }
        Passed::Skipped
    }

    /// Draws until the hand of the board at `idx` has `size` cards, or no card is left.
    fn draw_up_to(&mut self, idx: usize, size: usize) -> Vec<Card> {
        let mut drawn = vec![];
        while self.players[idx].hand_len() < size
            && let Some(card) = self.card_dealer.draw_one()
        {
            drawn.push(self.players[idx].draw_to_hand(card));
        }
        drawn
    }

    /// The end of every play that doesn't end the turn: a completed scale goes to the discard
    /// pile, and an emptied hand is refilled.
    fn finish_play(&mut self, idx: usize, success: MoveSuccess, discarded_cards: Option<Vec<Card>>) -> MoveResult {
        if let Some(cards) = &discarded_cards {
            self.card_dealer.return_to_discard(cards.iter().copied());
        }
        let drawn = if self.players[idx].hand.is_empty() { self.draw_up_to(idx, self.hand_count) } else { vec![] };
        MoveResult { success, drawn_cards: Some(drawn), discarded_cards }
    }

    /// Plays `card` on `scale`, or on the first free one if it is `None`. Only if it fits does
    /// `take` remove it from where it was.
    fn play(
        &mut self,
        idx: usize,
        card: Card,
        scale: Option<ScaleIdx>,
        take: impl FnOnce(&mut PlayerBoard) -> Option<Card>,
    ) -> Result<MoveResult, MoveError> {
        let (success, discarded) = match scale {
            Some(scale) => self.scale_manager.place_on_scale(scale, card)?,
            None => (self.scale_manager.open_scale(card)?, None),
        };
        take(&mut self.players[idx]);
        Ok(self.finish_play(idx, success, discarded))
    }

    /// Applies an action of a player. If it is refused, nothing changes.
    pub fn apply_move(&mut self, player_idx: PlayerIdx, action: Action) -> Result<MoveResult, MoveError> {
        let idx = self.players.iter().position(|p| p.player_idx == player_idx).ok_or(MoveError::NotAllowed)?;

        if self.phase != GamePhase::Playing {
            return Err(MoveError::NotAllowed);
        }

        if player_idx != self.current_turn {
            return Err(MoveError::NotYourTurn);
        }

        let needed_phase = if action == Action::Draw { TurnPhase::Draw } else { TurnPhase::Play };
        if self.turn_phase != needed_phase {
            return Err(MoveError::NotAllowed);
        }

        let board = &mut self.players[idx];
        match action {
            Action::Draw => {
                // At least one card, even with a full hand.
                let size = self.hand_count.max(board.hand_len() + 1);
                let drawn = self.draw_up_to(idx, size);
                self.turn_phase = TurnPhase::Play;
                Ok(MoveResult { success: MoveSuccess::Success, drawn_cards: Some(drawn), discarded_cards: None })
            }

            Action::OpenScale { hand_idx } => {
                let card = board.hand_card(hand_idx).ok_or(MoveError::no_card(IndexKind::HandIdx))?;
                self.play(idx, card, None, |board| board.take_from_hand(hand_idx.as_usize()))
            }

            Action::PlayHand { hand_idx, scale_idx } => {
                let card = board.hand_card(hand_idx).ok_or(MoveError::no_card(IndexKind::HandIdx))?;
                self.play(idx, card, Some(scale_idx), |board| board.take_from_hand(hand_idx.as_usize()))
            }

            Action::PlayPersonal { scale_idx } => {
                let card = *board.personal_top().ok_or(MoveError::no_card(IndexKind::Personal))?;
                // An Ace from the personal pile opens the first free scale.
                let scale = (!card.is_ace()).then_some(scale_idx);
                self.play(idx, card, scale, PlayerBoard::pop_personal)
            }

            Action::PlaySide { stack_idx, scale_idx } => {
                let card = board.side_top(stack_idx).ok_or(MoveError::no_card(IndexKind::Stack))?;
                self.play(idx, card, Some(scale_idx), |board| board.take_from_side(stack_idx))
            }

            Action::MoveToSide { hand_idx, stack_idx } => {
                let card = board.hand_card(hand_idx).ok_or(MoveError::no_card(IndexKind::HandIdx))?;
                if !board.place_on_side(stack_idx, card) {
                    return Err(MoveError::no_stack(&card));
                }
                board.take_from_hand(hand_idx.as_usize());

                let success = if board.has_won() {
                    self.phase = GamePhase::Finished;
                    MoveSuccess::GameWon { winner_idx: player_idx }
                } else {
                    self.advance_turn();
                    MoveSuccess::TurnEnded
                };
                Ok(MoveResult { success, drawn_cards: None, discarded_cards: None })
            }

            Action::MovePersonalToSide { stack_idx } => {
                let king = *board.personal_top().filter(|card| card.is_king()).ok_or(MoveError::NotAllowed)?;
                if !board.place_on_side(stack_idx, king) {
                    return Err(MoveError::no_stack(&king));
                }
                board.pop_personal();
                Ok(self.finish_play(idx, MoveSuccess::Success, None))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::game::{
        actions::{Action, MoveError, MoveSuccess, TurnPhase},
        card::{Card, Suit},
        deck::DeckColor,
        scale::Scale,
    };

    use crate::core::game_index::{HandIdx, ScaleIdx, StackIdx};
    use crate::core::player::PlayerIdx;

    // ── Helpers ─────────────────────────────────────────────────

    fn make_game() -> GameState {
        GameState::new(Seed(0), 13, 5)
    }

    fn hand_len(gs: &GameState, idx: usize) -> usize {
        gs.players[idx].hand.len()
    }

    fn personal_len(gs: &GameState, idx: usize) -> usize {
        gs.players[idx].personal.len()
    }

    fn current_turn_player(gs: &GameState) -> PlayerIdx {
        gs.current_turn
    }

    fn card(value: u8) -> Card {
        Card { suit: Suit::Hearts, value, deck: DeckColor::Red }
    }

    // ── Initialization & player management ───────────────────
    #[test]
    fn a_new_game_is_dealt_and_ready_to_play() {
        let gs = make_game();

        assert_eq!(gs.players.iter().map(|p| p.player_idx).collect::<Vec<_>>(), [PlayerIdx(0), PlayerIdx(1)]);
        for p in &gs.players {
            assert_eq!(p.personal.len(), 13);
            assert_eq!(p.hand.len(), 5);
            assert!(p.side.iter().all(|s| s.is_empty()));
        }
        assert_eq!(gs.phase, GamePhase::Playing);
        assert_eq!(gs.turn_phase, TurnPhase::Draw);
        assert_eq!(current_turn_player(&gs), PlayerIdx(0));
    }

    #[test]
    fn a_game_keeps_the_deal_sizes_it_was_made_with() {
        let gs = GameState::new(Seed(7), 10, 4);
        for p in &gs.players {
            assert_eq!(p.personal.len(), 10);
            assert_eq!(p.hand.len(), 4);
        }
    }

    /// Seat 0 with an empty hand, nothing to draw, no scale open, and a 5 on its personal pile.
    fn stuck_game() -> GameState {
        let mut gs = make_game();
        gs.card_dealer.draw_pile.cards.clear();
        gs.card_dealer.discard_pile.clear();
        gs.players[0].hand.clear();
        gs.players[0].set_personal(vec![card(5)]);
        gs
    }

    #[test]
    fn a_player_with_nothing_to_do_is_stuck() {
        let gs = stuck_game();
        assert!(gs.is_stuck(PlayerIdx(0)));
        assert!(!gs.is_stuck(PlayerIdx(1)), "seat 1 still has a hand");
    }

    #[test]
    fn a_card_that_still_fits_somewhere_means_not_stuck() {
        let mut gs = stuck_game();
        gs.players[0].side[2].push(card(1)); // an Ace opens a scale
        assert!(!gs.is_stuck(PlayerIdx(0)));

        let mut gs = stuck_game();
        gs.players[0].set_personal(vec![card(13)]); // a King can go to a side stack
        assert!(!gs.is_stuck(PlayerIdx(0)));

        let mut gs = stuck_game();
        gs.card_dealer.discard_pile.push(card(9)); // the discard refills the draw pile
        assert!(!gs.is_stuck(PlayerIdx(0)));
    }

    #[test]
    fn a_stuck_player_is_skipped() {
        let mut gs = stuck_game();
        assert_eq!(gs.pass_if_stuck(), Passed::Skipped);
        assert_eq!((gs.current_turn, gs.turn_phase), (PlayerIdx(1), TurnPhase::Draw));
        assert_eq!(gs.pass_if_stuck(), Passed::No, "seat 1 still has a hand");
        assert_eq!(gs.current_turn, PlayerIdx(1));
    }

    #[test]
    fn when_both_players_are_stuck_the_game_is_over() {
        let mut gs = stuck_game();
        gs.players[1].hand.clear();
        gs.players[1].set_personal(vec![card(5)]);
        assert_eq!(gs.pass_if_stuck(), Passed::NoMovesLeft);
        assert_eq!(gs.phase, GamePhase::Finished);
        assert_eq!(gs.apply_move(PlayerIdx(1), Action::Draw).unwrap_err(), MoveError::NotAllowed);
        assert_eq!(gs.pass_if_stuck(), Passed::No);
    }

    #[test]
    fn the_first_turn_can_be_given_to_either_seat() {
        let mut gs = GameState::new(Seed(42), 13, 5);
        gs.set_first_turn(PlayerIdx(1));
        assert_eq!(current_turn_player(&gs), PlayerIdx(1));
    }

    #[test]
    fn seed_parity_decides_starter() {
        for (seed, starter) in [(42, PlayerIdx(0)), (7, PlayerIdx(1))] {
            let gs = GameState::new(Seed(seed), 13, 5);
            assert_eq!(gs.current_turn, starter, "seed {seed}");
        }
    }

    // ── Turn / phase helpers ─────────────────────────────────
    #[test]
    fn not_your_turn_rejected() {
        let mut gs = make_game();
        gs.current_turn = PlayerIdx(0);

        let result = gs.apply_move(PlayerIdx(1), Action::Draw);
        assert_eq!(result, Err(MoveError::NotYourTurn));
    }

    #[test]
    fn a_finished_game_takes_no_more_moves() {
        let mut gs = make_game();
        gs.phase = GamePhase::Finished;
        let result = gs.apply_move(PlayerIdx(0), Action::Draw);
        assert_eq!(result, Err(MoveError::NotAllowed));
    }

    // ── Draw action ──────────────────────────────────────────
    #[test]
    fn draw_in_draw_phase_works() {
        let mut gs = make_game();
        gs.current_turn = PlayerIdx(0);

        let player_idx = current_turn_player(&gs);
        let initial_hand = hand_len(&gs, 0);
        let result = gs.apply_move(player_idx, Action::Draw);

        assert!(result.is_ok());

        let move_result = result.unwrap();

        assert_eq!(move_result.success, MoveSuccess::Success);
        assert!(move_result.discarded_cards.is_none());
        assert!(move_result.drawn_cards.is_some());

        assert_eq!(initial_hand, 5);
        assert!(hand_len(&gs, 0) >= 6);
        assert_eq!(gs.turn_phase, TurnPhase::Play);
    }

    #[test]
    fn draw_in_play_phase_rejected() {
        let mut gs = make_game();
        gs.turn_phase = TurnPhase::Play;
        let result = gs.apply_move(current_turn_player(&gs), Action::Draw);
        assert_eq!(result, Err(MoveError::NotAllowed));
    }

    #[test]
    fn draw_with_empty_deck_still_succeeds() {
        let mut gs = make_game();
        gs.current_turn = PlayerIdx(0);

        while gs.card_dealer.remaining() > 0 {
            gs.card_dealer.draw_one();
        }
        let result = gs.apply_move(PlayerIdx(0), Action::Draw).unwrap();

        assert_eq!(result.success, MoveSuccess::Success);
        assert!(result.discarded_cards.is_none());
        assert_eq!(gs.turn_phase, TurnPhase::Play);
    }

    // ── OpenScale action ─────────────────────────────────────
    #[test]
    fn open_scale_with_ace() {
        let mut gs = make_game();
        gs.current_turn = PlayerIdx(0);

        let _ = gs.apply_move(PlayerIdx(0), Action::Draw);
        gs.players[0].hand[0] = Card { suit: Suit::Hearts, value: 1, deck: DeckColor::Red };
        let hand_size_before = hand_len(&gs, 0);
        let result = gs.apply_move(PlayerIdx(0), Action::OpenScale { hand_idx: HandIdx(0) });
        assert_eq!(
            result,
            Ok(MoveResult {
                success: MoveSuccess::ScaleOpened { scale_id: ScaleIdx(0), placed_card: card(1) },
                drawn_cards: Some(vec![]),
                discarded_cards: None,
            })
        );
        assert_eq!(gs.scale_manager.scales.len(), 8);
        assert_eq!(hand_len(&gs, 0), hand_size_before - 1);
    }

    #[test]
    fn open_scale_with_non_ace_rejected() {
        let mut gs = make_game();
        gs.current_turn = PlayerIdx(0);

        let _ = gs.apply_move(PlayerIdx(0), Action::Draw);
        gs.players[0].hand[0] = Card { suit: Suit::Hearts, value: 5, deck: DeckColor::Red };
        let result = gs.apply_move(PlayerIdx(0), Action::OpenScale { hand_idx: HandIdx(0) });
        assert_eq!(result, Err(MoveError::DoesNotFit { card_id: Some("red-hearts-5".into()) }));
        assert_eq!(hand_len(&gs, 0), 6);
    }

    // ─── Scale (borrow a Scale by id) ─────────────────────────────────────

    // ── can_place_on_scale ──────────────────────────────────────

    // ── PlayHand action ──────────────────────────────────────
    #[test]
    fn play_hand_valid() {
        let mut gs = make_game();
        gs.current_turn = PlayerIdx(0);

        let _ = gs.apply_move(PlayerIdx(0), Action::Draw);

        gs.players[0].hand[0] = card(1);
        let _ = gs.apply_move(PlayerIdx(0), Action::OpenScale { hand_idx: HandIdx(0) });

        gs.players[0].hand[0] = card(2);

        let result =
            gs.apply_move(PlayerIdx(0), Action::PlayHand { hand_idx: HandIdx(0), scale_idx: ScaleIdx(0) }).unwrap();

        assert_eq!(
            result.success,
            MoveSuccess::ScalePlaced { scale_id: ScaleIdx(0), completed: false, placed_card: card(2) }
        );

        assert_eq!(result.discarded_cards, None);
        assert_eq!(hand_len(&gs, 0), 4);
    }

    #[test]
    fn play_hand_invalid_scale() {
        let mut gs = make_game();
        gs.current_turn = PlayerIdx(0);

        let _ = gs.apply_move(PlayerIdx(0), Action::Draw);
        let result = gs.apply_move(PlayerIdx(0), Action::PlayHand { hand_idx: HandIdx(0), scale_idx: ScaleIdx(99) });
        assert!(matches!(result, Err(MoveError::DoesNotFit { .. })));
        assert_eq!(hand_len(&gs, 0), 6);
    }

    // ───── Player (getter by player_idx) ──────────────────────────────────

    // ── PlayPersonal action ──────────────────────────────────
    #[test]
    fn play_personal_to_scale() {
        let mut gs = make_game();
        gs.current_turn = PlayerIdx(0);

        let _ = gs.apply_move(PlayerIdx(0), Action::Draw);
        gs.players[0].personal[12] = Card { suit: Suit::Hearts, value: 2, deck: DeckColor::Red };
        let mut scale = Scale::new(ScaleIdx(0));
        scale.push(Card { suit: Suit::Hearts, value: 1, deck: DeckColor::Red }).unwrap();
        gs.scale_manager.scales[0] = Some(scale);
        let result = gs.apply_move(PlayerIdx(0), Action::PlayPersonal { scale_idx: ScaleIdx(0) });
        let move_result = result.unwrap();

        assert_eq!(
            move_result.success,
            MoveSuccess::ScalePlaced { scale_id: ScaleIdx(0), completed: false, placed_card: card(2) }
        );

        assert!(move_result.discarded_cards.is_none());
        assert_eq!(personal_len(&gs, 0), 12);
    }

    // ── PlaySide action ──────────────────────────────────────
    #[test]
    fn play_side_to_scale() {
        let mut gs = make_game();
        gs.current_turn = PlayerIdx(0);

        let _ = gs.apply_move(PlayerIdx(0), Action::Draw);
        gs.players[0].side[0].push(card(2));
        let mut scale = Scale::new(ScaleIdx(0));
        scale.push(Card { suit: Suit::Hearts, value: 1, deck: DeckColor::Red }).unwrap();
        gs.scale_manager.scales[0] = Some(scale);
        let result = gs.apply_move(PlayerIdx(0), Action::PlaySide { stack_idx: StackIdx(0), scale_idx: ScaleIdx(0) });
        assert_eq!(
            result,
            Ok(MoveResult {
                success: MoveSuccess::ScalePlaced { scale_id: ScaleIdx(0), completed: false, placed_card: card(2) },
                drawn_cards: Some(vec![]),
                discarded_cards: None,
            })
        );
        assert!(gs.players[0].side[0].is_empty());
    }

    #[test]
    fn play_side_that_does_not_fit_returns_card_to_side() {
        let mut gs = make_game();
        let _ = gs.apply_move(PlayerIdx(0), Action::Draw);
        gs.players[0].side[1].push(card(5));
        let hand_before = gs.players[0].hand.clone();

        // No scale is open, so a 5 cannot be placed.
        let result = gs.apply_move(PlayerIdx(0), Action::PlaySide { stack_idx: StackIdx(1), scale_idx: ScaleIdx(0) });

        assert!(matches!(result, Err(MoveError::DoesNotFit { .. })));
        assert_eq!(gs.players[0].side[1], vec![card(5)]);
        assert_eq!(gs.players[0].hand, hand_before);
    }

    #[test]
    fn open_scale_with_no_free_slot_keeps_card_in_hand() {
        let mut gs = make_game();
        let _ = gs.apply_move(PlayerIdx(0), Action::Draw);
        for i in 0..8 {
            gs.scale_manager.open_scale(card(1)).unwrap_or_else(|_| panic!("slot {i}"));
        }
        gs.players[0].hand[0] = card(1);
        let hand_before = gs.players[0].hand.clone();

        let result = gs.apply_move(PlayerIdx(0), Action::OpenScale { hand_idx: HandIdx(0) });

        assert!(matches!(result, Err(MoveError::DoesNotFit { .. })));
        assert_eq!(gs.players[0].hand, hand_before);
    }

    // ── MoveToSide action ────────────────────────────────────
    #[test]
    fn move_to_side_with_invalid_stack_keeps_card_in_place() {
        let mut gs = make_game();
        let _ = gs.apply_move(PlayerIdx(0), Action::Draw);
        let hand_before = gs.players[0].hand.clone();

        let result = gs.apply_move(PlayerIdx(0), Action::MoveToSide { hand_idx: HandIdx(1), stack_idx: StackIdx(9) });

        assert!(matches!(result, Err(MoveError::InvalidIndex { .. })));
        assert_eq!(gs.players[0].hand, hand_before);
    }

    #[test]
    fn move_to_side_ends_turn() {
        let mut gs = make_game();
        gs.current_turn = PlayerIdx(0);

        let result = gs.apply_move(PlayerIdx(0), Action::Draw).unwrap();

        assert_eq!(result.success, MoveSuccess::Success);
        assert_eq!(hand_len(&gs, 0), 6);

        let initial_turn = gs.current_turn;

        let result =
            gs.apply_move(PlayerIdx(0), Action::MoveToSide { hand_idx: HandIdx(0), stack_idx: StackIdx(0) }).unwrap();

        assert_eq!(result.success, MoveSuccess::TurnEnded);
        assert!(result.drawn_cards.is_none());
        assert!(result.discarded_cards.is_none());

        assert_eq!(gs.current_turn, PlayerIdx((initial_turn.0 + 1) % 2));
        assert_eq!(gs.turn_phase, TurnPhase::Draw);
        assert_eq!(gs.players[0].side[0].len(), 1);
        assert_eq!(hand_len(&gs, 0), 5);
    }

    // ── MovePersonalToSide ───────────────────────────────────
    #[test]
    fn move_king_from_personal_to_side() {
        let mut gs = make_game();
        gs.current_turn = PlayerIdx(0);

        let result = gs.apply_move(PlayerIdx(0), Action::Draw).unwrap();
        assert_eq!(result.success, MoveSuccess::Success);

        let king = Card { suit: Suit::Spades, value: 13, deck: DeckColor::Blue };

        gs.players[0].personal.clear();
        gs.players[0].personal.push(king);

        let result = gs.apply_move(PlayerIdx(0), Action::MovePersonalToSide { stack_idx: StackIdx(0) }).unwrap();

        assert_eq!(result.success, MoveSuccess::Success);
        assert!(result.discarded_cards.is_none());

        assert!(gs.players[0].personal.is_empty());
        assert_eq!(gs.players[0].side[0].len(), 1);
    }

    #[test]
    fn move_non_king_from_personal_rejected() {
        let mut gs = make_game();

        gs.current_turn = PlayerIdx(0);
        let _ = gs.apply_move(PlayerIdx(0), Action::Draw);
        let card = Card { value: 5, ..gs.players[0].personal[0] };
        gs.players[0].personal.clear();
        gs.players[0].personal.push(card);
        let result = gs.apply_move(PlayerIdx(0), Action::MovePersonalToSide { stack_idx: StackIdx(0) });
        assert_eq!(result, Err(MoveError::NotAllowed));
    }

    // ── Win condition ────────────────────────────────────────
    #[test]
    fn win_on_move_to_side_when_both_piles_empty() {
        let mut gs = make_game();
        gs.current_turn = PlayerIdx(0);

        let _ = gs.apply_move(PlayerIdx(0), Action::Draw);
        gs.players[0].personal.clear();
        gs.players[0].hand = vec![Card { value: 2, ..gs.players[0].hand[0] }];
        let result = gs.apply_move(PlayerIdx(0), Action::MoveToSide { hand_idx: HandIdx(0), stack_idx: StackIdx(0) });

        assert_eq!(
            result,
            Ok(MoveResult {
                success: MoveSuccess::GameWon { winner_idx: PlayerIdx(0) },
                drawn_cards: None,
                discarded_cards: None,
            })
        );

        assert_eq!(gs.phase, GamePhase::Finished);
    }

    // ── Refill hand ──────────────────────────────────────────

    #[test]
    fn refill_hand() {
        let mut gs = make_game();
        gs.current_turn = PlayerIdx(0);

        let MoveResult { success: res, drawn_cards: drawn, discarded_cards: _ } =
            gs.apply_move(PlayerIdx(0), Action::Draw).unwrap();

        assert_eq!(res, MoveSuccess::Success);
        assert!(!drawn.as_ref().unwrap().is_empty());

        gs.players[0].hand = vec![Card { value: 1, suit: Suit::Hearts, deck: DeckColor::Red }];

        assert_eq!(gs.players[0].hand.len(), 1);

        let MoveResult { success: res, drawn_cards: refill_cards, discarded_cards: _ } =
            gs.apply_move(PlayerIdx(0), Action::OpenScale { hand_idx: HandIdx(0) }).unwrap();

        assert_eq!(res, MoveSuccess::ScaleOpened { scale_id: ScaleIdx(0), placed_card: card(1) });

        assert_eq!(gs.players[0].hand.len(), 5);

        let refill_cards = refill_cards.unwrap();
        assert_eq!(refill_cards.len(), 5);

        for (i, card) in refill_cards.iter().enumerate() {
            assert_eq!(gs.players[0].hand[i], *card);
        }
    }

    // ── Simulated partial game ───────────────────────────────
    #[test]
    fn simulated_game_partial() {
        let mut gs = make_game();
        gs.current_turn = PlayerIdx(0);

        // Turn 1: Player 0
        let result = gs.apply_move(PlayerIdx(0), Action::Draw).unwrap();
        assert_eq!(result.success, MoveSuccess::Success);
        assert!(result.drawn_cards.is_some());
        assert_eq!(hand_len(&gs, 0), 6);

        gs.players[0].hand[0] = Card { value: 1, suit: Suit::Hearts, deck: DeckColor::Red };

        let result = gs.apply_move(PlayerIdx(0), Action::OpenScale { hand_idx: HandIdx(0) }).unwrap();

        assert_eq!(result.success, MoveSuccess::ScaleOpened { scale_id: ScaleIdx(0), placed_card: card(1) });

        assert_eq!(result.drawn_cards, Some(vec![]));
        assert_eq!(result.discarded_cards, None);

        assert_eq!(hand_len(&gs, 0), 5);
        assert_eq!(gs.scale_manager.scales.len(), 8);

        gs.players[0].hand[0] = Card { value: 2, suit: Suit::Hearts, deck: DeckColor::Red };

        let result =
            gs.apply_move(PlayerIdx(0), Action::PlayHand { hand_idx: HandIdx(0), scale_idx: ScaleIdx(0) }).unwrap();

        assert_eq!(
            result.success,
            MoveSuccess::ScalePlaced { scale_id: ScaleIdx(0), completed: false, placed_card: card(2) }
        );

        assert_eq!(result.drawn_cards, Some(vec![]));
        assert_eq!(result.discarded_cards, None);

        assert_eq!(hand_len(&gs, 0), 4);

        let result =
            gs.apply_move(PlayerIdx(0), Action::MoveToSide { hand_idx: HandIdx(0), stack_idx: StackIdx(0) }).unwrap();

        assert_eq!(result.success, MoveSuccess::TurnEnded);
        assert!(result.drawn_cards.is_none());
        assert!(result.discarded_cards.is_none());

        assert_eq!(gs.current_turn, PlayerIdx(1));
        assert_eq!(gs.turn_phase, TurnPhase::Draw);
        assert_eq!(gs.players[0].side[0].len(), 1);
        assert_eq!(hand_len(&gs, 0), 3);

        // Turn 2: Player 1
        let result = gs.apply_move(PlayerIdx(1), Action::Draw).unwrap();
        assert_eq!(result.success, MoveSuccess::Success);
        assert!(result.drawn_cards.is_some());
        assert_eq!(hand_len(&gs, 1), 6);

        gs.players[1].hand[0] = Card { value: 1, suit: Suit::Hearts, deck: DeckColor::Red };

        assert_eq!(
            gs.apply_move(PlayerIdx(1), Action::OpenScale { hand_idx: HandIdx(0) },),
            Ok(MoveResult {
                success: MoveSuccess::ScaleOpened { scale_id: ScaleIdx(1), placed_card: card(1) },
                drawn_cards: Some(vec![]),
                discarded_cards: None,
            })
        );

        assert_eq!(hand_len(&gs, 1), 5);

        gs.players[1].hand[0] = Card { value: 2, suit: Suit::Hearts, deck: DeckColor::Red };

        assert_eq!(
            gs.apply_move(PlayerIdx(1), Action::PlayHand { hand_idx: HandIdx(0), scale_idx: ScaleIdx(1) },),
            Ok(MoveResult {
                success: MoveSuccess::ScalePlaced { scale_id: ScaleIdx(1), completed: false, placed_card: card(2) },
                drawn_cards: Some(vec![]),
                discarded_cards: None,
            })
        );

        assert_eq!(hand_len(&gs, 1), 4);
    }

    // ── Utility methods ──────────────────────────────────────
    #[test]
    fn move_to_side_passes_turn_to_opponent() {
        let mut gs = make_game();
        gs.current_turn = PlayerIdx(0);

        assert_eq!(gs.current_turn, PlayerIdx(0));
        gs.apply_move(PlayerIdx(0), Action::Draw).unwrap();
        gs.apply_move(PlayerIdx(0), Action::MoveToSide { hand_idx: HandIdx(0), stack_idx: StackIdx(0) }).unwrap();
        assert_eq!(gs.current_turn, PlayerIdx(1));
    }
}
