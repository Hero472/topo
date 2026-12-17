use std::collections::HashMap;
use std::time::Duration;

use log::{debug, info, warn};
use tokio::{sync::mpsc, time::Instant};

use crate::core::{
    game::state::{Seconds, state_types::Seed},
    game_id::GameId,
    player::{PlayerId, PlayerIdx},
};
use crate::infrastructure::{
    error::ErrorCode,
    full_state::{build_full_state, build_game_over_full_state, build_lobby_full_state},
    message::{ReplyError, ReqId, ServerMsg, close_code},
    server_event::ServerEvent,
};

use super::{
    room_command::{LobbyAction, Request, RoomCommand},
    room_phase::{Phase, lobby, over, playing},
    seat::{Conn, ConnId, JoinStatus, Seat},
};

/// Most connections without a seat a room accepts.
const MAX_SPECTATORS: usize = 20;
/// How long a room may sit in the lobby: a room nobody joins, or two players who never get ready.
const LOBBY_TTL: Duration = Duration::from_secs(30 * 60);
/// How long the game-over screen stays open.
const OVER_TTL: Duration = Duration::from_secs(10 * 60);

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
    /// Connections without a seat.
    pub spectators: HashMap<PlayerId, Conn>,
    /// Seed for the next game, if one was set (tests). Otherwise a random seed is used.
    pub seed: Option<Seed>,
    pub cmd_tx: mpsc::UnboundedSender<RoomCommand>,
    /// When each disconnected player loses their seat.
    grace_deadlines: HashMap<PlayerId, Instant>,
    /// When the room closes if it is still in this phase. None while a game runs.
    expires_at: Option<Instant>,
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
            cmd_tx,
            grace_deadlines: HashMap::new(),
            expires_at: Some(Instant::now() + LOBBY_TTL),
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
            self.deliver(player_id, conn, ServerMsg::event(event.clone()));
        }
    }

    pub fn send_to(&self, player_id: PlayerId, event: ServerEvent) {
        debug!("Sending to player {:?}: {:?}", player_id, event);
        self.send_msg(player_id, ServerMsg::event(event));
    }

    /// Answers a request on the player's socket.
    fn reply(&self, player_id: PlayerId, req_id: Option<ReqId>, result: Result<(), ReplyError>) {
        debug!("Replying to {:?} ({:?}): {:?}", player_id, req_id, result);
        self.send_msg(player_id, ServerMsg::reply(req_id, result));
    }

    fn send_msg(&self, player_id: PlayerId, msg: ServerMsg) {
        let conn = self
            .seat(player_id)
            .and_then(|s| s.conn.as_ref())
            .or_else(|| self.spectators.get(&player_id));
        match conn {
            Some(conn) => self.deliver(player_id, conn, msg),
            None => warn!("Cannot send to {:?}: not connected", player_id),
        }
    }

    /// Tells every socket why the room is closing. Their sockets close after what is already queued.
    fn close_all(&self, reason: &'static str) {
        let seated = self.seats.iter().flatten().filter_map(|s| s.conn.as_ref().map(|conn| (s.player_id, conn)));
        let watching = self.spectators.iter().map(|(&id, conn)| (id, conn));
        for (player_id, conn) in seated.chain(watching) {
            self.deliver(player_id, conn, ServerMsg::Close { code: close_code::ROOM_CLOSED, reason });
        }
    }

    /// Queues a message on a socket. A socket whose outbox is full is too slow to keep up:
    /// it is disconnected like a dropped network, so its player gets the usual grace period.
    fn deliver(&self, player_id: PlayerId, conn: &Conn, msg: ServerMsg) {
        match conn.tx.try_send(msg) {
            Ok(()) => {}
            Err(mpsc::error::TrySendError::Full(_)) => {
                warn!("Outbox full for {:?}, disconnecting the slow socket", player_id);
                let _ = self.cmd_tx.send(RoomCommand::NetworkDisconnect { player_id, conn_id: conn.id });
            }
            Err(mpsc::error::TrySendError::Closed(_)) => warn!("Socket of {:?} is closed", player_id),
        }
    }

    // ── Deadlines ──
    // Nothing is scheduled with spawned tasks: the actor loop sleeps until `next_deadline`
    // and then calls `on_deadline`, so a timeout can never arrive late or for an old turn.

    /// The earliest moment something has to happen without a command.
    pub fn next_deadline(&self, phase: &Phase) -> Option<Instant> {
        let phase_deadline = match phase {
            Phase::Countdown(countdown) => Some(countdown.next_tick),
            Phase::Playing(playing) => Some(playing.turn_deadline),
            Phase::Lobby | Phase::Over(_) => None,
        };
        self.grace_deadlines.values().copied().chain(phase_deadline).chain(self.expires_at).min()
    }

    /// Handles every deadline that has passed by `now`.
    pub fn on_deadline(&mut self, phase: &mut Phase, now: Instant) {
        if self.expires_at.is_some_and(|expiry| expiry <= now) {
            info!("Room {} expired", self.game_id);
            self.expires_at = None;
            self.shutdown("Room expired");
            return;
        }

        let expired: Vec<PlayerId> = self
            .grace_deadlines
            .iter()
            .filter(|(_, deadline)| **deadline <= now)
            .map(|(&player_id, _)| player_id)
            .collect();
        for player_id in expired {
            if let Some(next) = self.grace_expired(phase, player_id) {
                self.enter(phase, next);
            }
        }

        let next = match phase {
            Phase::Countdown(countdown) if countdown.next_tick <= now => lobby::tick(self, countdown),
            Phase::Playing(playing) if playing.turn_deadline <= now => playing::timeout(self, playing),
            _ => None,
        };
        if let Some(next) = next {
            self.enter(phase, next);
        }
    }

    /// Moves to the next phase and sets when the room expires in it.
    fn enter(&mut self, phase: &mut Phase, next: Phase) {
        self.expires_at = match next {
            Phase::Lobby => Some(Instant::now() + LOBBY_TTL),
            Phase::Over(_) => Some(Instant::now() + OVER_TTL),
            Phase::Countdown(_) | Phase::Playing(_) => None,
        };
        *phase = next;
    }

    fn start_grace(&mut self, player_id: PlayerId, seconds: u64) {
        self.grace_deadlines.insert(player_id, Instant::now() + Duration::from_secs(seconds));
    }

    fn cancel_grace(&mut self, player_id: PlayerId) {
        self.grace_deadlines.remove(&player_id);
    }

    /// A disconnected player's grace period ran out: they lose their seat.
    fn grace_expired(&mut self, phase: &mut Phase, player_id: PlayerId) -> Option<Phase> {
        self.grace_deadlines.remove(&player_id);
        match self.seat(player_id) {
            Some(seat) if seat.conn.is_none() => self.leave(phase, player_id, LeaveReason::TimedOut),
            _ => None, // Reconnected in time, or already gone
        }
    }

    /// Closes every socket with `reason`, then stops the room.
    pub fn shutdown(&self, reason: &'static str) {
        self.close_all(reason);
        let _ = self.cmd_tx.send(RoomCommand::Shutdown);
    }

    // ── Commands ──

    pub fn handle(&mut self, phase: &mut Phase, cmd: RoomCommand) {
        debug!("Room {} handling {:?}", self.game_id, cmd);

        let next = match cmd {
            RoomCommand::Attach { player_id, username, conn_id, sender } => {
                self.attach(phase, player_id, username, Conn { id: conn_id, tx: sender });
                None
            }
            RoomCommand::CheckJoin { player_id, reply } => {
                let _ = reply.send(self.join_status(phase, player_id));
                None
            }
            RoomCommand::NetworkDisconnect { player_id, conn_id } => {
                self.network_disconnect(phase, player_id, conn_id);
                None
            }
            RoomCommand::SetSeed(seed) => {
                self.seed = Some(seed);
                None
            }
            RoomCommand::Request { player_id, req_id, request } => self.request(phase, player_id, req_id, request),
            RoomCommand::Shutdown => None, // Handled by the actor loop
        };

        if let Some(next) = next {
            self.enter(phase, next);
        }
    }

    /// Carries out a client request and sends its one reply, after the events it caused.
    fn request(&mut self, phase: &mut Phase, player_id: PlayerId, req_id: Option<ReqId>, request: Request) -> Option<Phase> {
        let result = match request {
            Request::Lobby(LobbyAction::Leave) => {
                // Answered first: once gone, the player has no socket here to answer on.
                self.reply(player_id, req_id, Ok(()));
                self.send_msg(player_id, ServerMsg::Close { code: close_code::LEFT, reason: "Left the room" });
                self.cancel_grace(player_id);
                return self.leave(phase, player_id, LeaveReason::Left);
            }
            Request::Lobby(LobbyAction::PlayerReady) => lobby::ready(self, phase, player_id),
            Request::Lobby(LobbyAction::PlayAgain) => match phase {
                Phase::Over(over) => over::play_again(self, over, player_id),
                _ => Err(ReplyError::new(ErrorCode::WrongPhase, "The game is not over")),
            },
            Request::Game(action) => match phase {
                Phase::Playing(playing) => playing::action(self, playing, player_id, action),
                Phase::Over(_) => Err(ReplyError::new(ErrorCode::GameOver, "The game is already over")),
                Phase::Lobby | Phase::Countdown(_) => Err(ReplyError::new(ErrorCode::WrongPhase, "The game has not started")),
            },
        };
        match result {
            Ok(next) => {
                self.reply(player_id, req_id, Ok(()));
                next
            }
            Err(error) => {
                self.reply(player_id, req_id, Err(error));
                None
            }
        }
    }

    /// A socket opened: give the player back their seat, seat them, or let them watch.
    /// One socket per player: a newer one replaces the old, which is told to close.
    fn attach(&mut self, phase: &Phase, player_id: PlayerId, username: String, conn: Conn) {
        let replaced = if let Some(seat) = self.seat_mut(player_id) {
            let old = seat.conn.replace(conn);
            let was_connected = old.is_some();
            self.reconnect(phase, player_id, was_connected);
            old
        } else if matches!(phase, Phase::Lobby) && self.seated_count() < 2 {
            lobby::join(self, player_id, username, conn);
            None
        } else if self.spectators.contains_key(&player_id) || self.can_spectate() {
            self.spectators.insert(player_id, conn)
        } else {
            warn!("{:?} can't join: no seat and no room to watch", player_id);
            let _ = conn.tx.try_send(ServerMsg::Close { code: close_code::ROOM_FULL, reason: "Room is full" });
            None
        };
        if let Some(old) = replaced {
            let _ = old.tx.try_send(ServerMsg::Close { code: close_code::REPLACED, reason: "Opened in another tab" });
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
        // The turn clock keeps running: a disconnected player's turns time out as usual.

        let grace = grace_seconds(phase);
        self.broadcast(&ServerEvent::PlayerDisconnected {
            player_id,
            player_idx: idx,
            grace_period_seconds: grace,
        });
        self.start_grace(player_id, grace);
    }

    /// A seated player has a new socket: send it the room's state. The others only hear
    /// about it if the player had been disconnected, not when a new tab took over.
    fn reconnect(&mut self, phase: &Phase, player_id: PlayerId, was_connected: bool) {
        self.cancel_grace(player_id);
        let Some(idx) = self.seat_idx(player_id) else { return };

        let (snapshot, turn_seconds_remaining) = match phase {
            Phase::Lobby | Phase::Countdown(_) => (
                Some(build_lobby_full_state(self.game_id.clone(), player_id, idx, &self.seats)),
                Seconds(0),
            ),
            Phase::Playing(playing) => (
                build_full_state(&playing.game, player_id, idx, playing.turn_seconds_remaining()),
                playing.turn_seconds_remaining(),
            ),
            Phase::Over(over) => (
                Some(build_game_over_full_state(player_id, idx, over.winner_id, over.winner_idx, over.reason.clone())),
                Seconds(0),
            ),
        };

        if let Some(event) = snapshot {
            self.send_to(player_id, event);
        }
        if !was_connected {
            self.broadcast(&ServerEvent::PlayerReconnected { player_id, player_idx: idx, turn_seconds_remaining });
        }
    }

    fn leave(&mut self, phase: &mut Phase, player_id: PlayerId, reason: LeaveReason) -> Option<Phase> {
        if self.spectators.remove(&player_id).is_some() {
            if self.is_empty() {
                self.shutdown("Everyone left");
            }
            return None;
        }

        let Some(idx) = self.seat_idx(player_id) else {
            warn!("{:?} for unknown player {:?}", reason, player_id);
            return None;
        };
        self.seats[idx.as_usize()] = None;

        match phase {
            Phase::Lobby | Phase::Countdown(_) => {
                self.broadcast(&ServerEvent::PlayerLeft { player_id, player_idx: idx });
                if self.is_empty() {
                    self.shutdown("Everyone left");
                }
                // A countdown can't go on with an empty seat.
                matches!(phase, Phase::Countdown(_)).then_some(Phase::Lobby)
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
        Phase::Lobby | Phase::Countdown(_) => 600,
        Phase::Playing(_) => 120,
        Phase::Over(_) => 300,
    }
}
