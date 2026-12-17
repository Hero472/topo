use serde::{Deserialize, Serialize};

use crate::core::game::state::Seconds;

/// Shortest and longest turn a room may have.
const TURN_SECONDS: std::ops::RangeInclusive<u64> = 30..=300;

/// How a room plays. The creator chooses it; every field the client leaves out
/// keeps its default. A game mode would be a preset that fills this in.
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RoomSettings {
    pub turn_seconds: Seconds,
    /// Let visitors watch once both seats are taken.
    pub allow_spectators: bool,
    /// Chat and quick reactions.
    pub chat: bool,
    /// Deal sizes. Not chosen by clients yet: game modes will set them.
    #[serde(skip)]
    pub rules: Rules,
}

/// How big the deal is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rules {
    pub board_size: usize,
    pub hand_size: usize,
}

impl Default for RoomSettings {
    fn default() -> Self {
        Self { turn_seconds: Seconds(60), allow_spectators: false, chat: true, rules: Rules::default() }
    }
}

impl Default for Rules {
    fn default() -> Self {
        Self { board_size: 13, hand_size: 5 }
    }
}

impl RoomSettings {
    /// Checks every limit; the message says which field is wrong.
    pub fn validate(&self) -> Result<(), &'static str> {
        if !TURN_SECONDS.contains(&self.turn_seconds.0) {
            return Err("turn_seconds must be between 30 and 300");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_fields_keep_their_defaults() {
        let settings: RoomSettings = serde_json::from_str(r#"{"allow_spectators":true}"#).unwrap();
        assert_eq!(settings, RoomSettings { allow_spectators: true, ..RoomSettings::default() });
    }

    #[test]
    fn rules_cannot_be_set_by_clients() {
        assert!(serde_json::from_str::<RoomSettings>(r#"{"rules":{"board_size":1}}"#).is_err());
    }

    #[test]
    fn turn_length_is_limited() {
        for (secs, ok) in [(29, false), (30, true), (300, true), (301, false)] {
            let settings = RoomSettings { turn_seconds: Seconds(secs), ..RoomSettings::default() };
            assert_eq!(settings.validate().is_ok(), ok, "{secs} seconds");
        }
        assert!(RoomSettings::default().validate().is_ok());
    }
}
