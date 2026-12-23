use crate::ai::BotView;
use crate::ai::sim::{COPIES, KING, SCALES, SIDE_STACKS, Scale, UNKNOWN, Value};

/// How many numbers [`inputs`] gives a position.
pub const INPUTS: usize = 903;

/// Changes whenever [`inputs`] reads a position differently, so a saved
/// [`super::Network`] from before is refused instead of misread.
pub const INPUTS_VERSION: u16 = 1;

/// Side stack cards seen one by one, from the top; deeper ones are only counted.
pub const DEPTH: usize = 7;

/// The non-zero inputs of a position, as `(index, value)`, by index.
pub type Active = Vec<(u16, f32)>;

/// What a [`super::Network`] reads, from the point of view of the view's player: 903
/// numbers, nearly all 0. A card is 14 numbers, one per value plus "none", with a 1 in
/// the right place. Counts are divided by about their largest value, so all of them are
/// around 0 to 1.
///
/// Mine, 439:
/// - hand: how many of each value (13), and of unknown cards (1)
/// - personal pile: its top as a card, with a 15th number for "not known" (15), and its size (1)
/// - each side stack: the top 7 as cards, and its size (4 × 99)
/// - the cards deeper than 7 in my side stacks, by value (13)
///
/// The opponent's, 425: hand size (1), pile top as a card (14) and size (1), side stacks
/// (4 × 99) and deeper cards (13).
///
/// The table, 39: each scale's next value, whether it is free and whether a King is on top
/// (8 × 3); unseen cards by value (13); cards left to draw (1); and 1 if I go on playing
/// this turn (1).
///
/// Scales are sorted, and so are each player's side stacks, so positions that only differ
/// in order read the same.
pub fn inputs(view: &BotView, still_mine: bool) -> Active {
    let mut w = Writer { active: Vec::with_capacity(160), next: 0 };

    let mut hand = [0u8; KING as usize + 1];
    for card in view.hand {
        hand[*card as usize] += 1;
    }
    for count in &hand[1..] {
        w.number(f32::from(*count) / 2.0);
    }
    w.number(f32::from(hand[UNKNOWN as usize]) / 2.0);
    // A bot's made-up games may not know its own pile's top: a 15th slot, after "none"
    if view.me.personal_top.is_none() && view.me.personal_left > 0 {
        w.active.push(((w.next + usize::from(KING) + 1) as u16, 1.0));
        w.next += usize::from(KING) + 2;
    } else {
        w.card(view.me.personal_top);
        w.next += 1;
    }
    w.number(view.me.personal_left as f32 / 13.0);
    w.side_stacks(view.me.side);

    w.number(view.opponent_hand as f32 / 5.0);
    w.card(view.opponent.personal_top);
    w.number(view.opponent.personal_left as f32 / 13.0);
    w.side_stacks(view.opponent.side);

    let mut scales: [Scale; SCALES] = *view.scales;
    scales.sort();
    for scale in scales {
        w.number(f32::from(scale.next_value()) / 12.0);
        w.number(f32::from(u8::from(scale.is_free())));
        w.number(f32::from(u8::from(scale.king_on_top())));
    }
    for count in view.unseen() {
        w.number(f32::from(count) / f32::from(COPIES));
    }
    w.number(view.draw_pile as f32 / 50.0);
    w.number(f32::from(u8::from(still_mine)));

    debug_assert_eq!(w.next, INPUTS);
    w.active
}

struct Writer {
    active: Active,
    next: usize,
}

impl Writer {
    fn number(&mut self, value: f32) {
        if value != 0.0 {
            self.active.push((self.next as u16, value));
        }
        self.next += 1;
    }

    /// 13 values, then "none".
    fn card(&mut self, card: Option<Value>) {
        let slot = match card {
            Some(value) if value != UNKNOWN => usize::from(value - 1),
            _ => usize::from(KING),
        };
        self.active.push(((self.next + slot) as u16, 1.0));
        self.next += usize::from(KING) + 1;
    }

    /// Sorted, so the same stacks in another order read the same; then the deeper cards.
    fn side_stacks(&mut self, side: &[Vec<Value>; SIDE_STACKS]) {
        let mut stacks: Vec<&Vec<Value>> = side.iter().collect();
        stacks.sort_by(|a, b| a.iter().rev().cmp(b.iter().rev()).then(a.len().cmp(&b.len())));
        let mut deeper = [0u8; KING as usize];
        for stack in stacks {
            for depth in 0..DEPTH {
                self.card(stack.iter().rev().nth(depth).copied());
            }
            self.number(stack.len() as f32 / 10.0);
            for card in stack.iter().rev().skip(DEPTH) {
                deeper[*card as usize - 1] += 1;
            }
        }
        for count in deeper {
            self.number(f32::from(count) / 4.0);
        }
    }
}
