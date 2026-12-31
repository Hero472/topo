use crate::ai::view::{BotView, SideView};
use crate::core::game::actions::Action;

use super::{ACE, KING, SCALES, SIDE_STACKS, Scale, UNKNOWN, Value, dealer::Dealer};

/// How many cards are dealt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rules {
    /// Cards in each personal pile.
    pub personal: usize,
    /// Cards in each hand, which refills go back up to.
    pub hand: usize,
}

impl Default for Rules {
    fn default() -> Self {
        Self { personal: 13, hand: 5 }
    }
}

/// One player's cards. The top of a pile is its last card.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct Board {
    pub hand: Vec<Value>,
    pub personal: Vec<Value>,
    pub side: [Vec<Value>; SIDE_STACKS],
}

/// A whole game, hidden cards included. Bots never get this, only a [`BotView`] of it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Game {
    pub(in crate::ai) boards: [Board; 2],
    pub(in crate::ai) scales: [Scale; SCALES],
    pub(in crate::ai) dealer: Dealer,
    pub(in crate::ai) turn: usize,
    /// Whether the player whose turn it is has drawn.
    drawn: bool,
    over: bool,
    hand_size: usize,
}

/// What an action led to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// The same player goes on.
    Continues,
    /// It is the other player's turn.
    TurnEnded,
    /// The player who acted won.
    Won,
}

/// What [`Game::pass_if_stuck`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Passed {
    /// The player can play.
    No,
    /// They could do nothing, so it is the other player's turn.
    Skipped,
    /// Neither player can do anything: a draw.
    NoMovesLeft,
}

/// The action is against the rules. The game is unchanged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IllegalAction;

impl Game {
    /// Deals the same game as the engine does for this seed: an even one lets seat 0 start.
    pub fn new(seed: u64, rules: Rules) -> Self {
        let mut dealer = Dealer::new(seed);
        let mut boards = [Board::default(), Board::default()];
        for board in &mut boards {
            board.personal = dealer.deal(rules.personal);
        }
        for board in &mut boards {
            board.hand = dealer.deal(rules.hand);
        }
        Self {
            boards,
            scales: Default::default(),
            dealer,
            turn: (seed & 1) as usize,
            drawn: false,
            over: false,
            hand_size: rules.hand,
        }
    }

    /// The game as the player of `view` knows it, for a bot to try out what it could do this
    /// turn. Every card it can't see is [`UNKNOWN`]. The player is in seat 0 and has drawn, and
    /// a hand they empty is refilled as in the real game.
    ///
    /// The game can go on until a hidden card would show up: the next card of a personal pile,
    /// or the cards drawn when a hand is emptied. What shows up then is made up.
    pub fn from_view(view: &BotView) -> Self {
        let board = |side: &SideView, hand: Vec<Value>| {
            let mut personal = vec![UNKNOWN; side.personal_left];
            if let (Some(top), Some(last)) = (side.personal_top, personal.last_mut()) {
                *last = top;
            }
            Board { hand, personal, side: side.side.clone() }
        };
        Self {
            boards: [board(&view.me, view.hand.to_vec()), board(&view.opponent, vec![UNKNOWN; view.opponent_hand])],
            scales: *view.scales,
            dealer: Dealer::unknown(view.draw_pile, view.discard),
            turn: 0,
            drawn: true,
            over: false,
            hand_size: view.hand_size,
        }
    }

    /// A game from what a room holds, for [`crate::ai::live`]. The draw pile is only counted:
    /// its cards are [`UNKNOWN`], as no player sees them. `drawn` says whether the player whose
    /// turn it is has drawn.
    pub(in crate::ai) fn from_parts(
        boards: [Board; 2],
        scales: [Scale; SCALES],
        pile: usize,
        discard: &[Value],
        turn: usize,
        drawn: bool,
        hand_size: usize,
    ) -> Self {
        Self { boards, scales, dealer: Dealer::unknown(pile, discard), turn, drawn, over: false, hand_size }
    }

    /// The seat whose turn it is, 0 or 1.
    pub fn turn(&self) -> usize {
        self.turn
    }

    /// The game as the player in `seat` sees it.
    pub fn view(&self, seat: usize) -> BotView<'_> {
        let (me, opponent) = (&self.boards[seat], &self.boards[1 - seat]);
        BotView {
            hand: &me.hand,
            me: SideView::of(me),
            opponent: SideView::of(opponent),
            opponent_hand: opponent.hand.len(),
            hand_size: self.hand_size,
            scales: &self.scales,
            draw_pile: self.dealer.pile.len(),
            discard: &self.dealer.discard,
        }
    }

    /// Does `action` for the player whose turn it is. Accepts exactly what the engine does.
    pub fn apply(&mut self, action: &Action) -> Result<Step, IllegalAction> {
        if self.over || self.drawn == (*action == Action::Draw) {
            return Err(IllegalAction);
        }
        let board = &mut self.boards[self.turn];
        match *action {
            Action::Draw => {
                self.drawn = true;
                // Always one card, even on a full hand
                board.hand.extend(self.dealer.draw());
                self.fill_hand();
                return Ok(Step::Continues);
            }
            Action::OpenScale { hand_idx } => {
                let card = *board.hand.get(hand_idx.0).ok_or(IllegalAction)?;
                self.open_scale(card)?;
                self.boards[self.turn].hand.remove(hand_idx.0);
            }
            Action::PlayHand { hand_idx, scale_idx } => {
                let card = *board.hand.get(hand_idx.0).ok_or(IllegalAction)?;
                self.play(card, scale_idx.0)?;
                self.boards[self.turn].hand.remove(hand_idx.0);
            }
            Action::PlayPersonal { scale_idx } => {
                let card = *board.personal.last().ok_or(IllegalAction)?;
                // An Ace opens the first free scale, whichever one was named
                if card == ACE {
                    self.open_scale(card)?
                } else {
                    self.play(card, scale_idx.0)?
                }
                self.boards[self.turn].personal.pop();
            }
            Action::PlaySide { stack_idx, scale_idx } => {
                let card = *board.side.get(stack_idx.0).and_then(|stack| stack.last()).ok_or(IllegalAction)?;
                self.play(card, scale_idx.0)?;
                self.boards[self.turn].side[stack_idx.0].pop();
            }
            Action::MovePersonalToSide { stack_idx } => {
                let stack = board.side.get_mut(stack_idx.0).ok_or(IllegalAction)?;
                stack.push(board.personal.pop_if(|card| *card == KING).ok_or(IllegalAction)?);
            }
            Action::MoveToSide { hand_idx, stack_idx } => {
                if hand_idx.0 >= board.hand.len() || stack_idx.0 >= SIDE_STACKS {
                    return Err(IllegalAction);
                }
                let card = board.hand.remove(hand_idx.0);
                board.side[stack_idx.0].push(card);
                // The only way to win: a hand emptied on a scale is refilled instead
                if board.hand.is_empty() && board.personal.is_empty() {
                    self.over = true;
                    return Ok(Step::Won);
                }
                self.end_turn();
                return Ok(Step::TurnEnded);
            }
        }
        if self.boards[self.turn].hand.is_empty() {
            self.fill_hand();
        }
        Ok(Step::Continues)
    }

    /// Whether the player whose turn it is can do nothing at all: no hand, nothing left to
    /// draw, and no top card that can go anywhere.
    pub fn is_stuck(&self) -> bool {
        let board = &self.boards[self.turn];
        board.hand.is_empty()
            && self.dealer.is_out()
            && board.personal.last() != Some(&KING)
            && !board
                .personal
                .last()
                .into_iter()
                .chain(board.side.iter().filter_map(|stack| stack.last()))
                .any(|card| self.scales.iter().any(|scale| scale.accepts(*card)))
    }

    /// Skips a stuck player, as a room does after every action. If the other one is stuck
    /// too, nothing can ever change and the game is over.
    pub fn pass_if_stuck(&mut self) -> Passed {
        if self.over || !self.is_stuck() {
            return Passed::No;
        }
        self.end_turn();
        if self.is_stuck() {
            self.over = true;
            return Passed::NoMovesLeft;
        }
        Passed::Skipped
    }

    fn end_turn(&mut self) {
        self.turn = 1 - self.turn;
        self.drawn = false;
    }

    fn fill_hand(&mut self) {
        let hand = &mut self.boards[self.turn].hand;
        while hand.len() < self.hand_size {
            let Some(card) = self.dealer.draw() else { break };
            hand.push(card);
        }
    }

    fn open_scale(&mut self, card: Value) -> Result<(), IllegalAction> {
        let free = self.scales.iter().position(|scale| scale.is_free()).ok_or(IllegalAction)?;
        self.play(card, free)
    }

    /// Puts `card` on a scale. A complete one goes to the discard and leaves its place free.
    fn play(&mut self, card: Value, scale: usize) -> Result<(), IllegalAction> {
        let scale = self.scales.get_mut(scale).filter(|scale| scale.accepts(card)).ok_or(IllegalAction)?;
        scale.push(card);
        if scale.is_complete() {
            self.dealer.discard.extend(scale.cards());
            *scale = Scale::default();
        }
        Ok(())
    }
}
