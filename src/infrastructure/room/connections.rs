//! Players coming and going: sockets that open and drop, and seats given up.

use log::{info, warn};

use crate::core::player::PlayerId;
use crate::infrastructure::{
    clock::unix_ms,
    protocol::{
        message::{ServerMsg, close_code},
        server_event::ServerEvent,
    },
};

use super::{
    phase::{Phase, lobby, playing},
    room::Room,
    seat::{Conn, ConnId, JoinStatus, Watcher},
    seat_requests,
};

/// Why a seated player is being removed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeaveReason {
    /// The player chose to leave.
    Left,
    /// The player's grace period ran out without a reconnect.
    TimedOut,
}

impl Room {
    /// A socket opened: give the player back their seat, seat them, let them knock, or let them watch.
    /// One socket per player: a newer one replaces the old, which is told to close.
    /// Every socket starts with a `welcome`. The others hear of a returning player
    /// only if they had been disconnected, not when a new tab took over.
    pub(super) fn attach(
        &mut self,
        phase: &Phase,
        player_id: PlayerId,
        username: String,
        key: Option<&str>,
        conn: Conn,
    ) {
        let username = self.distinct_name(player_id, username);
        if self.removed.contains(&player_id) {
            let _ =
                conn.tx.try_send(ServerMsg::Close { code: close_code::TURNED_AWAY, reason: "The host removed you" });
            return;
        }
        let replaced = if let Some(seat) = self.seat_mut(player_id) {
            let old = seat.conn.replace(conn);
            self.cancel_grace(player_id);
            self.welcome(phase, player_id);
            if old.is_none() {
                info!("room={} player={player_id} reconnected", self.game_id.short());
                let seat = self.seat_idx(player_id).expect("seated");
                let event = ServerEvent::Connection { seat, connected: true, grace_until: None };
                self.broadcast_except(&event, Some(player_id));
            }
            old
        } else if matches!(phase, Phase::Lobby) && self.seated_count() < 2 && self.may_sit(Some(player_id), key) {
            let old = self.remove_visitor(player_id).map(|watcher| watcher.conn);
            lobby::join(self, player_id, username, conn);
            self.restart_lobby_timer(phase);
            self.welcome(phase, player_id);
            if key == Some(self.invite_key.as_str()) {
                self.new_invite_key(); // Used up
            }
            old
        } else if matches!(phase, Phase::Lobby) && self.seated_count() == 1 && !self.has_bot() {
            seat_requests::knock(self, player_id, username, conn)
        } else if matches!(phase, Phase::Lobby) && self.seated_count() < 2 {
            // Nobody is seated, or only a bot, which can't let anyone in.
            let _ = conn.tx.try_send(ServerMsg::Close {
                code: close_code::NO_HOST,
                reason: "Nobody is in the room to let you in",
            });
            None
        } else if self.spectators.contains_key(&player_id) || self.can_spectate() {
            info!("room={} player={player_id} watching", self.game_id.short());
            let old = self.spectators.insert(player_id, Watcher { name: username, conn });
            self.welcome(phase, player_id);
            old.map(|watcher| watcher.conn)
        } else {
            info!("room={} player={player_id} turned away: full", self.game_id.short());
            let _ = conn.tx.try_send(ServerMsg::Close { code: close_code::ROOM_FULL, reason: "Room is full" });
            None
        };
        if let Some(old) = replaced {
            let _ = old.tx.try_send(ServerMsg::Close { code: close_code::REPLACED, reason: "Opened in another tab" });
        }
    }

    /// A name nobody can mistake for a seated player's: a copy of one gets " (2)".
    fn distinct_name(&self, player_id: PlayerId, name: String) -> String {
        let taken = self
            .seats
            .iter()
            .flatten()
            .any(|seat| seat.player_id != player_id && seat.username.to_lowercase() == name.to_lowercase());
        if taken { format!("{name} (2)") } else { name }
    }

    pub(super) fn rename(&mut self, player_id: PlayerId, name: String) {
        let name = self.distinct_name(player_id, name);
        let seat = self.seat_idx(player_id);
        if let Some(seated) = self.seat_mut(player_id) {
            seated.username = name.clone();
        } else if let Some(visitor) = self.spectators.get_mut(&player_id).or_else(|| self.knocking.get_mut(&player_id))
        {
            visitor.name = name.clone();
        } else {
            return;
        }
        self.broadcast(&ServerEvent::PlayerRenamed { player_id, seat, name });
    }

    pub(super) fn join_status(&self, phase: &Phase, player_id: Option<PlayerId>, key: Option<&str>) -> JoinStatus {
        if player_id.is_some_and(|id| self.seat(id).is_some()) {
            JoinStatus::Returning
        } else if matches!(phase, Phase::Lobby) && self.seated_count() < 2 {
            if self.may_sit(player_id, key) {
                JoinStatus::New
            } else if self.people_seated() == 0 {
                JoinStatus::NoHost
            } else {
                JoinStatus::Knock
            }
        } else if self.can_spectate()
            || (self.settings.allow_spectators && player_id.is_some_and(|id| self.spectators.contains_key(&id)))
        {
            JoinStatus::Spectator
        } else {
            JoinStatus::Full
        }
    }

    pub(super) fn network_disconnect(&mut self, phase: &Phase, player_id: PlayerId, conn_id: ConnId) -> Option<Phase> {
        if self.visitor(player_id).is_some_and(|watcher| watcher.conn.id == conn_id) {
            self.remove_visitor(player_id);
            return None;
        }

        let idx = self.seat_idx(player_id)?;
        let seat = self.seat_mut(player_id)?;
        // A disconnect from an older socket must not touch the current one.
        if !seat.conn.as_ref().is_some_and(|conn| conn.id == conn_id) {
            return None;
        }
        seat.conn = None;
        // The turn clock keeps running: a disconnected player's turns time out as usual.

        let grace = grace_seconds(phase);
        info!("room={} player={player_id} lost connection, seat kept for {grace}s", self.game_id.short());
        let deadline = self.start_grace(player_id, grace);
        self.broadcast(&ServerEvent::Connection { seat: idx, connected: false, grace_until: Some(unix_ms(deadline)) });
        // Before a game, someone who is gone is not ready: a game never starts without them.
        match phase {
            Phase::Playing(_) => None,
            _ => lobby::not_ready(self, phase, player_id).ok().flatten(),
        }
    }

    pub(super) fn leave(&mut self, phase: &mut Phase, player_id: PlayerId, reason: LeaveReason) -> Option<Phase> {
        self.cancel_grace(player_id);
        let watching = self.spectators.contains_key(&player_id);
        if self.remove_visitor(player_id).is_some() {
            // A knocking visitor never kept the room open, so their leaving closes nothing.
            if watching && self.is_empty() {
                self.shutdown("Everyone left");
            }
            return None;
        }

        let Some(idx) = self.seat_idx(player_id) else {
            warn!("room={} player={player_id} is not here but {reason:?}", self.game_id.short());
            return None;
        };
        info!("room={} player={player_id} gave up seat={} reason={reason:?}", self.game_id.short(), idx.as_usize());
        self.seats[idx.as_usize()] = None;

        match phase {
            Phase::Lobby | Phase::Countdown(_) => {
                self.broadcast(&ServerEvent::PlayerLeft { seat: idx });
                if self.is_empty() {
                    self.shutdown("Everyone left");
                }
                // A countdown can't go on with an empty seat.
                matches!(phase, Phase::Countdown(_)).then_some(Phase::Lobby)
            }
            Phase::Playing(game) => {
                let next = playing::on_leave(self, game, player_id, idx, reason);
                // The person left a bot: there is nobody to play with.
                if self.is_empty() {
                    self.shutdown("Everyone left");
                }
                next
            }
        }
    }
}

/// How long a disconnected player keeps their seat.
fn grace_seconds(phase: &Phase) -> u64 {
    match phase {
        Phase::Lobby | Phase::Countdown(_) => 600,
        Phase::Playing(_) => 120,
    }
}
