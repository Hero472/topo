use std::time::Duration;

use tokio::time::Instant;

use crate::{
    core::player::{PlayerId, PlayerIdx},
    infrastructure::{
        protocol::{
            error::ErrorCode,
            message::ReplyError,
            server_event::ServerEvent,
        },
        clock::unix_ms,
        room::{result::Score, seat::{Conn, Seat}, room::Room},
    },
};

use super::{Phase, playing};

const START_COUNTDOWN: Duration = Duration::from_secs(3);

/// Both players are ready; the game starts at `starts_at` unless one leaves first.
pub struct Countdown {
    pub starts_at: Instant,
}

/// Seats a newcomer in the first free seat and tells the others. The caller checked that a
/// seat is free, and sends the newcomer their `welcome`. Once full, nobody knocking can get in.
pub fn join(room: &mut Room, player_id: PlayerId, username: String, conn: Conn) {
    let free = room.seats.iter().position(Option::is_none).expect("fewer than 2 seated");
    log::info!("room={} player={player_id} sat down seat={free}", room.game_id.short());
    room.seats[free] = Some(Seat { player_id, username: username.clone(), conn: Some(conn), ready: false, bot: None });
    room.broadcast_except(&ServerEvent::PlayerJoined { seat: PlayerIdx(free), name: username }, Some(player_id));
    // A new pair: the score and who started last start over.
    room.score = Score::default();
    room.last_starter = None;
    if room.seated_count() == 2 {
        room.turn_away_knockers();
    }
}

pub fn ready(room: &mut Room, phase: &Phase, player_id: PlayerId) -> Result<Option<Phase>, ReplyError> {
    let Some(seat) = room.seat_mut(player_id) else {
        return Err(ReplyError::new(ErrorCode::NotAPlayer, "Only seated players can get ready"));
    };
    match phase {
        Phase::Lobby if !seat.ready => {}
        Phase::Lobby | Phase::Countdown(_) => return Ok(None), // Already ready
        Phase::Playing(_) => {
            return Err(ReplyError::new(ErrorCode::WrongPhase, "The game has already started"));
        }
    }
    seat.ready = true;
    let seat = room.seat_idx(player_id).expect("seated");
    room.broadcast(&ServerEvent::PlayerReady { seat, ready: true });

    if !all_ready(room) {
        return Ok(None);
    }

    let starts_at = Instant::now() + START_COUNTDOWN;
    room.broadcast(&ServerEvent::Countdown { starts_at: unix_ms(starts_at) });
    Ok(Some(Phase::Countdown(Countdown { starts_at })))
}

/// A player takes back their ready. During the countdown, that stops it.
pub fn not_ready(room: &mut Room, phase: &Phase, player_id: PlayerId) -> Result<Option<Phase>, ReplyError> {
    let Some(seat) = room.seat_mut(player_id) else {
        return Err(ReplyError::new(ErrorCode::NotAPlayer, "Only seated players can get ready"));
    };
    if matches!(phase, Phase::Playing(_)) {
        return Err(ReplyError::new(ErrorCode::WrongPhase, "The game has already started"));
    }
    if !seat.ready {
        return Ok(None);
    }
    seat.ready = false;
    let seat = room.seat_idx(player_id).expect("seated");
    room.broadcast(&ServerEvent::PlayerReady { seat, ready: false });
    Ok(matches!(phase, Phase::Countdown(_)).then_some(Phase::Lobby))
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
