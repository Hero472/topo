//! Sending messages to the sockets of a room.

use log::{debug, warn};
use tokio::sync::mpsc;

use crate::core::player::{PlayerId, PlayerIdx};
use crate::infrastructure::{
    clock::now_ms,
    protocol::{
        message::{PROTOCOL_VERSION, ReplyError, ReqId, ServerMsg, close_code},
        server_event::ServerEvent,
        views::You,
    },
};

use super::{command::RoomCommand, phase::Phase, room::Room, seat::Conn};

impl Room {
    /// Every open socket, with its player and seat (`None` for a spectator).
    pub(super) fn conns(&self) -> impl Iterator<Item = (PlayerId, Option<PlayerIdx>, &Conn)> {
        let seated = self.seats.iter().enumerate().filter_map(|(i, seat)| {
            let seat = seat.as_ref()?;
            Some((seat.player_id, Some(PlayerIdx(i)), seat.conn.as_ref()?))
        });
        let watching = self.spectators.iter().map(|(&id, watcher)| (id, None, &watcher.conn));
        seated.chain(watching)
    }

    /// Sends to every connected player and spectator.
    pub fn broadcast(&self, event: &ServerEvent) {
        self.broadcast_except(event, None);
    }

    /// Sends to everyone but `skip`.
    pub fn broadcast_except(&self, event: &ServerEvent, skip: Option<PlayerId>) {
        debug!("room={} to everyone: {event:?}", self.game_id.short());
        for (player_id, _, conn) in self.conns().filter(|(id, _, _)| Some(*id) != skip) {
            self.deliver(player_id, conn, ServerMsg::event(event.clone()));
        }
    }

    /// Sends to spectators only.
    pub fn broadcast_to_spectators(&self, event: &ServerEvent) {
        for (player_id, _, conn) in self.conns().filter(|(_, seat, _)| seat.is_none()) {
            self.deliver(player_id, conn, ServerMsg::event(event.clone()));
        }
    }

    /// Sends everyone their own version of an event, made by `event_for(seat)`.
    pub fn send_views(&self, event_for: impl Fn(Option<PlayerIdx>) -> ServerEvent) {
        for (player_id, seat, conn) in self.conns() {
            self.deliver(player_id, conn, ServerMsg::event(event_for(seat)));
        }
    }

    /// The first message on a new socket: who the player is and the room as they see it.
    pub fn welcome(&self, phase: &Phase, player_id: PlayerId) {
        let seat = self.seat_idx(player_id);
        self.send_to(
            player_id,
            ServerEvent::Welcome {
                protocol: PROTOCOL_VERSION,
                server_now: now_ms(),
                you: You { player_id, seat },
                room: Box::new(self.view(phase, seat)),
            },
        );
    }

    pub fn send_to(&self, player_id: PlayerId, event: ServerEvent) {
        debug!("room={} to player={player_id}: {event:?}", self.game_id.short());
        self.send_msg(player_id, ServerMsg::event(event));
    }

    /// Answers a request on the player's socket.
    pub(super) fn reply(&self, player_id: PlayerId, req_id: Option<ReqId>, result: Result<(), ReplyError>) {
        debug!("room={} reply to player={player_id} req_id={req_id:?}: {result:?}", self.game_id.short());
        self.send_msg(player_id, ServerMsg::reply(req_id, result));
    }

    pub(super) fn send_msg(&self, player_id: PlayerId, msg: ServerMsg) {
        let conn = self
            .seat(player_id)
            .and_then(|s| s.conn.as_ref())
            .or_else(|| self.visitor(player_id).map(|watcher| &watcher.conn));
        match conn {
            Some(conn) => self.deliver(player_id, conn, msg),
            None => debug!("room={} player={player_id} is not connected, message dropped", self.game_id.short()),
        }
    }

    /// Tells every socket why the room is closing. Their sockets close after what is already queued.
    pub(super) fn close_all(&self, reason: &'static str) {
        let knocking = self.knocking.iter().map(|(&id, watcher)| (id, &watcher.conn));
        for (player_id, conn) in self.conns().map(|(id, _, conn)| (id, conn)).chain(knocking) {
            self.deliver(player_id, conn, ServerMsg::Close { code: close_code::ROOM_CLOSED, reason });
        }
    }

    /// Queues a message on a socket. A socket whose outbox is full is too slow to keep up:
    /// it is disconnected like a dropped network, so its player gets the usual grace period.
    fn deliver(&self, player_id: PlayerId, conn: &Conn, msg: ServerMsg) {
        match conn.tx.try_send(msg) {
            Ok(()) => {}
            Err(mpsc::error::TrySendError::Full(_)) => {
                warn!("room={} player={player_id} too slow, disconnecting", self.game_id.short());
                let _ = self.cmd_tx.send(RoomCommand::NetworkDisconnect { player_id, conn_id: conn.id });
            }
            Err(mpsc::error::TrySendError::Closed(_)) => {
                debug!("room={} player={player_id} socket already closed", self.game_id.short())
            }
        }
    }
}
