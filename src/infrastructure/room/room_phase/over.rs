use std::collections::HashSet;

use crate::{
    core::player::{PlayerId, PlayerIdx},
    infrastructure::{room::state::Room, server_event::ServerEvent},
};

use super::{Phase, playing};

pub struct OverState {
    pub winner_id: PlayerId,
    pub winner_idx: PlayerIdx,
    pub reason: String,
    /// Players that have requested a rematch.
    pub play_again: HashSet<PlayerId>,
}

impl OverState {
    /// Announces the result to everyone in the room.
    pub fn new(room: &Room, winner_id: PlayerId, winner_idx: PlayerIdx, reason: String) -> Self {
        room.broadcast(&ServerEvent::GameOver { winner_id, winner_idx, reason: reason.clone() });
        Self { winner_id, winner_idx, reason, play_again: HashSet::new() }
    }
}

/// Starts a rematch once both seated players have asked for one.
pub fn play_again(room: &mut Room, over: &mut OverState, player_id: PlayerId) -> Option<Phase> {
    if room.seat(player_id).is_none() {
        return None;
    }
    if over.play_again.insert(player_id) {
        room.broadcast(&ServerEvent::PlayAgainRequested { player_id });
    }

    let all_agreed = room
        .seats
        .iter()
        .all(|seat| seat.as_ref().is_some_and(|s| over.play_again.contains(&s.player_id)));
    if !all_agreed {
        return None;
    }
    Some(Phase::Playing(playing::start(room)))
}

/// A player's seat was freed after the game ended.
pub fn on_leave(room: &mut Room, over: &mut OverState, player_id: PlayerId, player_idx: PlayerIdx) {
    over.play_again.remove(&player_id);
    if room.seated_count() == 0 {
        room.shutdown(); // Nothing left to watch either
        return;
    }
    room.broadcast(&ServerEvent::PlayerLeft { player_id, player_idx });
}
