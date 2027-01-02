use std::fmt;

use serde::{Deserialize, Serialize};

use crate::core::{game::card::Card, game_index::ScaleIdx, player::PlayerIdx};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MoveResult {
    pub success: MoveSuccess,
    pub drawn_cards: Option<Vec<Card>>,
    pub discarded_cards: Option<Vec<Card>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum MoveSuccess {
    ScalePlaced { scale_id: ScaleIdx, completed: bool, placed_card: Card },
    ScaleOpened { scale_id: ScaleIdx, placed_card: Card },
    Success,
    TurnEnded,
    GameWon { winner_idx: PlayerIdx },
}

impl MoveSuccess {
    pub fn turn_ended(&self) -> bool {
        matches!(self, MoveSuccess::TurnEnded | MoveSuccess::GameWon { .. })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum MoveError {
    NotYourTurn,
    NotAllowed,
    DoesNotFit { card_id: Option<String> },
    InvalidIndex { kind: IndexKind, card_id: Option<String> },
}

impl MoveError {
    pub fn does_not_fit(card: &Card) -> Self {
        Self::DoesNotFit { card_id: Some(card.key()) }
    }

    /// There is no card where the action says.
    pub fn no_card(kind: IndexKind) -> Self {
        Self::InvalidIndex { kind, card_id: None }
    }

    /// There is no side stack where the action wants to put `card`.
    pub fn no_stack(card: &Card) -> Self {
        Self::InvalidIndex { kind: IndexKind::Stack, card_id: Some(card.key()) }
    }
}

/// Which index of an action was invalid. Serialized as "hand_idx", "stack" or "personal".
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum IndexKind {
    HandIdx,
    Stack,
    Personal,
}

impl fmt::Display for IndexKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            IndexKind::HandIdx => "hand_idx",
            IndexKind::Stack => "stack",
            IndexKind::Personal => "personal",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json;

    fn card() -> Card {
        Card { suit: crate::core::game::card::Suit::Clubs, value: 1, deck: crate::core::game::deck::DeckColor::Black }
    }

    #[test]
    fn turn_ended_returns_true_for_turn_ended() {
        let success = MoveSuccess::TurnEnded;
        assert!(success.turn_ended());
    }

    #[test]
    fn turn_ended_returns_true_for_game_won() {
        let success = MoveSuccess::GameWon { winner_idx: PlayerIdx(0) };
        assert!(success.turn_ended());
    }

    #[test]
    fn turn_ended_returns_false_for_scale_placed() {
        let success = MoveSuccess::ScalePlaced { scale_id: ScaleIdx(1), completed: false, placed_card: card() };
        assert!(!success.turn_ended());
    }

    #[test]
    fn turn_ended_returns_false_for_scale_opened() {
        let success = MoveSuccess::ScaleOpened { scale_id: ScaleIdx(2), placed_card: card() };
        assert!(!success.turn_ended());
    }

    #[test]
    fn turn_ended_returns_false_for_success() {
        let success = MoveSuccess::Success;
        assert!(!success.turn_ended());
    }

    // -------------------------------------------------------------------------
    // Serialization / Deserialization tests for MoveSuccess
    // -------------------------------------------------------------------------

    #[test]
    fn move_success_scale_placed_roundtrip() {
        let original = MoveSuccess::ScalePlaced { scale_id: ScaleIdx(3), completed: true, placed_card: card() };
        let json = serde_json::to_string(&original).unwrap();
        let deserialized: MoveSuccess = serde_json::from_str(&json).unwrap();
        assert_eq!(original, deserialized);
        assert!(json.contains(r#""type":"scale_placed""#));
        assert!(json.contains(r#""scale_id":3"#));
        assert!(json.contains(r#""completed":true"#));
    }

    #[test]
    fn move_success_scale_opened_roundtrip() {
        let original = MoveSuccess::ScaleOpened { scale_id: ScaleIdx(5), placed_card: card() };
        let json = serde_json::to_string(&original).unwrap();
        let deserialized: MoveSuccess = serde_json::from_str(&json).unwrap();
        assert_eq!(original, deserialized);
        assert!(json.contains(r#""type":"scale_opened""#));
        assert!(json.contains(r#""scale_id":5"#));
    }

    #[test]
    fn move_success_success_roundtrip() {
        let original = MoveSuccess::Success;
        let json = serde_json::to_string(&original).unwrap();
        let deserialized: MoveSuccess = serde_json::from_str(&json).unwrap();
        assert_eq!(original, deserialized);
        assert_eq!(json, r#"{"type":"success"}"#);
    }

    #[test]
    fn move_success_turn_ended_roundtrip() {
        let original = MoveSuccess::TurnEnded;
        let json = serde_json::to_string(&original).unwrap();
        let deserialized: MoveSuccess = serde_json::from_str(&json).unwrap();
        assert_eq!(original, deserialized);
        assert_eq!(json, r#"{"type":"turn_ended"}"#);
    }

    #[test]
    fn move_success_game_won_roundtrip() {
        let original = MoveSuccess::GameWon { winner_idx: PlayerIdx(0) };
        let json = serde_json::to_string(&original).unwrap();
        let deserialized: MoveSuccess = serde_json::from_str(&json).unwrap();
        assert_eq!(original, deserialized);
        assert!(json.contains(r#""type":"game_won""#));
        assert!(json.contains(r#""winner_idx":0"#));
    }

    // -------------------------------------------------------------------------
    // Serialization / Deserialization tests for MoveError
    // -------------------------------------------------------------------------

    #[test]
    fn move_error_does_not_fit_roundtrip() {
        let original = MoveError::DoesNotFit { card_id: None };
        let json = serde_json::to_string(&original).unwrap();
        let deserialized: MoveError = serde_json::from_str(&json).unwrap();
        assert_eq!(original, deserialized);
        assert_eq!(json, r#"{"type":"does_not_fit","card_id":null}"#);
    }

    #[test]
    fn move_error_not_your_turn_roundtrip() {
        let original = MoveError::NotYourTurn;
        let json = serde_json::to_string(&original).unwrap();
        let deserialized: MoveError = serde_json::from_str(&json).unwrap();
        assert_eq!(original, deserialized);
        assert_eq!(json, r#"{"type":"not_your_turn"}"#);
    }

    #[test]
    fn move_error_not_allowed_roundtrip() {
        let original = MoveError::NotAllowed;
        let json = serde_json::to_string(&original).unwrap();
        let deserialized: MoveError = serde_json::from_str(&json).unwrap();
        assert_eq!(original, deserialized);
        assert_eq!(json, r#"{"type":"not_allowed"}"#);
    }

    #[test]
    fn move_error_invalid_index_roundtrip() {
        let original = MoveError::InvalidIndex { kind: IndexKind::Stack, card_id: None };
        let json = serde_json::to_string(&original).unwrap();
        let deserialized: MoveError = serde_json::from_str(&json).unwrap();
        assert_eq!(original, deserialized);
        assert!(json.contains(r#""type":"invalid_index""#));
        assert!(json.contains(r#""kind":"stack""#));
    }
}
