//! Room chat and quick reactions. Players talk to everyone; spectators talk among
//! themselves, so they can't coach or distract the players. Nothing is stored beyond
//! the room's recent lines.

use std::collections::VecDeque;

use serde::{Deserialize, Serialize};
use tokio::time::Instant;

use crate::core::player::{PlayerId, PlayerIdx};
use crate::infrastructure::{
    clock::now_ms,
    protocol::{
        error::ErrorCode,
        message::ReplyError,
        server_event::ServerEvent,
        views::ChatLine,
    },
    limits::rate_limit::KeyedLimiter,
};
use crate::utils::clean_text::clean_line;

use super::{room_phase::Phase, state::Room};

/// Longest chat message, in characters.
pub const MAX_CHAT_CHARS: usize = 200;
/// Lines a room remembers, to show someone who joins or comes back.
const HISTORY: usize = 50;
/// Chat lines and reactions one person may send: 5 at once, then one a second.
const LINES_PER_SECOND: f64 = 1.0;
const LINE_BURST: f64 = 5.0;

/// The fixed set of quick reactions. The client picks how to draw them.
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Reaction {
    Hello,
    GoodGame,
    WellPlayed,
    Thanks,
    Oops,
    Wow,
    Thinking,
    Laugh,
}

pub struct Chat {
    /// Recent lines, oldest first, with whether only spectators may see them.
    history: VecDeque<(ChatLine, bool)>,
    limiter: KeyedLimiter<PlayerId>,
}

impl Default for Chat {
    fn default() -> Self {
        Self { history: VecDeque::new(), limiter: KeyedLimiter::new(LINES_PER_SECOND, LINE_BURST) }
    }
}

impl Chat {
    /// The recent lines a player (`spectator` false) or spectator may see.
    pub fn history_for(&self, spectator: bool) -> Vec<ChatLine> {
        self.history
            .iter()
            .filter(|(_, spectators_only)| spectator || !spectators_only)
            .map(|(line, _)| line.clone())
            .collect()
    }
}

/// Sends a chat line from `player_id`, after cleaning it up.
pub fn say(room: &mut Room, player_id: PlayerId, text: &str) -> Result<Option<Phase>, ReplyError> {
    let text = clean(text)?;
    let (seat, name) = author(room, player_id)?;
    allow(room, player_id)?;

    let line = ChatLine { seat, name, text, at: now_ms() };
    let spectators_only = seat.is_none();
    room.chat.history.push_back((line.clone(), spectators_only));
    if room.chat.history.len() > HISTORY {
        room.chat.history.pop_front();
    }
    send(room, ServerEvent::Chat(line), spectators_only);
    Ok(None)
}

/// Sends a quick reaction from `player_id`. Reactions are not remembered.
pub fn react(room: &mut Room, player_id: PlayerId, reaction: Reaction) -> Result<Option<Phase>, ReplyError> {
    let (seat, name) = author(room, player_id)?;
    allow(room, player_id)?;
    send(room, ServerEvent::Reaction { seat, name, reaction }, seat.is_none());
    Ok(None)
}

/// Cleans the text. Empty or too long text is refused.
fn clean(text: &str) -> Result<String, ReplyError> {
    let text = clean_line(text);
    if text.is_empty() {
        return Err(ReplyError::new(ErrorCode::BadMessage, "The message is empty"));
    }
    if text.chars().count() > MAX_CHAT_CHARS {
        return Err(ReplyError::new(ErrorCode::BadMessage, format!("Messages are at most {MAX_CHAT_CHARS} characters")));
    }
    Ok(text)
}

/// Who is talking: their seat (`None` for a spectator) and name.
fn author(room: &Room, player_id: PlayerId) -> Result<(Option<PlayerIdx>, String), ReplyError> {
    if let Some(seat) = room.seat(player_id) {
        return Ok((room.seat_idx(player_id), seat.username.clone()));
    }
    match room.spectators.get(&player_id) {
        Some(watcher) => Ok((None, watcher.name.clone())),
        None => Err(ReplyError::new(ErrorCode::NotAPlayer, "You are not in this room")),
    }
}

fn allow(room: &mut Room, player_id: PlayerId) -> Result<(), ReplyError> {
    if !room.settings.chat {
        return Err(ReplyError::new(ErrorCode::ChatDisabled, "Chat is turned off in this room"));
    }
    if room.chat.limiter.allow(player_id, Instant::now().into_std()) {
        Ok(())
    } else {
        Err(ReplyError::new(ErrorCode::TooFast, "Slow down"))
    }
}

/// To everyone, or only to spectators.
fn send(room: &Room, event: ServerEvent, spectators_only: bool) {
    if spectators_only {
        room.broadcast_to_spectators(&event);
    } else {
        room.broadcast(&event);
    }
}
