use std::time::Duration;

use tokio::time::Instant;

use crate::{
    core::player::{PlayerId, PlayerIdx},
    infrastructure::{
        error::ErrorCode,
        message::{ReplyError, ServerMsg},
        room::{seat::{Conn, Seat}, state::Room},
        server_event::ServerEvent,
    },
};

use super::{Phase, playing};

const START_COUNTDOWN_SECONDS: u8 = 3;

/// The start countdown: "starting in 3, 2, 1", one second apart, then the game starts.
pub struct Countdown {
    /// Seconds still to announce; at 0 the game starts.
    pub remaining: u8,
    pub next_tick: Instant,
}

/// Seats a newcomer in the first free seat. The caller checked that one is free.
pub fn join(room: &mut Room, player_id: PlayerId, username: String, conn: Conn) {
    let joined_before = room.seated_count();

    // Tell the newcomer who is already seated.
    for (i, seat) in room.seats.iter().enumerate() {
        if let Some(seat) = seat {
            let _ = conn.tx.try_send(ServerMsg::event(ServerEvent::PlayerJoined {
                player_id: seat.player_id,
                player_idx: PlayerIdx(i),
                username: seat.username.clone(),
            }));
        }
    }

    let free = room.seats.iter().position(Option::is_none).expect("fewer than 2 seated");
    room.seats[free] = Some(Seat { player_id, username: username.clone(), conn: Some(conn), ready: false });

    // Then announce the new player to everyone, including themselves.
    room.broadcast(&ServerEvent::PlayerJoined { player_id, player_idx: PlayerIdx(free), username });

    if joined_before == 0 {
        room.broadcast(&ServerEvent::WaitingForPlayer { game_id: room.game_id.clone() });
    }
}

pub fn ready(room: &mut Room, phase: &Phase, player_id: PlayerId) -> Result<Option<Phase>, ReplyError> {
    let Some(seat) = room.seat_mut(player_id) else {
        return Err(ReplyError::new(ErrorCode::NotAPlayer, "Only seated players can get ready"));
    };
    match phase {
        Phase::Lobby if !seat.ready => {}
        Phase::Lobby | Phase::Countdown(_) => return Ok(None), // Already ready
        Phase::Playing(_) | Phase::Over(_) => {
            return Err(ReplyError::new(ErrorCode::WrongPhase, "The game has already started"));
        }
    }
    seat.ready = true;
    room.broadcast(&ServerEvent::PlayerReady { player_id });

    if !all_ready(room) {
        return Ok(None);
    }

    // Announce "3" straight away; the rest follow one second apart.
    room.broadcast(&ServerEvent::GameStarting { seconds_remaining: START_COUNTDOWN_SECONDS });
    Ok(Some(Phase::Countdown(Countdown {
        remaining: START_COUNTDOWN_SECONDS - 1,
        next_tick: Instant::now() + Duration::from_secs(1),
    })))
}

/// A countdown second has passed: announce it, or start the game after the last one.
pub fn tick(room: &mut Room, countdown: &mut Countdown) -> Option<Phase> {
    if countdown.remaining == 0 {
        return start(room);
    }
    room.broadcast(&ServerEvent::GameStarting { seconds_remaining: countdown.remaining });
    countdown.remaining -= 1;
    countdown.next_tick += Duration::from_secs(1);
    None
}

/// The countdown finished: start the game if both players are still seated and ready.
pub fn start(room: &mut Room) -> Option<Phase> {
    if !all_ready(room) {
        return Some(Phase::Lobby);
    }
    Some(Phase::Playing(playing::start(room)))
}

fn all_ready(room: &Room) -> bool {
    room.seats.iter().all(|seat| seat.as_ref().is_some_and(|s| s.ready))
}
