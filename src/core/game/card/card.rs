use crate::core::game::deck::DeckColor;
use serde::{Deserialize, Serialize};

use super::suit::Suit;

/// The lowest value. It opens a scale.
pub const ACE: u8 = 1;
/// The highest value. On a scale it stands for any other card.
pub const KING: u8 = 13;

#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct Card {
    pub suit: Suit,
    pub value: u8,
    pub deck: DeckColor,
}

impl Card {
    pub fn is_ace(&self) -> bool {
        self.value == ACE
    }

    pub fn is_king(&self) -> bool {
        self.value == KING
    }

    pub fn key(&self) -> String {
        format!("{:?}-{:?}-{}", self.deck, self.suit, self.value).to_lowercase()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use serde_json;

    fn sample_card() -> Card {
        Card { suit: Suit::Hearts, value: 1, deck: DeckColor::Red }
    }

    #[test]
    fn test_equality() {
        let a = Card { suit: Suit::Spades, value: 5, deck: DeckColor::Blue };
        let b = Card { suit: Suit::Spades, value: 5, deck: DeckColor::Blue };
        assert_eq!(a, b);
        let c = Card { value: 6, ..a };
        assert_ne!(a, c);
    }

    #[test]
    fn test_copy() {
        let original = sample_card();
        let copied = original; // `original` can still be used: Card is Copy
        assert_eq!(original, copied);
    }

    #[test]
    fn test_serialization_roundtrip() {
        let card = Card { suit: Suit::Clubs, value: 10, deck: DeckColor::Blue };
        let json = serde_json::to_string(&card).expect("serialization failed");
        let deserialized: Card = serde_json::from_str(&json).expect("deserialization failed");
        assert_eq!(card, deserialized);
    }
}
