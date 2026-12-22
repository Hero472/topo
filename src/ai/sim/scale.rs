use super::{ACE, KING, Value};

/// Cards on a complete scale, Ace to Queen.
const COMPLETE: u8 = 12;

/// One of the shared scales. With no cards it is a free place, which only an Ace opens.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Scale {
    len: u8,
    /// Bit `i` is set when the card at position `i` is a King standing in for that value.
    kings: u16,
}

impl Scale {
    pub fn is_free(self) -> bool {
        self.len == 0
    }

    /// The value that goes on next, 1 (Ace) to 12 (Queen).
    pub fn next_value(self) -> Value {
        self.len + 1
    }

    pub fn king_on_top(self) -> bool {
        self.len > 0 && self.is_king(self.len - 1)
    }

    pub fn accepts(self, card: Value) -> bool {
        match card {
            // A King stands in for any value, but doesn't open a scale or go on another King.
            KING => !self.is_free() && !self.king_on_top(),
            _ => card == self.next_value(),
        }
    }

    /// The cards on it, first to last.
    pub fn cards(self) -> impl Iterator<Item = Value> {
        (0..self.len).map(move |i| if self.is_king(i) { KING } else { i + ACE })
    }

    /// A scale that needs `next` now, built from plain cards: Ace to the one before.
    #[cfg(test)]
    pub(in crate::ai) fn needing(next: Value) -> Self {
        let mut scale = Self::default();
        (ACE..next).for_each(|card| scale.push(card));
        scale
    }

    pub(in crate::ai) fn push(&mut self, card: Value) {
        debug_assert!(self.accepts(card));
        if card == KING {
            self.kings |= 1 << self.len;
        }
        self.len += 1;
    }

    pub(super) fn is_complete(self) -> bool {
        self.len == COMPLETE
    }

    fn is_king(self, position: u8) -> bool {
        self.kings & (1 << position) != 0
    }
}
