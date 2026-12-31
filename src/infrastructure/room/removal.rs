//! The host may send anyone else away: a spectator, someone knocking, or, between games,
//! the other player. Whoever is removed can't come back with the same session.

use log::info;

use crate::core::player::PlayerId;
use crate::infrastructure::protocol::{
    error::ErrorCode,
    message::{ReplyError, ServerMsg, close_code},
};

use super::{
    phase::Phase,
    room::{LeaveReason, Room},
};

const REMOVED: &str = "The host removed you";

pub fn remove(
    room: &mut Room,
    phase: &mut Phase,
    host: PlayerId,
    target: PlayerId,
) -> Result<Option<Phase>, ReplyError> {
    if !room.is_host(host) {
        return Err(ReplyError::new(ErrorCode::NotHost, "Only the host can remove someone"));
    }
    if target == host {
        return Err(ReplyError::new(ErrorCode::NotAPlayer, "Use leave to leave the room"));
    }
    if let Some(visitor) = room.remove_visitor(target) {
        let _ = visitor.conn.tx.try_send(ServerMsg::Close { code: close_code::TURNED_AWAY, reason: REMOVED });
        room.removed.insert(target);
        return Ok(None);
    }
    let Some(seat) = room.seat(target) else {
        return Err(ReplyError::new(ErrorCode::NotAPlayer, "Nobody with that id is in the room"));
    };
    if seat.bot.is_some() {
        return Err(ReplyError::new(ErrorCode::NotAPlayer, "Change the room's bot setting to remove the bot"));
    }
    if matches!(phase, Phase::Playing(_)) {
        return Err(ReplyError::new(ErrorCode::WrongPhase, "Players can't be removed during a game"));
    }
    if let Some(conn) = &seat.conn {
        let _ = conn.tx.try_send(ServerMsg::Close { code: close_code::TURNED_AWAY, reason: REMOVED });
    }
    info!("room={} player={target} removed by the host", room.game_id.short());
    room.removed.insert(target);
    Ok(room.leave(phase, target, LeaveReason::Left))
}
