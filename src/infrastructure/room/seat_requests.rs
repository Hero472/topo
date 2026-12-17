//! A spectator may take a free seat only if the seated player allows it.

use log::info;

use crate::core::player::PlayerId;
use crate::infrastructure::{error::ErrorCode, message::ReplyError, server_event::ServerEvent};

use super::{room_phase::{Phase, lobby}, state::Room};

/// A spectator asks for the free seat. With nobody seated to ask, they get it straight away.
pub fn request(room: &mut Room, phase: &Phase, player_id: PlayerId) -> Result<Option<Phase>, ReplyError> {
    if room.seat(player_id).is_some() {
        return Err(ReplyError::new(ErrorCode::AlreadySeated, "You already have a seat"));
    }
    let Some(watcher) = room.spectators.get(&player_id) else {
        return Err(ReplyError::new(ErrorCode::NotAPlayer, "You are not in this room"));
    };
    if !seat_free(room, phase) {
        return Err(ReplyError::new(ErrorCode::NoFreeSeat, "There is no free seat"));
    }
    if room.seated_count() == 0 {
        take_seat(room, phase, player_id);
        return Ok(None);
    }
    if !room.seat_requests.contains(&player_id) {
        let event = ServerEvent::SeatRequested { player_id, name: watcher.name.clone() };
        room.seat_requests.push(player_id);
        for seat in room.seats.iter().flatten() {
            room.send_to(seat.player_id, event.clone());
        }
    }
    Ok(None)
}

/// The seated player answers a spectator's request.
pub fn answer(
    room: &mut Room,
    phase: &Phase,
    player_id: PlayerId,
    requester: PlayerId,
    accept: bool,
) -> Result<Option<Phase>, ReplyError> {
    if room.seat(player_id).is_none() {
        return Err(ReplyError::new(ErrorCode::NotAPlayer, "Only seated players can answer"));
    }
    let Some(pos) = room.seat_requests.iter().position(|&id| id == requester) else {
        return Err(ReplyError::new(ErrorCode::NoSeatRequest, "That request is not waiting"));
    };
    room.seat_requests.remove(pos);
    if !accept {
        room.send_to(requester, ServerEvent::SeatRequestDeclined);
        return Ok(None);
    }
    if !seat_free(room, phase) {
        return Err(ReplyError::new(ErrorCode::NoFreeSeat, "The seat was taken"));
    }
    take_seat(room, phase, requester);
    Ok(None)
}

/// Seats can change hands only between games.
fn seat_free(room: &Room, phase: &Phase) -> bool {
    matches!(phase, Phase::Lobby | Phase::Over(_)) && room.seated_count() < 2
}

/// Moves a spectator into the free seat; they get a new welcome as a player.
fn take_seat(room: &mut Room, phase: &Phase, player_id: PlayerId) {
    let watcher = room.remove_spectator(player_id).expect("a spectator");
    info!("Spectator {:?} takes the free seat", player_id);
    lobby::join(room, player_id, watcher.name, watcher.conn);
    room.welcome(phase, player_id);
}
