use super::sim::{Board, COPIES, KING, SCALES, SIDE_STACKS, Scale, UNKNOWN, Value};

/// Everything a player can see, and nothing else: hidden cards are only counted, so a bot
/// can't look at them by accident.
///
/// Players also see the deck colour on the back of a face-down card, a small hint about its
/// value. Bots don't get it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotView<'a> {
    /// The player's own hand. Actions name its cards by position.
    pub hand: &'a [Value],
    pub me: SideView<'a>,
    pub opponent: SideView<'a>,
    /// How many cards the opponent holds.
    pub opponent_hand: usize,
    /// How many cards an emptied hand is refilled up to.
    pub hand_size: usize,
    pub scales: &'a [Scale; SCALES],
    /// How many cards are left to draw.
    pub draw_pile: usize,
    /// The cards of finished scales, until they are shuffled back into the draw pile.
    pub discard: &'a [Value],
}

/// What both players can see of one player's cards.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SideView<'a> {
    /// `None` when the pile is empty, or, in a game a bot made up, when its top is not known.
    pub personal_top: Option<Value>,
    /// Cards left in the personal pile, the top one included.
    pub personal_left: usize,
    /// Each side stack in full; the top is the last card.
    pub side: &'a [Vec<Value>; SIDE_STACKS],
}

impl<'a> SideView<'a> {
    pub(super) fn of(board: &'a Board) -> Self {
        Self {
            personal_top: board.personal.last().copied().filter(|card| *card != UNKNOWN),
            personal_left: board.personal.len(),
            side: &board.side,
        }
    }
}

impl BotView<'_> {
    /// How many cards of each value the player can't see, Ace first: they are in the draw
    /// pile, the opponent's hand or a personal pile.
    pub fn unseen(&self) -> [u8; KING as usize] {
        let mut unseen = [COPIES; KING as usize];
        let sides = [&self.me, &self.opponent];
        let seen = self
            .hand
            .iter()
            .chain(self.discard)
            .chain(sides.iter().flat_map(|side| side.side.iter().flatten()))
            .copied()
            .chain(sides.iter().filter_map(|side| side.personal_top))
            .chain(self.scales.iter().flat_map(|scale| scale.cards()))
            .filter(|card| *card != UNKNOWN);
        for card in seen {
            unseen[card as usize - 1] -= 1;
        }
        unseen
    }
}
