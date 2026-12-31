use std::collections::{HashMap, HashSet};
use std::time::Duration;

use log::{debug, info, warn};
use tokio::{sync::mpsc, time::Instant};

use crate::ai::ladder::BotChoice;
use crate::core::{
    game::state::state_types::Seed,
    game_id::GameId,
    player::{PlayerId, PlayerIdx},
};
use crate::infrastructure::{
    clock::{now_ms, unix_ms},
    protocol::{
        error::ErrorCode,
        message::{PROTOCOL_VERSION, ReplyError, ReqId, ServerMsg, close_code},
        server_event::ServerEvent,
        views::{PhaseView, RoomView, SeatRequestView, SeatView, You},
    },
};

use super::{
    bot,
    chat::{self, Chat},
    command::{LobbyAction, Request, RoomCommand},
    listing,
    phase::{Phase, lobby, playing},
    removal,
    result::{GameResult, Score},
    seat::{Conn, ConnId, JoinStatus, Seat, Watcher},
    seat_requests,
    settings::{self, RoomSettings, Visibility},
    thinkers::Thinkers,
};
use crate::utils::invite_code;

/// Most connections without a seat a room accepts.
const MAX_SPECTATORS: usize = 20;
/// How long a room may sit in the lobby: a host nobody joins, two players who never get ready,
/// or a finished game nobody plays again.
/// Counted again from each time someone takes a seat, so a newcomer always gets the full time.
const LOBBY_TTL: Duration = Duration::from_secs(30 * 60);
/// How long a new room waits for its first player. Whoever opens a room connects at once,
/// so one that stays empty is abandoned.
const EMPTY_TTL: Duration = Duration::from_secs(5 * 60);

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
    pub settings: RoomSettings,
    /// Who created the room. They host it while seated; see `host`.
    pub creator: Option<PlayerId>,
    /// Seat `i` holds the player with `PlayerIdx(i)`.
    pub seats: [Option<Seat>; 2],
    /// Connections without a seat.
    pub spectators: HashMap<PlayerId, Watcher>,
    /// Visitors with only the code, waiting for the host to let them into a private lobby.
    pub knocking: HashMap<PlayerId, Watcher>,
    /// Spectators and knocking visitors asking for the free seat, oldest first. The seated player decides.
    pub seat_requests: Vec<PlayerId>,
    /// The invite link's secret. It seats its holder in a private lobby without knocking,
    /// once: it changes when used.
    invite_key: String,
    /// Sessions the host removed. They can't come back.
    pub removed: HashSet<PlayerId>,
    /// How the last game ended, until the next one starts.
    pub last_result: Option<GameResult>,
    pub score: Score,
    /// Who started the last game; the other player starts the next one.
    pub last_starter: Option<PlayerIdx>,
    pub chat: Chat,
    /// Seed for the next game, if one was set (tests). Otherwise a random seed is used.
    pub seed: Option<Seed>,
    pub cmd_tx: mpsc::UnboundedSender<RoomCommand>,
    /// When each disconnected player loses their seat.
    grace_deadlines: HashMap<PlayerId, Instant>,
    /// When the room closes if it is still in this phase. None while a game runs.
    expires_at: Option<Instant>,
    /// Where the bot waits for its turn to think.
    pub thinkers: Thinkers,
    /// Numbers the bot's answers, so the room knows the one it waits for.
    bot_tickets: u64,
}

impl Room {
    pub fn new(
        game_id: GameId,
        settings: RoomSettings,
        creator: Option<PlayerId>,
        cmd_tx: mpsc::UnboundedSender<RoomCommand>,
        thinkers: Thinkers,
    ) -> Self {
        // A bot takes the second seat at once, and the creator gets the first.
        let seats = [None, settings.bot.map(BotChoice::seat)];
        Self {
            game_id,
            settings,
            creator,
            seats,
            spectators: HashMap::new(),
            knocking: HashMap::new(),
            seat_requests: Vec::new(),
            invite_key: invite_code::invite_key(),
            removed: HashSet::new(),
            last_result: None,
            score: Score::default(),
            last_starter: None,
            chat: Chat::default(),
            seed: None,
            cmd_tx,
            grace_deadlines: HashMap::new(),
            expires_at: Some(Instant::now() + EMPTY_TTL),
            thinkers,
            bot_tickets: 0,
        }
    }

    // ── Seats ──

    pub fn seat_idx(&self, player_id: PlayerId) -> Option<PlayerIdx> {
        self.seats.iter().position(|seat| seat.as_ref().is_some_and(|s| s.player_id == player_id)).map(PlayerIdx)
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

    /// Whether a bot sits in one of the seats.
    pub fn has_bot(&self) -> bool {
        self.seats.iter().flatten().any(|seat| seat.bot.is_some())
    }

    /// Seated people, bots left out.
    fn people_seated(&self) -> usize {
        self.seats.iter().flatten().filter(|seat| seat.bot.is_none()).count()
    }

    /// The seat that may change the settings: the creator's, or if the creator has no
    /// seat, whichever person is seated, so a room is never left without a host.
    pub fn host(&self) -> Option<PlayerIdx> {
        self.creator.and_then(|creator| self.seat_idx(creator)).or_else(|| {
            self.seats.iter().position(|seat| seat.as_ref().is_some_and(|s| s.bot.is_none())).map(PlayerIdx)
        })
    }

    /// Takes back everyone's ready, after a game or a change of settings. A bot is ready again at once.
    pub fn unready_people(&mut self) {
        for seat in self.seats.iter_mut().flatten() {
            seat.ready = seat.bot.is_some();
        }
    }

    /// Puts the bot of the settings in its seat, after the setting changed between games:
    /// the old bot, if any, goes, and the new one takes its seat or the free one. It is a new
    /// pair, so the score starts over. Everyone gets the room again, as on a resync.
    pub fn seat_bot(&mut self, phase: &Phase) {
        let old = self.seats.iter().position(|seat| seat.as_ref().is_some_and(|s| s.bot.is_some()));
        if let Some(old) = old {
            self.seats[old] = None;
        }
        if let Some(choice) = self.settings.bot {
            let free =
                old.or_else(|| self.seats.iter().rposition(Option::is_none)).expect("checked: a seat for the bot");
            self.seats[free] = Some(choice.seat());
            self.turn_away_knockers();
        }
        info!("room={} bot={}", self.game_id.short(), self.settings.bot.map_or("none", BotChoice::name));
        self.score = Score::default();
        self.last_starter = None;
        let everyone: Vec<PlayerId> = self.conns().map(|(id, _, _)| id).collect();
        for player_id in everyone {
            self.welcome(phase, player_id);
        }
    }

    pub(super) fn next_bot_ticket(&mut self) -> u64 {
        self.bot_tickets += 1;
        self.bot_tickets
    }

    /// Closes every spectator's socket and forgets them. Knocking visitors keep their requests.
    pub fn dismiss_spectators(&mut self, reason: &'static str) {
        for watcher in self.spectators.values() {
            let _ = watcher.conn.tx.try_send(ServerMsg::Close { code: close_code::ROOM_CLOSED, reason });
        }
        self.spectators.clear();
        let knocking = &self.knocking;
        self.seat_requests.retain(|id| knocking.contains_key(id));
    }

    /// A spectator or a knocking visitor.
    fn visitor(&self, player_id: PlayerId) -> Option<&Watcher> {
        self.spectators.get(&player_id).or_else(|| self.knocking.get(&player_id))
    }

    /// Removes a spectator or knocking visitor and any seat request of theirs.
    pub fn remove_visitor(&mut self, player_id: PlayerId) -> Option<Watcher> {
        self.seat_requests.retain(|&id| id != player_id);
        self.spectators.remove(&player_id).or_else(|| self.knocking.remove(&player_id))
    }

    /// Both seats are taken: closes the door on everyone still knocking.
    pub fn turn_away_knockers(&mut self) {
        for watcher in self.knocking.values() {
            let _ = watcher
                .conn
                .tx
                .try_send(ServerMsg::Close { code: close_code::ROOM_FULL, reason: "The room filled up" });
        }
        self.knocking.clear();
        let spectators = &self.spectators;
        self.seat_requests.retain(|id| spectators.contains_key(id));
    }

    pub fn is_host(&self, player_id: PlayerId) -> bool {
        self.host().is_some_and(|host| self.player_at(host) == Some(player_id))
    }

    /// Whether a visitor may take a free lobby seat without knocking: the room is public,
    /// they created it, or they hold the invite link.
    fn may_sit(&self, player_id: Option<PlayerId>, key: Option<&str>) -> bool {
        self.settings.visibility == Visibility::Public
            || player_id.is_some_and(|id| self.creator == Some(id))
            || key == Some(self.invite_key.as_str())
    }

    /// Replaces the invite link, so the old one stops working, and gives the new one to the host.
    fn new_invite_key(&mut self) {
        self.invite_key = invite_code::invite_key();
        if let Some(host) = self.host().and_then(|idx| self.player_at(idx)) {
            self.send_to(host, ServerEvent::InviteLink { key: self.invite_key.clone() });
        }
    }

    /// Nobody is left to keep the room open. A bot alone doesn't, and in a room with a bot,
    /// spectators don't either: they came to watch the person play.
    fn is_empty(&self) -> bool {
        self.people_seated() == 0 && (self.spectators.is_empty() || self.has_bot())
    }

    /// Whether an unseated visitor can watch right now.
    fn can_spectate(&self) -> bool {
        self.settings.allow_spectators && self.seated_count() == 2 && self.spectators.len() < MAX_SPECTATORS
    }

    // ── Sending ──

    /// Every open socket, with its player and seat (`None` for a spectator).
    fn conns(&self) -> impl Iterator<Item = (PlayerId, Option<PlayerIdx>, &Conn)> {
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

    /// The room as the player in `viewer`'s seat sees it, or a spectator for `None`.
    pub fn view(&self, phase: &Phase, viewer: Option<PlayerIdx>) -> RoomView {
        let seats = self.seats.each_ref().map(|seat| {
            seat.as_ref().map(|s| SeatView {
                player_id: s.player_id,
                name: s.username.clone(),
                ready: s.ready,
                connected: s.conn.is_some() || s.bot.is_some(),
                grace_until: self.grace_deadlines.get(&s.player_id).map(|&deadline| unix_ms(deadline)),
                bot: s.bot,
            })
        });
        let phase = match phase {
            Phase::Lobby => PhaseView::Lobby,
            Phase::Countdown(countdown) => PhaseView::Countdown { starts_at: unix_ms(countdown.starts_at) },
            Phase::Playing(playing) => PhaseView::Playing { game: playing.view(viewer) },
        };
        RoomView {
            settings: self.settings.clone(),
            host: self.host(),
            seats,
            spectators: self.spectators.len(),
            // Only the seated player decides, so only they see who is asking.
            seat_requests: if viewer.is_some() { self.seat_request_views() } else { vec![] },
            invite_key: (viewer.is_some() && viewer == self.host()).then(|| self.invite_key.clone()),
            watchers: if viewer.is_some() && viewer == self.host() { self.watcher_views() } else { vec![] },
            last_result: self.last_result.clone(),
            score: self.score,
            chat: if self.settings.chat { self.chat.history_for(viewer.is_none()) } else { vec![] },
            phase,
        }
    }

    pub fn seat_request_views(&self) -> Vec<SeatRequestView> {
        self.seat_requests
            .iter()
            .filter_map(|&id| self.visitor(id).map(|w| SeatRequestView { player_id: id, name: w.name.clone() }))
            .collect()
    }

    /// Who is watching, for the host to remove someone.
    fn watcher_views(&self) -> Vec<SeatRequestView> {
        self.spectators.iter().map(|(&player_id, w)| SeatRequestView { player_id, name: w.name.clone() }).collect()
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
    fn reply(&self, player_id: PlayerId, req_id: Option<ReqId>, result: Result<(), ReplyError>) {
        debug!("room={} reply to player={player_id} req_id={req_id:?}: {result:?}", self.game_id.short());
        self.send_msg(player_id, ServerMsg::reply(req_id, result));
    }

    fn send_msg(&self, player_id: PlayerId, msg: ServerMsg) {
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
    fn close_all(&self, reason: &'static str) {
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

    // ── Deadlines ──
    // Nothing is scheduled with spawned tasks: the actor loop sleeps until `next_deadline`
    // and then calls `on_deadline`, so a timeout can never arrive late or for an old turn.

    /// The earliest moment something has to happen without a command.
    pub fn next_deadline(&self, phase: &Phase) -> Option<Instant> {
        let phase_deadline = match phase {
            Phase::Countdown(countdown) => Some(countdown.starts_at),
            Phase::Playing(playing) => Some(playing.turn_deadline),
            Phase::Lobby => None,
        };
        let bot_due = match phase {
            Phase::Playing(playing) => playing.bot.due,
            _ => None,
        };
        self.grace_deadlines.values().copied().chain(phase_deadline).chain(bot_due).chain(self.expires_at).min()
    }

    /// Handles every deadline that has passed by `now`.
    pub fn on_deadline(&mut self, phase: &mut Phase, now: Instant) {
        if self.expires_at.is_some_and(|expiry| expiry <= now) {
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
            Phase::Countdown(countdown) if countdown.starts_at <= now => lobby::start(self),
            Phase::Playing(playing) if playing.turn_deadline <= now => playing::timeout(self, playing),
            Phase::Playing(playing) if playing.bot.due.is_some_and(|due| due <= now) => {
                bot::think(self, playing);
                None
            }
            _ => None,
        };
        if let Some(next) = next {
            self.enter(phase, next);
        }
        self.bot_step(phase);
    }

    /// Lets a bot whose turn has begun draw and plan its first action.
    fn bot_step(&mut self, phase: &mut Phase) {
        if let Some(next) = bot::step(self, phase) {
            self.enter(phase, next);
        }
    }

    /// Moves to the next phase and sets when the room expires in it.
    fn enter(&mut self, phase: &mut Phase, next: Phase) {
        self.expires_at = match next {
            Phase::Lobby => Some(Instant::now() + LOBBY_TTL),
            Phase::Countdown(_) | Phase::Playing(_) => None,
        };
        *phase = next;
    }

    /// Someone took a seat: in the lobby, the room's time starts over.
    pub(super) fn restart_lobby_timer(&mut self, phase: &Phase) {
        if matches!(phase, Phase::Lobby) {
            self.expires_at = Some(Instant::now() + LOBBY_TTL);
        }
    }

    fn start_grace(&mut self, player_id: PlayerId, seconds: u64) -> Instant {
        let deadline = Instant::now() + Duration::from_secs(seconds);
        self.grace_deadlines.insert(player_id, deadline);
        deadline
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
        info!("room={} closing: {reason}", self.game_id.short());
        self.close_all(reason);
        let _ = self.cmd_tx.send(RoomCommand::Shutdown);
    }

    // ── Commands ──

    pub fn handle(&mut self, phase: &mut Phase, cmd: RoomCommand) {
        debug!("room={} handling {cmd:?}", self.game_id.short());

        let next = match cmd {
            RoomCommand::Attach { player_id, username, key, conn_id, sender } => {
                self.attach(phase, player_id, username, key.as_deref(), Conn { id: conn_id, tx: sender });
                None
            }
            RoomCommand::Preview { player_id, key, reply } => {
                let _ = reply.send(listing::preview(self, phase, player_id, key.as_deref()));
                None
            }
            RoomCommand::Rename { player_id, name } => {
                self.rename(player_id, name);
                None
            }
            RoomCommand::NetworkDisconnect { player_id, conn_id } => self.network_disconnect(phase, player_id, conn_id),
            RoomCommand::SetSeed(seed) => {
                self.seed = Some(seed);
                None
            }
            RoomCommand::Request { player_id, req_id, request } => self.request(phase, player_id, req_id, request),
            RoomCommand::BotAction { ticket, answer } => match phase {
                Phase::Playing(playing) => bot::answer(self, playing, ticket, answer),
                Phase::Lobby | Phase::Countdown(_) => None, // The game ended while it thought
            },
            RoomCommand::Shutdown => None, // Handled by the actor loop
        };

        if let Some(next) = next {
            self.enter(phase, next);
        }
        self.bot_step(phase);
    }

    /// Carries out a client request and sends its one reply, after the events it caused.
    fn request(
        &mut self,
        phase: &mut Phase,
        player_id: PlayerId,
        req_id: Option<ReqId>,
        request: Request,
    ) -> Option<Phase> {
        if self.knocking.contains_key(&player_id) && request != Request::Lobby(LobbyAction::Leave) {
            self.reply(
                player_id,
                req_id,
                Err(ReplyError::new(ErrorCode::NotAPlayer, "Wait for the host to let you in")),
            );
            return None;
        }
        let result = match request {
            Request::Lobby(LobbyAction::Leave) => {
                // Answered first: once gone, the player has no socket here to answer on.
                self.reply(player_id, req_id, Ok(()));
                self.send_msg(player_id, ServerMsg::Close { code: close_code::LEFT, reason: "Left the room" });
                return self.leave(phase, player_id, LeaveReason::Left);
            }
            Request::Lobby(LobbyAction::Resync) => {
                self.welcome(phase, player_id);
                Ok(None)
            }
            Request::Lobby(LobbyAction::PlayerReady | LobbyAction::PlayAgain) => lobby::ready(self, phase, player_id),
            Request::Lobby(LobbyAction::NotReady) => lobby::not_ready(self, phase, player_id),
            Request::Lobby(LobbyAction::Chat { text }) => chat::say(self, player_id, &text),
            Request::Lobby(LobbyAction::React { reaction }) => chat::react(self, player_id, reaction),
            Request::Lobby(LobbyAction::UpdateSettings { settings: new }) => {
                settings::update(self, phase, player_id, new)
            }
            Request::Lobby(LobbyAction::NewInviteLink) if self.is_host(player_id) => {
                self.new_invite_key();
                Ok(None)
            }
            Request::Lobby(LobbyAction::NewInviteLink) => {
                Err(ReplyError::new(ErrorCode::NotHost, "Only the host can make a new link"))
            }
            Request::Lobby(LobbyAction::Remove { player_id: target }) => {
                removal::remove(self, phase, player_id, target)
            }
            Request::Lobby(LobbyAction::RequestSeat) => seat_requests::request(self, phase, player_id),
            Request::Lobby(LobbyAction::AnswerSeatRequest { player_id: requester, accept }) => {
                seat_requests::answer(self, phase, player_id, requester, accept)
            }
            Request::Game(action) => match phase {
                Phase::Playing(playing) => playing::action(self, playing, player_id, action),
                Phase::Lobby | Phase::Countdown(_) => {
                    Err(ReplyError::new(ErrorCode::WrongPhase, "The game has not started"))
                }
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

    /// A socket opened: give the player back their seat, seat them, let them knock, or let them watch.
    /// One socket per player: a newer one replaces the old, which is told to close.
    /// Every socket starts with a `welcome`. The others hear of a returning player
    /// only if they had been disconnected, not when a new tab took over.
    fn attach(&mut self, phase: &Phase, player_id: PlayerId, username: String, key: Option<&str>, conn: Conn) {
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

    fn rename(&mut self, player_id: PlayerId, name: String) {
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

    fn network_disconnect(&mut self, phase: &Phase, player_id: PlayerId, conn_id: ConnId) -> Option<Phase> {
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
