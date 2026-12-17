use std::collections::HashMap;
use std::time::Duration;

use log::{debug, warn};
use tokio::{sync::mpsc, task::JoinHandle};
use tokio_util::sync::CancellationToken;

use crate::core::{
    game::state::{Seconds, state_types::Seed},
    game_id::GameId,
    player::{PlayerId, PlayerIdx},
};
use crate::infrastructure::{
    error::ErrorCode,
    full_state::{build_full_state, build_game_over_full_state, build_lobby_full_state},
    message::GameMessage,
    server_event::ServerEvent,
};

use super::{
    room_command::RoomCommand,
    room_phase::{Phase, lobby, over, playing},
    seat::{Conn, ConnId, JoinStatus, Seat},
    utils::start_timer,
};

/// Most connections without a seat a room accepts.
const MAX_SPECTATORS: usize = 20;

/// Why a seated player is being removed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeaveReason {
    /// The player chose to leave.
    Left,
    /// The player's grace period ran out without a reconnect.
    TimedOut,
}

/// Everything a room owns except its phase. Joining, connections, reconnects and leaving
/// are handled here once; the phase modules only hold the game rules.
pub struct Room {
    pub game_id: GameId,
    pub turn_seconds: Seconds,
    pub allow_spectators: bool,
    /// Seat `i` holds the player with `PlayerIdx(i)`.
    pub seats: [Option<Seat>; 2],
    /// Connections without a seat: spectators, and visitors between subscribing and joining the lobby.
    pub spectators: HashMap<PlayerId, Conn>,
    /// Seed for the next game, if one was set (tests). Otherwise a random seed is used.
    pub seed: Option<Seed>,
    pub timer: Option<CancellationToken>,
    pub cmd_tx: mpsc::UnboundedSender<RoomCommand>,
    pending_disconnects: HashMap<PlayerId, JoinHandle<()>>,
}

impl Room {
    pub fn new(
        game_id: GameId,
        turn_seconds: Seconds,
        allow_spectators: bool,
        cmd_tx: mpsc::UnboundedSender<RoomCommand>,
    ) -> Self {
        Self {
            game_id,
            turn_seconds,
            allow_spectators,
            seats: [None, None],
            spectators: HashMap::new(),
            seed: None,
            timer: None,
            cmd_tx,
            pending_disconnects: HashMap::new(),
        }
    }

    // ── Seats ──

    pub fn seat_idx(&self, player_id: PlayerId) -> Option<PlayerIdx> {
        self.seats
            .iter()
            .position(|seat| seat.as_ref().is_some_and(|s| s.player_id == player_id))
            .map(PlayerIdx)
    }

    pub fn seat(&self, player_id: PlayerId) -> Option<&Seat> {
        self.seats.iter().flatten().find(|s| s.player_id == player_id)
    }

    pub fn seat_mut(&mut self, player_id: PlayerId) -> Option<&mut Seat> {
        self.seats.iter_mut().flatten().find(|s| s.player_id == player_id)
    }

    pub fn player_at(&self, idx: PlayerIdx) -> Option<PlayerId> {
        self.seats.get(idx.as_usize())?.as_ref().map(|s| s.player_id)
    }

    pub fn seated_count(&self) -> usize {
        self.seats.iter().flatten().count()
    }

    fn is_empty(&self) -> bool {
        self.seated_count() == 0 && self.spectators.is_empty()
    }

    /// Whether an unseated visitor can watch right now.
    fn can_spectate(&self) -> bool {
        self.allow_spectators && self.seated_count() == 2 && self.spectators.len() < MAX_SPECTATORS
    }

    // ── Sending ──

    /// Sends to every connected player and spectator.
    pub fn broadcast(&self, event: &ServerEvent) {
        debug!("Broadcasting event: {:?}", event);
        let seated = self
            .seats
            .iter()
            .flatten()
            .filter_map(|s| s.conn.as_ref().map(|conn| (s.player_id, conn)));
        let watching = self.spectators.iter().map(|(&id, conn)| (id, conn));
        for (player_id, conn) in seated.chain(watching) {
            if let Err(e) = conn.tx.send(GameMessage { to: None, event: event.clone() }) {
                warn!("Failed to broadcast to player {:?}: {}", player_id, e);
            }
        }
    }

    pub fn send_to(&self, player_id: PlayerId, event: ServerEvent) {
        debug!("Sending to player {:?}: {:?}", player_id, event);
        let conn = self
            .seat(player_id)
            .and_then(|s| s.conn.as_ref())
            .or_else(|| self.spectators.get(&player_id));
        match conn {
            Some(conn) => {
                if let Err(e) = conn.tx.send(GameMessage { to: Some(player_id), event }) {
                    warn!("Failed to send to player {:?}: {}", player_id, e);
                }
            }
            None => warn!("Cannot send to {:?}: not connected", player_id),
        }
    }

    // ── Timers ──

    pub fn cancel_timer(&mut self) {
        if let Some(token) = self.timer.take() {
            token.cancel();
        }
    }

    fn start_grace(&mut self, player_id: PlayerId, seconds: u64) {
        let tx = self.cmd_tx.clone();
        let handle = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(seconds)).await;
            let _ = tx.send(RoomCommand::DisconnectTimeout { player_id });
        });
        if let Some(old) = self.pending_disconnects.insert(player_id, handle) {
            old.abort();
        }
    }

    fn cancel_grace(&mut self, player_id: PlayerId) {
        if let Some(handle) = self.pending_disconnects.remove(&player_id) {
            handle.abort();
        }
    }

    pub fn shutdown(&self) {
        let _ = self.cmd_tx.send(RoomCommand::Shutdown);
    }

    // ── Commands ──

    pub fn handle(&mut self, phase: &mut Phase, cmd: RoomCommand) {
        debug!("Room {} handling {:?}", self.game_id, cmd);

        let next = match cmd {
            RoomCommand::SubscribePlayer { player_id, conn_id, sender } => {
                self.subscribe(phase, player_id, Conn { id: conn_id, tx: sender });
                None
            }
            RoomCommand::UnsubscribePlayer { player_id } => {
                self.spectators.remove(&player_id);
                None
            }
            RoomCommand::CheckJoin { player_id, reply } => {
                let _ = reply.send(self.join_status(phase, player_id));
                None
            }
            RoomCommand::PlayerJoined { player_id, username } => {
                if matches!(phase, Phase::Lobby | Phase::Countdown) {
                    lobby::join(self, player_id, username);
                }
                None
            }
            RoomCommand::NetworkDisconnect { player_id, conn_id } => {
                self.network_disconnect(phase, player_id, conn_id);
                None
            }
            RoomCommand::PlayerReconnected { player_id } => {
                self.reconnect(phase, player_id);
                None
            }
            RoomCommand::PlayerLeft { player_id } => {
                self.cancel_grace(player_id);
                self.leave(phase, player_id, LeaveReason::Left)
            }
            RoomCommand::DisconnectTimeout { player_id } => {
                self.pending_disconnects.remove(&player_id);
                match self.seat(player_id) {
                    Some(seat) if seat.conn.is_none() => self.leave(phase, player_id, LeaveReason::TimedOut),
                    _ => None, // Reconnected in time, or already gone
                }
            }
            RoomCommand::SetSeed(seed) => {
                self.seed = Some(seed);
                None
            }
            RoomCommand::PlayerReady { player_id } => lobby::ready(self, phase, player_id),
            RoomCommand::GameStartingTick { seconds_remaining } => {
                if matches!(phase, Phase::Countdown) {
                    self.broadcast(&ServerEvent::GameStarting { seconds_remaining });
                }
                None
            }
            RoomCommand::StartGame => lobby::start(self, phase),
            RoomCommand::PlayerAction { player_id, action } => match phase {
                Phase::Playing(playing) => playing::action(self, playing, player_id, action),
                Phase::Over(_) => {
                    self.send_to(player_id, ServerEvent::Error {
                        code: ErrorCode::GameOver,
                        message: Some("Game is already over".into()),
                        details: None,
                    });
                    None
                }
                _ => None,
            },
            RoomCommand::TurnTimeout { player_id } => match phase {
                Phase::Playing(playing) => playing::timeout(self, playing, player_id),
                _ => None,
            },
            RoomCommand::PlayAgain { player_id } => match phase {
                Phase::Over(over) => over::play_again(self, over, player_id),
                _ => None,
            },
            RoomCommand::Shutdown => None, // Handled by the actor loop
        };

        if let Some(next) = next {
            *phase = next;
        }
    }

    fn subscribe(&mut self, phase: &Phase, player_id: PlayerId, conn: Conn) {
        if let Some(seat) = self.seat_mut(player_id) {
            seat.conn = Some(conn);
            return;
        }

        let reconnecting = self.spectators.contains_key(&player_id);
        let waiting_to_join = matches!(phase, Phase::Lobby) && self.spectators.len() < MAX_SPECTATORS;
        if reconnecting || waiting_to_join || self.can_spectate() {
            self.spectators.insert(player_id, conn);
        } else {
            warn!("SubscribePlayer for {:?} refused: no seat and no room to watch", player_id);
        }
    }

    fn join_status(&self, phase: &Phase, player_id: PlayerId) -> JoinStatus {
        if self.seat(player_id).is_some() {
            JoinStatus::Returning
        } else if matches!(phase, Phase::Lobby) && self.seated_count() < 2 {
            JoinStatus::New
        } else if self.can_spectate() || (self.allow_spectators && self.spectators.contains_key(&player_id)) {
            JoinStatus::Spectator
        } else {
            JoinStatus::Full
        }
    }

    fn network_disconnect(&mut self, phase: &Phase, player_id: PlayerId, conn_id: ConnId) {
        if self.spectators.get(&player_id).is_some_and(|conn| conn.id == conn_id) {
            self.spectators.remove(&player_id);
            return;
        }

        let Some(idx) = self.seat_idx(player_id) else { return };
        let Some(seat) = self.seat_mut(player_id) else { return };
        // A disconnect from an older socket must not touch the current one.
        if !seat.conn.as_ref().is_some_and(|conn| conn.id == conn_id) {
            return;
        }
        seat.conn = None;

        if let Phase::Playing(playing) = phase {
            if idx == playing.game.current_turn() {
                self.cancel_timer();
            }
        }

        let grace = grace_seconds(phase);
        self.broadcast(&ServerEvent::PlayerDisconnected {
            player_id,
            player_idx: idx,
            grace_period_seconds: grace,
        });
        self.start_grace(player_id, grace);
    }

    fn reconnect(&mut self, phase: &Phase, player_id: PlayerId) {
        self.cancel_grace(player_id);

        let Some(idx) = self.seat_idx(player_id) else {
            warn!("PlayerReconnected for unknown player {:?}, ignoring", player_id);
            return;
        };

        let (snapshot, turn_seconds_remaining) = match phase {
            Phase::Lobby | Phase::Countdown => (
                Some(build_lobby_full_state(self.game_id.clone(), player_id, idx, &self.seats)),
                Seconds(0),
            ),
            Phase::Playing(playing) => (
                build_full_state(&playing.game, player_id, idx),
                playing.turn_seconds_remaining(self.turn_seconds),
            ),
            Phase::Over(over) => (
                Some(build_game_over_full_state(player_id, idx, over.winner_id, over.winner_idx, over.reason.clone())),
                Seconds(0),
            ),
        };

        if let Some(event) = snapshot {
            self.send_to(player_id, event);
        }
        self.broadcast(&ServerEvent::PlayerReconnected { player_id, player_idx: idx, turn_seconds_remaining });

        if let Phase::Playing(playing) = phase {
            if idx == playing.game.current_turn() {
                start_timer(player_id, self.turn_seconds, &mut self.timer, &self.cmd_tx);
            }
        }
    }

    fn leave(&mut self, phase: &mut Phase, player_id: PlayerId, reason: LeaveReason) -> Option<Phase> {
        if self.spectators.remove(&player_id).is_some() {
            if self.is_empty() {
                self.shutdown();
            }
            return None;
        }

        let Some(idx) = self.seat_idx(player_id) else {
            warn!("{:?} for unknown player {:?}", reason, player_id);
            return None;
        };
        self.seats[idx.as_usize()] = None;

        match phase {
            Phase::Lobby | Phase::Countdown => {
                self.broadcast(&ServerEvent::PlayerLeft { player_id, player_idx: idx });
                if self.is_empty() {
                    self.shutdown();
                }
                // A countdown can't go on with an empty seat.
                matches!(phase, Phase::Countdown).then_some(Phase::Lobby)
            }
            Phase::Playing(_) => playing::on_leave(self, player_id, idx, reason),
            Phase::Over(over) => {
                over::on_leave(self, over, player_id, idx);
                None
            }
        }
    }
}

/// How long a disconnected player keeps their seat.
fn grace_seconds(phase: &Phase) -> u64 {
    match phase {
        Phase::Lobby | Phase::Countdown => 600,
        Phase::Playing(_) => 120,
        Phase::Over(_) => 300,
    }
}
