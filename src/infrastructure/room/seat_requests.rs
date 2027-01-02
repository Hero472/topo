//! A spectator may take a free seat only if the seated player allows it. So may a visitor
//! who has only the code of a private room: they knock, and wait outside until let in.

use log::info;

use crate::core::player::PlayerId;
use crate::infrastructure::protocol::{
    error::ErrorCode,
    message::{ReplyError, ServerMsg, close_code},
    server_event::ServerEvent,
};

use super::{
    phase::{Phase, lobby},
    room::Room,
    seat::{Conn, Watcher},
};

/// Most visitors waiting at a room's door at once.
const MAX_KNOCKING: usize = 20;

/// A visitor with only the code asks the host to let them into a private lobby. They see
/// nothing of the room until then. Returns the socket this one replaces, if any.
pub fn knock(room: &mut Room, player_id: PlayerId, name: String, conn: Conn) -> Option<Conn> {
    let old = room.remove_visitor(player_id).map(|watcher| watcher.conn);
    if room.knocking.len() >= MAX_KNOCKING {
        let _ =
            conn.tx.try_send(ServerMsg::Close { code: close_code::ROOM_FULL, reason: "Too many people are waiting" });
        return old;
    }
    room.knocking.insert(player_id, Watcher { name: name.clone(), conn });
    room.send_to(player_id, ServerEvent::Knocking);
    ask(room, player_id, name);
    old
}

/// Adds a seat request and tells the seated players.
fn ask(room: &mut Room, player_id: PlayerId, name: String) {
    room.seat_requests.push(player_id);
    let event = ServerEvent::SeatRequested { player_id, name };
    for seat in room.seats.iter().flatten() {
        room.send_to(seat.player_id, event.clone());
    }
}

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
        let name = watcher.name.clone();
        ask(room, player_id, name);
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
        if let Some(knocker) = room.knocking.remove(&requester) {
            let _ = knocker
                .conn
                .tx
                .try_send(ServerMsg::Close { code: close_code::TURNED_AWAY, reason: "The host did not let you in" });
        }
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
    matches!(phase, Phase::Lobby) && room.seated_count() < 2
}

/// Moves a spectator or knocking visitor into the free seat; they get a new welcome as a player.
fn take_seat(room: &mut Room, phase: &Phase, player_id: PlayerId) {
    let watcher = room.remove_visitor(player_id).expect("a visitor");
    info!("room={} player={player_id} let in", room.game_id.short());
    lobby::join(room, player_id, watcher.name, watcher.conn);
    room.restart_lobby_timer(phase);
    room.welcome(phase, player_id);
}
