use std::time::Duration;

use log::warn;

use crate::{
    core::player::{PlayerId, PlayerIdx},
    infrastructure::{
        message::GameMessage,
        room::{room_command::RoomCommand, seat::Seat, state::Room},
        server_event::ServerEvent,
    },
};

use super::{Phase, playing};

const START_COUNTDOWN_SECONDS: u8 = 3;

/// Seats a player who subscribed but has no seat yet.
pub fn join(room: &mut Room, player_id: PlayerId, username: String) {
    let joined_before = room.seated_count();

    if joined_before >= 2 {
        warn!("PlayerJoined for {:?} but lobby is already full - ignored", player_id);
        // A visitor who only subscribed stays as a spectator if the room allows it, else is dropped.
        if !room.allow_spectators {
            room.spectators.remove(&player_id);
        }
        return;
    }
    if room.seat(player_id).is_some() {
        warn!("Duplicate PlayerJoined for {:?} - ignored", player_id);
        return;
    }
    let Some(conn) = room.spectators.remove(&player_id) else {
        warn!("PlayerJoined for unsubscribed player {:?}", player_id);
        return;
    };

    // Tell the newcomer who is already seated.
    for (i, seat) in room.seats.iter().enumerate() {
        if let Some(seat) = seat {
            let _ = conn.tx.send(GameMessage {
                to: None,
                event: ServerEvent::PlayerJoined {
                    player_id: seat.player_id,
                    player_idx: PlayerIdx(i),
                    username: seat.username.clone(),
                },
            });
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

pub fn ready(room: &mut Room, phase: &Phase, player_id: PlayerId) -> Option<Phase> {
    if !matches!(phase, Phase::Lobby) {
        return None;
    }
    let Some(seat) = room.seat_mut(player_id) else {
        warn!("PlayerReady for unknown player {:?}", player_id);
        return None;
    };
    if seat.ready {
        return None;
    }
    seat.ready = true;
    room.broadcast(&ServerEvent::PlayerReady { player_id });

    if !all_ready(room) {
        return None;
    }

    let tx = room.cmd_tx.clone();
    tokio::spawn(async move {
        for seconds in (1..=START_COUNTDOWN_SECONDS).rev() {
            if let Err(e) = tx.send(RoomCommand::GameStartingTick { seconds_remaining: seconds }) {
                warn!("Countdown aborted: failed to send GameStartingTick. Channel likely closed. Error: {:?}", e);
                break; // Stop wasting resources if the room is gone
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        let _ = tx.send(RoomCommand::StartGame);
    });

    Some(Phase::Countdown)
}

/// The countdown finished: start the game if both players are still seated and ready.
pub fn start(room: &mut Room, phase: &Phase) -> Option<Phase> {
    if !matches!(phase, Phase::Countdown) {
        return None;
    }
    if !all_ready(room) {
        return Some(Phase::Lobby);
    }
    Some(Phase::Playing(playing::start(room)))
}

fn all_ready(room: &Room) -> bool {
    room.seats.iter().all(|seat| seat.as_ref().is_some_and(|s| s.ready))
}
