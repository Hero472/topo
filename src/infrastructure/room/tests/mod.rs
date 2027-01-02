//! Room tests. They drive a real room actor through `RoomCommand`s, like the WebSocket
//! handler does, and run on tokio's paused clock: `sleep` advances time instantly and
//! exactly, so turn, countdown and grace deadlines are tested without real waiting.

use tokio::sync::mpsc;
use tokio::time::{Duration, sleep};
use uuid::Uuid;

use crate::core::game::actions::Action;
use crate::core::game::state::{Seconds, state_types::Seed};
use crate::core::game_id::GameId;
use crate::core::game_index::{HandIdx, StackIdx};
use crate::core::player::{PlayerId, PlayerIdx};
use crate::infrastructure::clock::now_ms;
use crate::infrastructure::protocol::error::ErrorCode;
use crate::infrastructure::protocol::message::{Reply, ReqId, ServerMsg, close_code};
use crate::infrastructure::protocol::server_event::{ServerEvent, TurnEnd};
use crate::infrastructure::protocol::views::{CardView, PhaseView, RoomView, You, Zone};
use crate::infrastructure::room::actor::room_actor;
use crate::infrastructure::room::command::{LobbyAction, Request, RoomCommand};
use crate::infrastructure::room::finished::{Contestant, FinishedGame, FinishedGames};
use crate::infrastructure::room::listing::{Listed, SharedListing};
use crate::infrastructure::room::result::{EndReason, GameResult, Score};
use crate::infrastructure::room::room::Room;
use crate::infrastructure::room::seat::{ConnId, JoinStatus, OUTBOX};
use crate::infrastructure::room::settings::{RoomSettings, Visibility};
use crate::infrastructure::room::thinkers::Thinkers;

mod bots;
mod chat;
mod expiry;
mod game_over;
mod invites;
mod listing;
mod lobby;
mod playing;
mod removal;
mod replies;
mod saving;
mod seat_requests;
mod settings;
mod spectators;

const TURN: u64 = 60;
/// Grace period while playing.
const GRACE: u64 = 120;

fn id(n: u128) -> PlayerId {
    PlayerId(Uuid::from_u128(n))
}

/// Lets the room actor process everything sent so far.
async fn settle() {
    sleep(Duration::from_millis(10)).await;
}

// ── Harness ──

struct TestRoom {
    cmd_tx: mpsc::UnboundedSender<RoomCommand>,
    shutdown_rx: mpsc::UnboundedReceiver<GameId>,
    listed: SharedListing,
    thinkers: Thinkers,
    /// The games it left to be saved.
    finished: mpsc::Receiver<FinishedGame>,
}

/// One WebSocket connection, seen from the client side.
struct Client {
    id: PlayerId,
    conn: u64,
    rx: mpsc::Receiver<ServerMsg>,
    /// Replies seen by `events`, kept for `rejection`.
    replies: Vec<Reply>,
    /// The close code the room sent, once `events` has seen it.
    closed: Option<u16>,
}

impl Client {
    /// Every message received since the last call, in order.
    fn messages(&mut self) -> Vec<ServerMsg> {
        let mut msgs = vec![];
        while let Ok(msg) = self.rx.try_recv() {
            msgs.push(msg);
        }
        msgs
    }

    /// The events received since the last call. Replies are set aside for `rejection`.
    fn events(&mut self) -> Vec<ServerEvent> {
        let mut events = vec![];
        for msg in self.messages() {
            match msg {
                ServerMsg::Event { event } => events.push(event),
                ServerMsg::Reply(reply) => self.replies.push(reply),
                ServerMsg::Close { code, .. } => self.closed = Some(code),
            }
        }
        events
    }

    /// The code of the first refused request so far.
    fn rejection(&mut self) -> Option<ErrorCode> {
        self.events();
        self.replies.iter().find_map(|r| r.error.as_ref().map(|e| e.code.clone()))
    }
}

impl TestRoom {
    /// A public room, so anyone with the code sits down. Private rooms are tested in `invites`.
    fn new(allow_spectators: bool) -> Self {
        Self::with(RoomSettings {
            turn_seconds: Seconds(TURN),
            allow_spectators,
            visibility: Visibility::Public,
            ..RoomSettings::default()
        })
    }

    fn with(settings: RoomSettings) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let (shutdown_tx, shutdown_rx) = mpsc::unbounded_channel();
        let listed = SharedListing::default();
        let thinkers = Thinkers::default();
        let alice = Some(id(1));
        let (finished_tx, finished) = FinishedGames::queue();
        let room =
            Room::new(GameId("test_room".into()), settings, alice, cmd_tx.clone(), thinkers.clone(), finished_tx);
        tokio::spawn(room_actor(room, listed.clone(), cmd_rx, shutdown_tx));
        // Seed 42 is even, so seat 0 (the first player to join) has the first turn.
        cmd_tx.send(RoomCommand::SetSeed(Seed(42))).unwrap();
        Self { cmd_tx, shutdown_rx, listed, thinkers, finished }
    }

    fn send(&self, cmd: RoomCommand) {
        self.cmd_tx.send(cmd).unwrap();
    }

    /// Opens a socket for `player_id`, like `RoomHandle::attach`.
    fn attach(&self, player_id: PlayerId, conn: u64, username: &str) -> Client {
        self.attach_with_key(player_id, conn, username, None)
    }

    /// Opens a socket from an invite link holding `key`.
    fn attach_with_key(&self, player_id: PlayerId, conn: u64, username: &str, key: Option<String>) -> Client {
        self.open(player_id, conn, username, false, key)
    }

    fn open(&self, player_id: PlayerId, conn: u64, username: &str, account: bool, key: Option<String>) -> Client {
        let (sender, rx) = mpsc::channel(OUTBOX);
        let (username, conn_id) = (username.into(), ConnId(conn));
        self.send(RoomCommand::Attach { player_id, username, account, key, conn_id, sender });
        Client { id: player_id, conn, rx, replies: vec![], closed: None }
    }

    /// Opens a socket for someone who is not seated: they watch if they may.
    fn connect(&self, player_id: PlayerId, conn: u64) -> Client {
        self.attach(player_id, conn, "Visitor")
    }

    /// Connects and, in a lobby with a free seat, takes it.
    async fn join(&self, n: u128, name: &str) -> Client {
        let client = self.attach(id(n), n as u64, name);
        settle().await;
        client
    }

    async fn check_join(&self, player_id: PlayerId) -> JoinStatus {
        let (reply, rx) = tokio::sync::oneshot::channel();
        self.send(RoomCommand::Preview { player_id: Some(player_id), key: None, reply });
        rx.await.unwrap().join
    }

    fn request(&self, player_id: PlayerId, req_id: Option<ReqId>, request: Request) {
        self.send(RoomCommand::Request { player_id, req_id, request });
    }

    fn act(&self, client: &Client, action: Action) {
        self.request(client.id, None, Request::Game(action));
    }

    fn leave(&self, player_id: PlayerId) {
        self.request(player_id, None, Request::Lobby(LobbyAction::Leave));
    }

    fn ready_one(&self, player_id: PlayerId) {
        self.request(player_id, None, Request::Lobby(LobbyAction::PlayerReady));
    }

    fn disconnect(&self, client: &Client) {
        self.send(RoomCommand::NetworkDisconnect { player_id: client.id, conn_id: ConnId(client.conn) });
    }

    /// Opens a new socket for a seated player.
    async fn reconnect(&self, player_id: PlayerId, conn: u64) -> Client {
        let client = self.connect(player_id, conn);
        settle().await;
        client
    }

    async fn ready(&self, a: &Client, b: &Client) {
        self.ready_one(a.id);
        self.ready_one(b.id);
        settle().await;
    }

    async fn is_shut_down(&mut self) -> bool {
        settle().await;
        self.shutdown_rx.try_recv().is_ok()
    }
}

/// A lobby with two seated players: Alice (seat 0) and Bob (seat 1).
async fn lobby(allow_spectators: bool) -> (TestRoom, Client, Client) {
    let room = TestRoom::new(allow_spectators);
    let alice = room.join(1, "Alice").await;
    let bob = room.join(2, "Bob").await;
    (room, alice, bob)
}

/// A started game. Alice has the first turn. Both inboxes are emptied.
async fn playing(allow_spectators: bool) -> (TestRoom, Client, Client) {
    let (room, mut alice, mut bob) = lobby(allow_spectators).await;
    room.ready(&alice, &bob).await;
    sleep(Duration::from_secs(3)).await; // the start countdown
    settle().await;
    assert!(
        alice.events().iter().any(|e| matches!(e, ServerEvent::GameStarted { game } if game.turn.seat == PlayerIdx(0)))
    );
    bob.events();
    (room, alice, bob)
}

fn has(events: &[ServerEvent], pred: impl Fn(&ServerEvent) -> bool) -> bool {
    events.iter().any(pred)
}

/// The seat whose turn timed out, if one did.
fn timed_out(events: &[ServerEvent]) -> Option<PlayerIdx> {
    events.iter().find_map(|e| match e {
        ServerEvent::Turn { seat, ended_by: TurnEnd::Timeout, .. } => Some(PlayerIdx(1 - seat.as_usize())),
        _ => None,
    })
}

/// The seat whose turn started, if one did.
fn turn_started(events: &[ServerEvent]) -> Option<PlayerIdx> {
    events.iter().find_map(|e| match e {
        ServerEvent::Turn { seat, .. } => Some(*seat),
        _ => None,
    })
}

/// The cards dealt into a hand, as this client saw them.
fn dealt(events: &[ServerEvent]) -> Vec<CardView> {
    events
        .iter()
        .filter_map(|e| match e {
            ServerEvent::CardMoved { from: Zone::Dealer, card, .. } => Some(*card),
            _ => None,
        })
        .collect()
}

/// The winner and why, from a `game_over` among `events`.
fn game_over(events: &[ServerEvent]) -> Option<(Option<PlayerIdx>, EndReason)> {
    result(events).map(|result| (result.winner, result.reason))
}

fn result(events: &[ServerEvent]) -> Option<GameResult> {
    events.iter().find_map(|e| match e {
        ServerEvent::GameOver { result, .. } => Some(result.clone()),
        _ => None,
    })
}

fn welcome(events: &[ServerEvent]) -> Option<(You, RoomView)> {
    events.iter().find_map(|e| match e {
        ServerEvent::Welcome { you, room, .. } => Some((you.clone(), (**room).clone())),
        _ => None,
    })
}

fn turn_seconds_remaining(room: &RoomView) -> Option<Seconds> {
    match &room.phase {
        // The paused test clock doesn't move the wall clock, so "now" is the welcome's time.
        PhaseView::Playing { game } => Some(Seconds(game.turn.ends_at.saturating_sub(now_ms()).div_ceil(1000))),
        _ => None,
    }
}

fn public() -> RoomSettings {
    RoomSettings { visibility: Visibility::Public, ..RoomSettings::default() }
}

fn slow_turns() -> RoomSettings {
    RoomSettings { turn_seconds: Seconds(120), ..RoomSettings::default() }
}

fn update_settings(room: &TestRoom, client: &Client, settings: RoomSettings) {
    room.request(client.id, None, Request::Lobby(LobbyAction::UpdateSettings { settings }));
}

fn answer(room: &TestRoom, seated: &Client, requester: &Client, accept: bool) {
    let answer = LobbyAction::AnswerSeatRequest { player_id: requester.id, accept };
    room.request(seated.id, None, Request::Lobby(answer));
}

fn say(room: &TestRoom, client: &Client, text: &str) {
    room.request(client.id, None, Request::Lobby(LobbyAction::Chat { text: text.into() }));
}

fn is_back(card: &CardView) -> bool {
    matches!(card, CardView::Back { .. })
}

fn replies(msgs: &[ServerMsg]) -> Vec<&Reply> {
    msgs.iter()
        .filter_map(|m| match m {
            ServerMsg::Reply(reply) => Some(reply),
            ServerMsg::Event { .. } | ServerMsg::Close { .. } => None,
        })
        .collect()
}
