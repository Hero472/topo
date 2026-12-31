use serde::{Deserialize, Serialize};

use crate::core::{game::state::Seconds, player::PlayerId};
use crate::infrastructure::protocol::{error::ErrorCode, message::ReplyError, server_event::ServerEvent};

use crate::utils::clean_text::clean_name;

use super::{bot::BotChoice, phase::Phase, room::Room};

/// Shortest and longest turn a room may have.
const TURN_SECONDS: std::ops::RangeInclusive<u64> = 30..=300;
/// Longest room name, in characters.
const MAX_NAME_CHARS: usize = 40;

/// How a room plays. The creator chooses it; every field the client leaves out
/// keeps its default. A game mode would be a preset that fills this in.
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RoomSettings {
    /// Shown in the room list and the invite preview. Empty means none: the client
    /// shows something like "Alice's room". Trimmed, without control characters.
    pub name: String,
    pub turn_seconds: Seconds,
    /// Let visitors watch once both seats are taken.
    pub allow_spectators: bool,
    /// Chat and quick reactions.
    pub chat: bool,
    /// Whether the room is listed for strangers to join.
    pub visibility: Visibility,
    /// A bot in the second seat, to play alone. A room with a bot is private.
    pub bot: Option<BotChoice>,
    /// Deal sizes. Not chosen by clients yet: game modes will set them.
    #[serde(skip)]
    pub rules: Rules,
}

#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Visibility {
    /// Only people with the invite code find it.
    #[default]
    Private,
    /// Listed in the public room list and used by quick match while a seat is free.
    Public,
}

/// How big the deal is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rules {
    pub board_size: usize,
    pub hand_size: usize,
}

impl Default for RoomSettings {
    fn default() -> Self {
        Self {
            name: String::new(),
            turn_seconds: Seconds(60),
            allow_spectators: false,
            chat: true,
            visibility: Visibility::Private,
            bot: None,
            rules: Rules::default(),
        }
    }
}

impl Default for Rules {
    fn default() -> Self {
        Self { board_size: 13, hand_size: 5 }
    }
}

impl RoomSettings {
    /// Cleans the name, then checks every limit; the message says which field is wrong.
    pub fn validate(mut self) -> Result<Self, &'static str> {
        self.name = clean_name(&self.name);
        if self.name.chars().count() > MAX_NAME_CHARS {
            return Err("name must be at most 40 characters");
        }
        if !TURN_SECONDS.contains(&self.turn_seconds.0) {
            return Err("turn_seconds must be between 30 and 300");
        }
        if self.bot.is_some() && self.visibility == Visibility::Public {
            return Err("a room with a bot must be private");
        }
        Ok(self)
    }
}

/// The host replaces the settings between games. Both players must get ready (or ask
/// for the rematch) again, so nobody starts a game on terms they haven't seen.
pub fn update(
    room: &mut Room,
    phase: &mut Phase,
    player_id: PlayerId,
    new: RoomSettings,
) -> Result<Option<Phase>, ReplyError> {
    if room.host().is_none_or(|host| room.player_at(host) != Some(player_id)) {
        return Err(ReplyError::new(ErrorCode::NotHost, "Only the host can change the settings"));
    }
    let new = new.validate().map_err(|message| ReplyError::new(ErrorCode::InvalidSettings, message))?;
    match phase {
        Phase::Lobby => {}
        Phase::Countdown(_) | Phase::Playing(_) => {
            return Err(ReplyError::new(ErrorCode::WrongPhase, "Settings can only change between games"));
        }
    }

    let bot_changed = new.bot != room.settings.bot;
    // Checked before anything changes: a new bot needs a seat, its old one or a free one.
    if bot_changed && new.bot.is_some() && !room.seats.iter().any(|seat| seat.as_ref().is_none_or(|s| s.bot.is_some()))
    {
        return Err(ReplyError::new(ErrorCode::NoFreeSeat, "Both seats are taken, so there is no seat for a bot"));
    }

    room.unready_people();
    if !new.allow_spectators {
        room.dismiss_spectators("Spectators were turned off");
    }
    room.settings = RoomSettings { rules: room.settings.rules, ..new };
    room.broadcast(&ServerEvent::SettingsChanged { settings: room.settings.clone() });
    if bot_changed {
        room.seat_bot(phase);
    }
    Ok(None)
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
    fn the_name_is_cleaned_and_limited() {
        let settings: RoomSettings = serde_json::from_str("{\"name\":\"  Friday\\u0007 night  \"}").unwrap();
        assert_eq!(settings.validate().unwrap().name, "Friday night");
        let long = RoomSettings { name: "x".repeat(41), ..RoomSettings::default() };
        assert!(long.validate().is_err());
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

    #[test]
    fn bots_go_by_their_names_and_the_old_ones_still_work() {
        let bot = |json: &str| serde_json::from_str::<RoomSettings>(json).map(|s| s.bot);
        for choice in BotChoice::ALL {
            let json = serde_json::to_string(&RoomSettings { bot: Some(choice), ..RoomSettings::default() }).unwrap();
            assert!(json.contains(&format!("\"{}\"", choice.as_str())), "{json}");
            assert_eq!(bot(&json).unwrap(), Some(choice));
        }
        assert_eq!(bot(r#"{"bot":"rules"}"#).unwrap(), Some(BotChoice::Rex));
        assert_eq!(bot(r#"{"bot":"search"}"#).unwrap(), Some(BotChoice::Lenora));
        assert!(bot(r#"{"bot":"net-128-64-v1"}"#).is_err(), "only the ladder's names");
        assert_eq!(BotChoice::ALL.map(BotChoice::level), [1, 2, 3, 4]);
    }
}
