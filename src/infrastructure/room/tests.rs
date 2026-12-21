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
use crate::infrastructure::protocol::error::ErrorCode;
use crate::infrastructure::protocol::message::{ReqId, Reply, ServerMsg, close_code};
use crate::infrastructure::room::room_actor::room_actor;
use crate::infrastructure::room::room_command::{LobbyAction, Request, RoomCommand};
use crate::infrastructure::room::seat::{ConnId, JoinStatus, OUTBOX};
use crate::infrastructure::room::listing::{Listed, SharedListing};
use crate::infrastructure::room::result::{EndReason, GameResult, Score};
use crate::infrastructure::room::settings::{RoomSettings, Visibility};
use crate::infrastructure::protocol::server_event::{ServerEvent, TurnEnd};
use crate::infrastructure::clock::now_ms;
use crate::infrastructure::protocol::views::{CardView, PhaseView, RoomView, You, Zone};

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
    /// A public room, so anyone with the code sits down. Private rooms are tested under "Knocking".
    fn new(allow_spectators: bool) -> Self {
        Self::with(RoomSettings { turn_seconds: Seconds(TURN), allow_spectators, visibility: Visibility::Public, ..RoomSettings::default() })
    }

    fn with(settings: RoomSettings) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let (shutdown_tx, shutdown_rx) = mpsc::unbounded_channel();
        let listed = SharedListing::default();
        tokio::spawn(room_actor(
            GameId("test_room".into()),
            settings,
            Some(id(1)), // Alice
            listed.clone(),
            cmd_rx,
            cmd_tx.clone(),
            shutdown_tx,
        ));
        // Seed 42 is even, so seat 0 (the first player to join) has the first turn.
        cmd_tx.send(RoomCommand::SetSeed(Seed(42))).unwrap();
        Self { cmd_tx, shutdown_rx, listed }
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
        let (sender, rx) = mpsc::channel(OUTBOX);
        self.send(RoomCommand::Attach { player_id, username: username.into(), key, conn_id: ConnId(conn), sender });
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
    assert!(alice.events().iter().any(|e| matches!(e, ServerEvent::GameStarted { game } if game.turn.seat == PlayerIdx(0))));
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
    events.iter().filter_map(|e| match e {
        ServerEvent::CardMoved { from: Zone::Dealer, card, .. } => Some(*card),
        _ => None,
    }).collect()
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

// ── Lobby ──

#[tokio::test(start_paused = true)]
async fn joining_announces_players_and_waits_for_the_second() {
    let room = TestRoom::new(false);
    let mut alice = room.join(1, "Alice").await;
    let (you, view) = welcome(&alice.events()).expect("welcome");
    assert_eq!(you, You { player_id: alice.id, seat: Some(PlayerIdx(0)) });
    assert_eq!((view.phase, view.seats[0].as_ref().map(|s| s.name.as_str()), view.seats[1].is_none()), (PhaseView::Lobby, Some("Alice"), true));

    let mut bob = room.join(2, "Bob").await;
    // The newcomer's welcome shows who is seated; the others hear of the newcomer.
    let (you, view) = welcome(&bob.events()).expect("welcome");
    assert_eq!(you.seat, Some(PlayerIdx(1)));
    assert_eq!(view.seats.each_ref().map(|s| s.as_ref().map(|s| s.name.clone())), [Some("Alice".into()), Some("Bob".into())]);
    let alice_heard = alice.events();
    assert_eq!(alice_heard, vec![ServerEvent::PlayerJoined { seat: PlayerIdx(1), name: "Bob".into() }]);

    // Two players alone don't start a game: both must be ready.
    sleep(Duration::from_secs(10)).await;
    assert!(!has(&alice.events(), |e| matches!(e, ServerEvent::Countdown { .. } | ServerEvent::GameStarted { .. })));
}

#[tokio::test(start_paused = true)]
async fn a_second_tab_takes_over_the_seat() {
    let room = TestRoom::new(false);
    let mut alice = room.join(1, "Alice").await;
    alice.events();

    let mut alice_tab = room.attach(alice.id, 10, "AliceAgain");
    settle().await;

    alice.events();
    assert_eq!(alice.closed, Some(close_code::REPLACED), "the old tab is told to close");
    assert!(has(&alice_tab.events(), |e| matches!(e, ServerEvent::Welcome { .. })));
    assert_eq!(room.check_join(id(2)).await, JoinStatus::New, "the second seat is still free");
}

#[tokio::test(start_paused = true)]
async fn the_opponent_does_not_hear_about_a_tab_switch() {
    let (room, alice, mut bob) = playing(false).await;

    let _alice_tab = room.reconnect(alice.id, 10).await;
    room.disconnect(&alice); // the old tab's socket ends after being replaced
    settle().await;

    assert!(bob.events().is_empty());
}

#[tokio::test(start_paused = true)]
async fn check_join_reports_new_returning_and_full() {
    let room = TestRoom::new(false);
    assert_eq!(room.check_join(id(1)).await, JoinStatus::New);
    let alice = room.join(1, "Alice").await;
    let _bob = room.join(2, "Bob").await;

    assert_eq!(room.check_join(alice.id).await, JoinStatus::Returning);
    assert_eq!(room.check_join(id(3)).await, JoinStatus::Full);
}

#[tokio::test(start_paused = true)]
async fn the_invite_preview_shows_the_host_and_the_free_seat() {
    let room = TestRoom::new(false);
    let alice = room.join(1, "Alice").await;
    let preview = || async {
        let (reply, rx) = tokio::sync::oneshot::channel();
        room.send(RoomCommand::Preview { player_id: None, key: None, reply });
        rx.await.unwrap()
    };

    let seen = preview().await;
    assert_eq!((seen.host_name.as_deref(), seen.host_online, seen.seats_free), (Some("Alice"), true, 1));
    assert_eq!((seen.join, seen.settings), (JoinStatus::New, RoomSettings { turn_seconds: Seconds(TURN), visibility: Visibility::Public, ..RoomSettings::default() }));

    room.disconnect(&alice);
    settle().await;
    assert!(!preview().await.host_online, "the seat is kept, but Alice is away");
}

#[tokio::test(start_paused = true)]
async fn third_visitor_does_not_block_the_game_start() {
    let (room, mut alice, bob) = lobby(false).await;
    let _charlie = room.join(3, "Charlie").await; // refused: the lobby is full

    room.ready(&alice, &bob).await;
    sleep(Duration::from_secs(3)).await;
    settle().await;

    assert!(has(&alice.events(), |e| matches!(e, ServerEvent::GameStarted { .. })));
}

#[tokio::test(start_paused = true)]
async fn leaving_the_lobby_frees_the_seat() {
    let (room, mut alice, bob) = lobby(false).await;
    alice.events();

    room.leave(bob.id);
    settle().await;

    assert!(has(&alice.events(), |e| matches!(e, ServerEvent::PlayerLeft { seat: PlayerIdx(1) })));
    assert_eq!(room.check_join(id(3)).await, JoinStatus::New);
}

#[tokio::test(start_paused = true)]
async fn leave_for_unknown_player_is_ignored() {
    let (room, mut alice, _bob) = lobby(false).await;
    alice.events();

    room.leave(id(3));
    settle().await;

    assert!(alice.events().is_empty());
}

#[tokio::test(start_paused = true)]
async fn empty_lobby_shuts_the_room_down() {
    let (mut room, alice, bob) = lobby(false).await;
    room.leave(alice.id);
    assert!(!room.is_shut_down().await);

    room.leave(bob.id);
    assert!(room.is_shut_down().await);
}

// ── Countdown ──

#[tokio::test(start_paused = true)]
async fn game_starts_after_both_are_ready_and_the_countdown() {
    let (room, mut alice, mut bob) = lobby(false).await;
    alice.events();
    bob.events();

    room.ready_one(alice.id);
    sleep(Duration::from_secs(5)).await;
    assert!(!has(&alice.events(), |e| matches!(e, ServerEvent::Countdown { .. })), "one ready player is not enough");

    room.ready_one(bob.id);
    settle().await;
    let countdown = alice.events().iter().find_map(|e| match e {
        ServerEvent::Countdown { starts_at } => Some(*starts_at),
        _ => None,
    });
    let in_3s = crate::infrastructure::clock::now_ms() + 3000;
    assert!(countdown.is_some_and(|at| at.abs_diff(in_3s) < 50), "starts in 3 s");

    sleep(Duration::from_millis(2900)).await;
    assert!(!has(&bob.events(), |e| matches!(e, ServerEvent::GameStarted { .. })));
    sleep(Duration::from_millis(200)).await;
    for events in [alice.events(), bob.events()] {
        assert!(has(&events, |e| matches!(e, ServerEvent::GameStarted { .. })));
    }
}

#[tokio::test(start_paused = true)]
async fn leave_during_countdown_cancels_the_start() {
    let (room, mut alice, bob) = lobby(false).await;
    room.ready(&alice, &bob).await;
    alice.events();

    room.leave(bob.id);
    sleep(Duration::from_secs(5)).await;

    let events = alice.events();
    assert!(has(&events, |e| matches!(e, ServerEvent::PlayerLeft { .. })));
    assert!(!has(&events, |e| matches!(e, ServerEvent::GameStarted { .. })));
}

#[tokio::test(start_paused = true)]
async fn reconnect_during_countdown_gets_a_snapshot() {
    let (room, alice, bob) = lobby(false).await;
    room.ready(&alice, &bob).await;

    room.disconnect(&alice);
    assert_eq!(room.check_join(alice.id).await, JoinStatus::Returning);
    let mut alice = room.reconnect(alice.id, 11).await;

    assert!(has(&alice.events(), |e| matches!(e, ServerEvent::Welcome { .. })));
}

// ── Playing: moves ──

#[tokio::test(start_paused = true)]
async fn draw_refills_only_the_drawers_hand() {
    let (room, mut alice, mut bob) = playing(false).await;

    room.act(&alice, Action::Draw);
    settle().await;

    let alice_saw = dealt(&alice.events());
    let bob_saw = dealt(&bob.events());
    assert!(!alice_saw.is_empty());
    assert!(alice_saw.iter().all(|c| !is_back(c)), "the drawer sees the cards");
    assert_eq!(bob_saw.len(), alice_saw.len());
    assert!(bob_saw.iter().all(is_back), "the opponent sees backs");
}

#[tokio::test(start_paused = true)]
async fn action_out_of_turn_is_rejected() {
    let (room, _alice, mut bob) = playing(false).await;

    room.act(&bob, Action::Draw);
    settle().await;

    assert_eq!(bob.rejection(), Some(ErrorCode::NotYourTurn));
}

#[tokio::test(start_paused = true)]
async fn second_draw_in_a_turn_is_rejected() {
    let (room, mut alice, _bob) = playing(false).await;

    room.act(&alice, Action::Draw);
    room.act(&alice, Action::Draw);
    settle().await;

    let events = alice.events();
    assert_eq!(events.iter().filter(|e| matches!(e, ServerEvent::DealerUpdated { .. })).count(), 1);
    assert_eq!(alice.rejection(), Some(ErrorCode::InvalidMove));
}

#[tokio::test(start_paused = true)]
async fn move_with_a_bad_index_is_rejected() {
    let (room, mut alice, _bob) = playing(false).await;

    room.act(&alice, Action::Draw);
    room.act(&alice, Action::MoveToSide { hand_idx: HandIdx(0), stack_idx: StackIdx(10) });
    settle().await;

    assert_eq!(alice.rejection(), Some(ErrorCode::CardNotFound));
}

#[tokio::test(start_paused = true)]
async fn turns_alternate_with_move_to_side() {
    let (room, mut alice, mut bob) = playing(false).await;

    room.act(&alice, Action::Draw);
    room.act(&alice, Action::MoveToSide { hand_idx: HandIdx(0), stack_idx: StackIdx(3) });
    settle().await;
    for events in [alice.events(), bob.events()] {
        assert!(has(&events, |e| matches!(e, ServerEvent::Turn { seat: PlayerIdx(1), number: 2, ended_by: TurnEnd::Move, .. })));
        let to_side = |e: &ServerEvent| matches!(e, ServerEvent::CardMoved {
            from: Zone::Hand { seat: PlayerIdx(0), index: 0 },
            to: Zone::Side { seat: PlayerIdx(0), stack: StackIdx(3) },
            card: CardView::Face(_),
        });
        assert!(has(&events, to_side));
    }

    room.act(&bob, Action::Draw);
    room.act(&bob, Action::MoveToSide { hand_idx: HandIdx(2), stack_idx: StackIdx(0) });
    settle().await;
    for events in [alice.events(), bob.events()] {
        assert_eq!(turn_started(&events), Some(PlayerIdx(0)));
    }
}

#[tokio::test(start_paused = true)]
async fn a_closed_connection_does_not_break_the_room() {
    let (room, mut alice, bob) = playing(false).await;
    drop(bob); // Bob's socket is gone, but the room has not heard about it yet

    room.act(&alice, Action::Draw);
    settle().await;

    assert!(!dealt(&alice.events()).is_empty());
}

// ── Playing: turn clock ──

#[tokio::test(start_paused = true)]
async fn turn_times_out_and_passes_to_the_other_player() {
    let (_room, mut alice, mut bob) = playing(false).await;

    sleep(Duration::from_secs(TURN - 1)).await;
    assert_eq!(timed_out(&alice.events()), None);

    sleep(Duration::from_secs(2)).await;
    for events in [alice.events(), bob.events()] {
        assert_eq!(turn_started(&events), Some(PlayerIdx(1)));
        assert_eq!(timed_out(&events), Some(PlayerIdx(0)));
    }

    sleep(Duration::from_secs(TURN)).await;
    let events = alice.events();
    assert_eq!(turn_started(&events), Some(PlayerIdx(0)));
    assert_eq!(timed_out(&events), Some(PlayerIdx(1)));
}

#[tokio::test(start_paused = true)]
async fn turn_still_times_out_after_a_move() {
    let (room, mut alice, _bob) = playing(false).await;

    room.act(&alice, Action::Draw);
    sleep(Duration::from_secs(TURN - 1)).await;
    assert_eq!(timed_out(&alice.events()), None);

    sleep(Duration::from_secs(2)).await;
    assert_eq!(timed_out(&alice.events()), Some(PlayerIdx(0)));
}

#[tokio::test(start_paused = true)]
async fn turn_clock_keeps_running_while_disconnected() {
    let (room, alice, mut bob) = playing(false).await;

    room.disconnect(&alice);
    sleep(Duration::from_secs(30)).await;
    let mut alice = room.reconnect(alice.id, 50).await;

    let (_, view) = welcome(&alice.events()).expect("welcome");
    assert_eq!(turn_seconds_remaining(&view), Some(Seconds(30)));
    assert!(has(&bob.events(), |e| matches!(e, ServerEvent::Connection { seat: PlayerIdx(0), connected: true, .. })));

    // 60 s after the turn started, not 60 s after the reconnect.
    sleep(Duration::from_secs(31)).await;
    assert_eq!(timed_out(&bob.events()), Some(PlayerIdx(0)));
}

#[tokio::test(start_paused = true)]
async fn clock_resets_for_the_turn_after_a_timeout() {
    let (room, alice, _bob) = playing(false).await;

    sleep(Duration::from_secs(TURN + 10)).await; // 10 s into the second turn
    let mut alice = room.reconnect(alice.id, 60).await;

    let (_, view) = welcome(&alice.events()).expect("welcome");
    assert_eq!(turn_seconds_remaining(&view), Some(Seconds(TURN - 10)));
}

// ── Playing: disconnects and leaving ──

#[tokio::test(start_paused = true)]
async fn dropping_out_before_the_game_takes_back_ready_and_stops_the_countdown() {
    let (room, alice, mut bob) = lobby(false).await;
    room.ready(&alice, &bob).await;
    room.disconnect(&alice);
    settle().await;
    assert!(bob.events().contains(&ServerEvent::PlayerReady { seat: PlayerIdx(0), ready: false }));

    sleep(Duration::from_secs(10)).await;
    assert!(!has(&bob.events(), |e| matches!(e, ServerEvent::GameStarted { .. })), "no game without Alice");
}

#[tokio::test(start_paused = true)]
async fn disconnect_from_an_old_connection_is_ignored() {
    let (room, alice, mut bob) = lobby(false).await;
    let _alice_new = room.connect(alice.id, 10);
    room.disconnect(&alice); // the old socket (conn 1) closes after the new one opened
    settle().await;
    assert!(!has(&bob.events(), |e| matches!(e, ServerEvent::Connection { connected: false, .. })));

    room.send(RoomCommand::NetworkDisconnect { player_id: alice.id, conn_id: ConnId(10) });
    settle().await;
    assert!(has(&bob.events(), |e| matches!(e, ServerEvent::Connection { connected: false, .. })));
}

#[tokio::test(start_paused = true)]
async fn reconnecting_within_the_grace_period_keeps_the_seat() {
    let (room, mut alice, bob) = playing(false).await;

    room.disconnect(&bob);
    sleep(Duration::from_secs(GRACE / 2)).await;
    let _bob = room.reconnect(bob.id, 20).await;
    sleep(Duration::from_secs(GRACE)).await;

    assert_eq!(game_over(&alice.events()), None);
}

#[tokio::test(start_paused = true)]
async fn grace_period_running_out_forfeits_the_game() {
    let (room, mut alice, bob) = playing(false).await;

    room.disconnect(&bob);
    sleep(Duration::from_secs(GRACE - 1)).await;
    let events = alice.events();
    let grace_until = events.iter().find_map(|e| match e {
        ServerEvent::Connection { seat: PlayerIdx(1), connected: false, grace_until } => *grace_until,
        _ => None,
    });
    // The paused test clock doesn't move the wall clock, so it still reads the disconnect time.
    let expected = crate::infrastructure::clock::now_ms() + GRACE * 1000;
    assert!(grace_until.is_some_and(|at| at.abs_diff(expected) < 50), "the seat is kept for {GRACE} s");
    assert_eq!(game_over(&events), None);

    sleep(Duration::from_secs(2)).await;
    assert_eq!(game_over(&alice.events()), Some((Some(PlayerIdx(0)), EndReason::OpponentGone)));
}

#[tokio::test(start_paused = true)]
async fn leaving_mid_game_gives_the_opponent_the_win() {
    let (room, alice, mut bob) = playing(false).await;

    room.leave(alice.id);
    settle().await;

    let events = bob.events();
    assert!(has(&events, |e| matches!(e, ServerEvent::PlayerLeft { seat: PlayerIdx(0) })));
    assert_eq!(game_over(&events), Some((Some(PlayerIdx(1)), EndReason::OpponentLeft)));
}

#[tokio::test(start_paused = true)]
async fn the_result_shows_the_final_board_face_up_and_each_players_cards() {
    let (room, mut alice, bob) = playing(false).await;
    sleep(Duration::from_secs(TURN)).await; // Alice's turn times out
    room.act(&bob, Action::Draw);
    settle().await;
    room.leave(bob.id);
    settle().await;

    let result = result(&alice.events()).expect("a game_over");
    assert_eq!(result.turns, 2);
    assert!(result.duration_ms >= TURN * 1000);
    for board in &result.board.boards {
        assert!(board.hand.iter().all(|card| !is_back(card)), "every hand is face up");
        let left = result.players[board.seat.as_usize()].cards_left;
        assert_eq!(left, board.hand.len() + board.personal.count);
    }
    assert_eq!(result.players.map(|p| p.cards_played), [0, 0], "nobody put a card on a scale");
}

// ── Game over ──

#[tokio::test(start_paused = true)]
async fn action_after_game_over_is_rejected() {
    let (room, mut alice, bob) = playing(false).await;
    room.leave(bob.id);
    settle().await;
    alice.events();

    room.act(&alice, Action::Draw);
    settle().await;

    assert_eq!(alice.rejection(), Some(ErrorCode::WrongPhase), "back in the lobby");
}

#[tokio::test(start_paused = true)]
async fn game_over_and_reconnect_are_announced_once() {
    let (room, mut alice, bob) = playing(false).await;
    room.leave(bob.id);
    settle().await;
    let events = alice.events();
    assert_eq!(events.iter().filter(|e| matches!(e, ServerEvent::GameOver { .. })).count(), 1);

    room.disconnect(&alice);
    let mut alice = room.reconnect(alice.id, 12).await;

    let events = alice.events();
    assert_eq!(events.iter().filter(|e| matches!(e, ServerEvent::Welcome { .. })).count(), 1);
    let (_, view) = welcome(&events).unwrap();
    assert_eq!(view.phase, PhaseView::Lobby);
    assert_eq!(view.last_result.map(|result| result.winner), Some(Some(PlayerIdx(0))));
    assert_eq!(view.score, Score { wins: [1, 0], draws: 0 });
}

#[tokio::test(start_paused = true)]
async fn room_shuts_down_when_both_players_are_gone() {
    let (mut room, alice, bob) = playing(false).await;

    room.leave(alice.id);
    assert!(!room.is_shut_down().await, "Bob is still on the game-over screen");

    room.leave(bob.id);
    assert!(room.is_shut_down().await);
}

#[tokio::test(start_paused = true)]
async fn a_socket_that_stops_reading_is_disconnected() {
    let (room, alice, mut bob) = playing(false).await;
    // Bob reads; Alice never does. Each rejected move queues an error for her.
    for _ in 0..OUTBOX + 1 {
        room.act(&alice, Action::Draw);
        room.act(&alice, Action::Draw);
    }
    settle().await;

    let alice_disconnected = |e: &ServerEvent| matches!(e, ServerEvent::Connection { seat: PlayerIdx(0), connected: false, .. });
    assert!(has(&bob.events(), alice_disconnected));
}

// ── Replies ──

fn replies(msgs: &[ServerMsg]) -> Vec<&Reply> {
    msgs.iter().filter_map(|m| match m {
        ServerMsg::Reply(reply) => Some(reply),
        ServerMsg::Event { .. } | ServerMsg::Close { .. } => None,
    }).collect()
}

#[tokio::test(start_paused = true)]
async fn a_request_gets_one_reply_after_its_events() {
    let (room, mut alice, _bob) = playing(false).await;

    room.request(alice.id, Some(1), Request::Game(Action::Draw));
    settle().await;

    let msgs = alice.messages();
    assert!(matches!(msgs.first(), Some(ServerMsg::Event { event: ServerEvent::CardMoved { from: Zone::Dealer, .. } })));
    assert_eq!(replies(&msgs), vec![&Reply { req_id: Some(1), ok: true, error: None }]);
    assert!(matches!(msgs.last(), Some(ServerMsg::Reply(_))), "the reply comes last");
}

#[tokio::test(start_paused = true)]
async fn a_refused_request_gets_one_failed_reply_and_no_events() {
    let (room, _alice, mut bob) = playing(false).await;

    room.request(bob.id, Some(5), Request::Game(Action::Draw));
    settle().await;

    let msgs = bob.messages();
    assert_eq!(msgs.len(), 1);
    let reply = replies(&msgs)[0];
    assert_eq!((reply.req_id, reply.ok), (Some(5), false));
    assert_eq!(reply.error.as_ref().map(|e| e.code.clone()), Some(ErrorCode::NotYourTurn));
}

#[tokio::test(start_paused = true)]
async fn requests_in_the_wrong_phase_are_refused() {
    let (room, mut alice, _bob) = lobby(false).await;
    room.act(&alice, Action::Draw);
    settle().await;
    assert_eq!(alice.rejection(), Some(ErrorCode::WrongPhase));

    let (room, mut alice, _bob) = playing(false).await;
    room.request(alice.id, None, Request::Lobby(LobbyAction::NotReady));
    settle().await;
    assert_eq!(alice.rejection(), Some(ErrorCode::WrongPhase));
}

#[tokio::test(start_paused = true)]
async fn ready_twice_is_answered_ok_both_times() {
    let (room, mut alice, _bob) = lobby(false).await;
    alice.events();

    room.request(alice.id, Some(1), Request::Lobby(LobbyAction::PlayerReady));
    room.request(alice.id, Some(2), Request::Lobby(LobbyAction::PlayerReady));
    settle().await;

    let msgs = alice.messages();
    let answered: Vec<_> = replies(&msgs).iter().map(|r| (r.req_id, r.ok)).collect();
    assert_eq!(answered, vec![(Some(1), true), (Some(2), true)]);
    let readies = msgs.iter().filter(|m| matches!(m, ServerMsg::Event { event: ServerEvent::PlayerReady { .. } })).count();
    assert_eq!(readies, 1, "only the first one is announced");
}

#[tokio::test(start_paused = true)]
async fn leaving_is_answered_before_the_socket_is_dropped() {
    let (room, _alice, mut bob) = lobby(false).await;
    bob.events();

    room.request(bob.id, Some(9), Request::Lobby(LobbyAction::Leave));
    settle().await;

    let msgs = bob.messages();
    assert_eq!(replies(&msgs), vec![&Reply { req_id: Some(9), ok: true, error: None }]);
    assert!(matches!(msgs.last(), Some(ServerMsg::Close { code: close_code::LEFT, .. })));
    assert!(bob.rx.is_closed(), "the room let go of Bob's socket");
}

// ── Expiry ──

#[tokio::test(start_paused = true)]
async fn a_room_nobody_ever_enters_expires_after_5_minutes() {
    let mut room = TestRoom::new(false);
    sleep(Duration::from_secs(4 * 60)).await;
    assert!(!room.is_shut_down().await);
    sleep(Duration::from_secs(60)).await;
    assert!(room.is_shut_down().await);
}

#[tokio::test(start_paused = true)]
async fn someone_who_sits_down_late_gets_the_full_lobby_time() {
    let mut room = TestRoom::new(false);
    sleep(Duration::from_secs(4 * 60)).await;
    let _alice = room.join(1, "Alice").await;
    sleep(Duration::from_secs(29 * 60)).await;
    assert!(!room.is_shut_down().await);
    sleep(Duration::from_secs(60)).await;
    assert!(room.is_shut_down().await);
}

#[tokio::test(start_paused = true)]
async fn a_lobby_whose_players_never_get_ready_expires() {
    let (mut room, mut alice, _bob) = lobby(false).await;
    sleep(Duration::from_secs(30 * 60)).await;
    assert!(room.is_shut_down().await);
    alice.events();
    assert_eq!(alice.closed, Some(close_code::ROOM_CLOSED), "players are told the room closed");
}

#[tokio::test(start_paused = true)]
async fn a_game_in_progress_does_not_expire() {
    let (mut room, mut alice, mut bob) = playing(false).await;
    // Each player takes most of the turn, then ends it, well past the lobby TTL.
    for turn in 0..40 {
        let player = if turn % 2 == 0 { &alice } else { &bob };
        sleep(Duration::from_secs(TURN - 1)).await;
        room.act(player, Action::Draw);
        room.act(player, Action::MoveToSide { hand_idx: HandIdx(0), stack_idx: StackIdx(0) });
        settle().await;
        assert_eq!(game_over(&alice.events()), None);
        bob.events();
    }
    assert!(!room.is_shut_down().await);
}

#[tokio::test(start_paused = true)]
async fn missing_three_turns_in_a_row_loses_the_game() {
    let (room, mut alice, bob) = playing(false).await;
    // Bob draws on each of his turns; Alice never moves.
    for turn in 0..5 {
        if turn % 2 == 1 {
            room.act(&bob, Action::Draw);
        }
        sleep(Duration::from_secs(TURN)).await;
    }
    let over = game_over(&alice.events());
    assert_eq!(over, Some((Some(PlayerIdx(1)), EndReason::MissedTurns)));
}

#[tokio::test(start_paused = true)]
async fn drawing_alone_does_not_count_as_playing() {
    let (room, mut alice, _bob) = playing(false).await;
    // Alice draws on each of her turns but never moves a card; Bob does nothing.
    for turn in 0..5 {
        if turn % 2 == 0 {
            room.act(&alice, Action::Draw);
        }
        sleep(Duration::from_secs(TURN)).await;
    }
    let over = game_over(&alice.events());
    assert_eq!(over, Some((Some(PlayerIdx(1)), EndReason::MissedTurns)));
}

#[tokio::test(start_paused = true)]
async fn a_finished_game_nobody_plays_again_expires() {
    let (mut room, _alice, bob) = playing(false).await;
    room.leave(bob.id);
    sleep(Duration::from_secs(29 * 60)).await;
    assert!(!room.is_shut_down().await);
    sleep(Duration::from_secs(60)).await;
    assert!(room.is_shut_down().await);
}

// ── Spectators ──

#[tokio::test(start_paused = true)]
async fn spectators_are_off_by_default() {
    let (room, mut alice, _bob) = playing(false).await;
    assert_eq!(room.check_join(id(3)).await, JoinStatus::Full);

    // Even a socket that connects anyway gets nothing but the reason it is closed.
    let mut charlie = room.connect(id(3), 3);
    sleep(Duration::from_secs(TURN + 1)).await;
    assert!(timed_out(&alice.events()).is_some());
    assert!(charlie.events().is_empty());
    assert_eq!(charlie.closed, Some(close_code::ROOM_FULL));
}

#[tokio::test(start_paused = true)]
async fn spectator_sees_public_events_but_cannot_play() {
    let (room, alice, _bob) = playing(true).await;
    assert_eq!(room.check_join(id(3)).await, JoinStatus::Spectator);
    let mut charlie = room.connect(id(3), 3);

    room.act(&charlie, Action::Draw);
    settle().await;
    assert_eq!(charlie.rejection(), Some(ErrorCode::NotAPlayer));

    room.act(&alice, Action::Draw);
    settle().await;
    let seen = dealt(&charlie.events());
    assert!(!seen.is_empty() && seen.iter().all(is_back), "a spectator sees dealt cards face down");

    sleep(Duration::from_secs(TURN + 1)).await;
    assert!(timed_out(&charlie.events()).is_some(), "public events reach spectators");
}

#[tokio::test(start_paused = true)]
async fn resync_sends_the_welcome_again() {
    let (room, mut alice, _bob) = playing(false).await;

    room.request(alice.id, Some(3), Request::Lobby(LobbyAction::Resync));
    settle().await;

    let msgs = alice.messages();
    assert!(matches!(msgs.first(), Some(ServerMsg::Event { event: ServerEvent::Welcome { .. } })));
    assert_eq!(replies(&msgs), vec![&Reply { req_id: Some(3), ok: true, error: None }]);
}

fn is_back(card: &CardView) -> bool {
    matches!(card, CardView::Back { .. })
}

#[tokio::test(start_paused = true)]
async fn a_spectator_is_welcomed_with_every_hand_face_down() {
    let (room, _alice, _bob) = playing(true).await;
    let mut charlie = room.connect(id(3), 3);
    settle().await;

    let (you, view) = welcome(&charlie.events()).expect("welcome");
    assert_eq!(you.seat, None);
    let PhaseView::Playing { game } = view.phase else { panic!("expected a game") };
    assert!(game.boards.iter().all(|b| !b.hand.is_empty() && b.hand.iter().all(is_back)));
}

#[tokio::test(start_paused = true)]
async fn a_returning_player_sees_only_their_own_hand() {
    let (room, alice, _bob) = playing(false).await;
    let mut alice = room.reconnect(alice.id, 10).await;

    let (_, view) = welcome(&alice.events()).expect("welcome");
    let PhaseView::Playing { game } = view.phase else { panic!("expected a game") };
    assert!(game.boards[0].hand.iter().all(|c| !is_back(c)), "Alice's own hand is face up");
    assert!(game.boards[1].hand.iter().all(is_back), "Bob's is face down");
}

#[tokio::test(start_paused = true)]
async fn spectator_leaving_does_not_affect_the_game() {
    let (room, mut alice, _bob) = playing(true).await;
    let charlie = room.connect(id(3), 3);
    settle().await;

    room.disconnect(&charlie);
    room.leave(charlie.id);
    settle().await;

    assert!(alice.events().is_empty(), "players don't hear about spectators");
}

#[tokio::test(start_paused = true)]
async fn spectators_are_capped_at_twenty() {
    let (room, _alice, _bob) = lobby(true).await;

    let _watching: Vec<Client> = (100..120).map(|n| room.connect(id(n), n as u64)).collect();
    assert_eq!(room.check_join(id(200)).await, JoinStatus::Full);
    // Someone already watching can still come back.
    assert_eq!(room.check_join(id(100)).await, JoinStatus::Spectator);
}

// ── Seat requests ──

/// A finished game that Bob left, Alice still seated, and Charlie watching.
async fn free_seat_with_a_spectator() -> (TestRoom, Client, Client) {
    let (room, mut alice, bob) = playing(true).await;
    let mut charlie = room.attach(id(3), 3, "Charlie");
    settle().await;
    room.leave(bob.id);
    settle().await;
    alice.events();
    charlie.events();
    (room, alice, charlie)
}

fn ask_for_seat(room: &TestRoom, client: &Client) {
    room.request(client.id, None, Request::Lobby(LobbyAction::RequestSeat));
}

fn answer(room: &TestRoom, seated: &Client, requester: &Client, accept: bool) {
    let answer = LobbyAction::AnswerSeatRequest { player_id: requester.id, accept };
    room.request(seated.id, None, Request::Lobby(answer));
}

#[tokio::test(start_paused = true)]
async fn a_spectator_takes_the_free_seat_when_the_player_agrees() {
    let (room, mut alice, mut charlie) = free_seat_with_a_spectator().await;

    ask_for_seat(&room, &charlie);
    settle().await;
    let asked = ServerEvent::SeatRequested { player_id: charlie.id, name: "Charlie".into() };
    assert_eq!(alice.events(), vec![asked]);

    answer(&room, &alice, &charlie, true);
    settle().await;
    let (you, view) = welcome(&charlie.events()).expect("a new welcome as a player");
    assert_eq!(you.seat, Some(PlayerIdx(1)));
    assert_eq!(view.spectators, 0);
    assert_eq!(alice.events(), vec![ServerEvent::PlayerJoined { seat: PlayerIdx(1), name: "Charlie".into() }]);

    // The new pair can play a rematch.
    room.request(alice.id, None, Request::Lobby(LobbyAction::PlayAgain));
    room.request(charlie.id, None, Request::Lobby(LobbyAction::PlayAgain));
    sleep(Duration::from_secs(4)).await; // the start countdown
    assert!(has(&charlie.events(), |e| matches!(e, ServerEvent::GameStarted { .. })));
}

#[tokio::test(start_paused = true)]
async fn a_declined_spectator_keeps_watching() {
    let (room, mut alice, mut charlie) = free_seat_with_a_spectator().await;

    ask_for_seat(&room, &charlie);
    answer(&room, &alice, &charlie, false);
    settle().await;

    assert_eq!(charlie.events(), vec![ServerEvent::SeatRequestDeclined]);
    assert_eq!(charlie.closed, None, "still watching");

    // The request is gone: answering it again is refused.
    answer(&room, &alice, &charlie, true);
    settle().await;
    assert_eq!(alice.rejection(), Some(ErrorCode::NoSeatRequest));
}

#[tokio::test(start_paused = true)]
async fn a_seated_player_sees_waiting_requests_when_coming_back() {
    let (room, alice, charlie) = free_seat_with_a_spectator().await;
    ask_for_seat(&room, &charlie);
    settle().await;

    let mut alice = room.reconnect(alice.id, 10).await;
    let (_, view) = welcome(&alice.events()).unwrap();
    assert_eq!(view.seat_requests.iter().map(|r| r.player_id).collect::<Vec<_>>(), vec![charlie.id]);
}

#[tokio::test(start_paused = true)]
async fn there_is_no_seat_to_ask_for_during_a_game() {
    let (room, _alice, _bob) = playing(true).await;
    let mut charlie = room.attach(id(3), 3, "Charlie");

    ask_for_seat(&room, &charlie);
    settle().await;

    assert_eq!(charlie.rejection(), Some(ErrorCode::NoFreeSeat));
}

#[tokio::test(start_paused = true)]
async fn a_request_ends_when_the_spectator_leaves() {
    let (room, mut alice, charlie) = free_seat_with_a_spectator().await;
    ask_for_seat(&room, &charlie);
    room.leave(charlie.id);
    answer(&room, &alice, &charlie, true);
    settle().await;

    assert_eq!(alice.rejection(), Some(ErrorCode::NoSeatRequest));
}

// ── Chat ──

#[tokio::test(start_paused = true)]
async fn chat_can_be_turned_off() {
    let room = TestRoom::with(RoomSettings { chat: false, ..public() });
    let mut alice = room.join(1, "Alice").await;
    let mut bob = room.join(2, "Bob").await;
    bob.events();
    say(&room, &alice, "hi");
    room.request(alice.id, None, Request::Lobby(LobbyAction::React { reaction: crate::infrastructure::room::chat::Reaction::Hello }));
    settle().await;

    assert_eq!(alice.rejection(), Some(ErrorCode::ChatDisabled));
    assert_eq!(alice.replies.len(), 2);
    assert!(alice.replies.iter().all(|r| !r.ok));
    assert!(bob.events().is_empty());
}

fn say(room: &TestRoom, client: &Client, text: &str) {
    room.request(client.id, None, Request::Lobby(LobbyAction::Chat { text: text.into() }));
}

fn chat_texts(events: &[ServerEvent]) -> Vec<String> {
    events.iter().filter_map(|e| match e {
        ServerEvent::Chat(line) => Some(line.text.clone()),
        _ => None,
    }).collect()
}

/// A game with Charlie watching. All inboxes are emptied.
async fn watched_game() -> (TestRoom, Client, Client, Client) {
    let (room, mut alice, mut bob) = playing(true).await;
    let mut charlie = room.attach(id(3), 3, "Charlie");
    settle().await;
    for client in [&mut alice, &mut bob, &mut charlie] {
        client.events();
    }
    (room, alice, bob, charlie)
}

#[tokio::test(start_paused = true)]
async fn a_players_chat_line_reaches_everyone_cleaned_up() {
    let (room, mut alice, mut bob, mut charlie) = watched_game().await;

    say(&room, &alice, "  good luck\u{7}  ");
    settle().await;

    for client in [&mut alice, &mut bob, &mut charlie] {
        let events = client.events();
        assert_eq!(chat_texts(&events), vec!["good luck"]);
        assert!(matches!(&events[0], ServerEvent::Chat(line) if line.seat == Some(PlayerIdx(0)) && line.name == "Alice"));
    }
}

#[tokio::test(start_paused = true)]
async fn a_spectators_chat_line_reaches_only_spectators() {
    let (room, mut alice, mut bob, mut charlie) = watched_game().await;

    say(&room, &charlie, "go Alice!");
    settle().await;

    assert_eq!(chat_texts(&charlie.events()), vec!["go Alice!"]);
    assert!(alice.events().is_empty());
    assert!(bob.events().is_empty());
}

#[tokio::test(start_paused = true)]
async fn empty_and_too_long_lines_are_refused() {
    let (room, mut alice, mut bob, _charlie) = watched_game().await;

    say(&room, &alice, "   ");
    say(&room, &alice, &"x".repeat(crate::infrastructure::room::chat::MAX_CHAT_CHARS + 1));
    settle().await;

    alice.events();
    let codes: Vec<_> = alice.replies.iter().filter_map(|r| r.error.as_ref().map(|e| e.code.clone())).collect();
    assert_eq!(codes, vec![ErrorCode::BadMessage, ErrorCode::BadMessage]);
    assert!(bob.events().is_empty());
}

#[tokio::test(start_paused = true)]
async fn chat_is_rate_limited() {
    let (room, mut alice, mut bob, _charlie) = watched_game().await;

    for i in 0..6 {
        say(&room, &alice, &format!("line {i}"));
    }
    settle().await;
    assert_eq!(chat_texts(&bob.events()).len(), 5);
    assert_eq!(alice.rejection(), Some(ErrorCode::TooFast));

    sleep(Duration::from_secs(1)).await;
    say(&room, &alice, "again");
    settle().await;
    assert_eq!(chat_texts(&bob.events()), vec!["again"]);
}

#[tokio::test(start_paused = true)]
async fn the_welcome_shows_recent_chat_the_viewer_may_see() {
    let (room, alice, _bob, charlie) = watched_game().await;
    say(&room, &alice, "from a player");
    say(&room, &charlie, "from a spectator");
    settle().await;

    let mut alice = room.reconnect(alice.id, 10).await;
    let (_, view) = welcome(&alice.events()).unwrap();
    assert_eq!(view.chat.iter().map(|l| l.text.as_str()).collect::<Vec<_>>(), vec!["from a player"]);

    let mut dave = room.attach(id(4), 4, "Dave");
    settle().await;
    let (_, view) = welcome(&dave.events()).unwrap();
    assert_eq!(view.chat.iter().map(|l| l.text.as_str()).collect::<Vec<_>>(), vec!["from a player", "from a spectator"]);
}

#[tokio::test(start_paused = true)]
async fn a_reaction_reaches_everyone() {
    let (room, alice, mut bob, mut charlie) = watched_game().await;

    let reaction = crate::infrastructure::room::chat::Reaction::GoodGame;
    room.request(alice.id, None, Request::Lobby(LobbyAction::React { reaction }));
    settle().await;

    let expected = ServerEvent::Reaction { seat: Some(PlayerIdx(0)), name: "Alice".into(), reaction };
    assert_eq!(bob.events(), vec![expected.clone()]);
    assert_eq!(charlie.events(), vec![expected]);
}

// ── Changing settings ──

fn update_settings(room: &TestRoom, client: &Client, settings: RoomSettings) {
    room.request(client.id, None, Request::Lobby(LobbyAction::UpdateSettings { settings }));
}

fn slow_turns() -> RoomSettings {
    RoomSettings { turn_seconds: Seconds(120), ..RoomSettings::default() }
}

#[tokio::test(start_paused = true)]
async fn the_host_changes_settings_and_both_must_ready_again() {
    let (room, mut alice, mut bob) = lobby(false).await;
    room.ready_one(bob.id);
    settle().await;
    update_settings(&room, &alice, slow_turns());
    settle().await;

    let changed = ServerEvent::SettingsChanged { settings: slow_turns() };
    assert!(alice.events().contains(&changed));
    assert!(bob.events().contains(&changed));
    assert_eq!(alice.rejection(), None);

    room.request(bob.id, None, Request::Lobby(LobbyAction::Resync));
    settle().await;
    let (_, view) = welcome(&bob.events()).unwrap();
    assert_eq!(view.settings, slow_turns());
    assert_eq!(view.host, Some(PlayerIdx(0)));
    assert!(view.seats.iter().flatten().all(|seat| !seat.ready), "bob's ready flag was cleared");
}

#[tokio::test(start_paused = true)]
async fn only_the_host_changes_settings_and_only_between_games() {
    let (room, mut alice, mut bob) = lobby(false).await;
    update_settings(&room, &bob, slow_turns());
    settle().await;
    assert_eq!(bob.rejection(), Some(ErrorCode::NotHost));

    update_settings(&room, &alice, RoomSettings { turn_seconds: Seconds(5), ..RoomSettings::default() });
    settle().await;
    assert_eq!(alice.rejection(), Some(ErrorCode::InvalidSettings));

    let (room, mut alice, _bob) = playing(false).await;
    update_settings(&room, &alice, slow_turns());
    settle().await;
    assert_eq!(alice.rejection(), Some(ErrorCode::WrongPhase));
}

#[tokio::test(start_paused = true)]
async fn the_other_player_hosts_once_the_creator_leaves() {
    let (room, alice, mut bob) = lobby(false).await;
    room.leave(alice.id);
    update_settings(&room, &bob, slow_turns());
    settle().await;

    assert!(bob.events().contains(&ServerEvent::SettingsChanged { settings: slow_turns() }));
    assert_eq!(bob.rejection(), None);
}

#[tokio::test(start_paused = true)]
async fn turning_spectators_off_sends_them_away() {
    let (room, alice, _bob) = lobby(true).await;
    let mut charlie = room.connect(id(3), 3);
    settle().await;
    update_settings(&room, &alice, RoomSettings::default());
    settle().await;

    charlie.events();
    assert_eq!(charlie.closed, Some(close_code::ROOM_CLOSED));
    assert_eq!(room.check_join(id(3)).await, JoinStatus::Full);
}

// ── Public room list ──

fn public() -> RoomSettings {
    RoomSettings { visibility: Visibility::Public, ..RoomSettings::default() }
}

fn listed(room: &TestRoom) -> Option<Listed> {
    room.listed.lock().unwrap().clone()
}

#[tokio::test(start_paused = true)]
async fn a_public_room_is_listed_while_one_player_waits() {
    let room = TestRoom::with(public());
    assert_eq!(listed(&room), None, "nobody to play against yet");

    let alice = room.join(1, "Alice").await;
    assert_eq!(listed(&room), Some(Listed { host_name: "Alice".into(), settings: public() }));

    room.disconnect(&alice);
    settle().await;
    assert_eq!(listed(&room), None, "the host is away");
    let alice = room.reconnect(alice.id, 10).await;
    assert!(listed(&room).is_some(), "the host is back");

    let bob = room.join(2, "Bob").await;
    assert_eq!(listed(&room), None, "full");

    room.leave(bob.id);
    settle().await;
    assert!(listed(&room).is_some(), "a seat is free again");

    update_settings(&room, &alice, RoomSettings::default());
    settle().await;
    assert_eq!(listed(&room), None, "made private");
}

#[tokio::test(start_paused = true)]
async fn private_rooms_and_games_in_progress_are_never_listed() {
    let room = TestRoom::with(RoomSettings::default());
    let _alice = room.join(1, "Alice").await;
    assert_eq!(listed(&room), None);

    let room = TestRoom::with(public());
    let alice = room.join(1, "Alice").await;
    let bob = room.join(2, "Bob").await;
    room.ready(&alice, &bob).await;
    sleep(Duration::from_secs(4)).await; // past the countdown
    room.leave(bob.id);
    settle().await;
    assert!(listed(&room).is_some(), "after the game the room is a lobby again, with a free seat");
}

// ── Knocking and the invite link ──

/// A private lobby: Alice, who created it, is seated and holds the invite link's key.
async fn private_lobby() -> (TestRoom, Client, String) {
    let room = TestRoom::with(RoomSettings::default());
    let mut alice = room.join(1, "Alice").await;
    let (_, view) = welcome(&alice.events()).unwrap();
    (room, alice, view.invite_key.expect("the host sees the link"))
}

#[tokio::test(start_paused = true)]
async fn nobody_can_knock_on_an_empty_private_room() {
    let room = TestRoom::with(RoomSettings::default());
    assert_eq!(room.check_join(id(2)).await, JoinStatus::NoHost);
    let mut bob = room.join(2, "Bob").await;
    bob.events();
    assert_eq!(bob.closed, Some(close_code::NO_HOST));
}

#[tokio::test(start_paused = true)]
async fn a_visitor_with_only_the_code_knocks_and_the_host_lets_them_in() {
    let (room, mut alice, _) = private_lobby().await;
    let mut bob = room.join(2, "Bob").await;
    assert_eq!(bob.events(), vec![ServerEvent::Knocking], "nothing of the room yet");
    assert_eq!(alice.events(), vec![ServerEvent::SeatRequested { player_id: bob.id, name: "Bob".into() }]);
    assert_eq!(room.check_join(id(3)).await, JoinStatus::Knock);

    say(&room, &bob, "let me in");
    settle().await;
    assert_eq!(bob.rejection(), Some(ErrorCode::NotAPlayer));

    answer(&room, &alice, &bob, true);
    settle().await;
    let (you, view) = welcome(&bob.events()).expect("welcomed as a player");
    assert_eq!((you.seat, view.invite_key), (Some(PlayerIdx(1)), None), "only the host sees the link");
    assert_eq!(alice.events(), vec![ServerEvent::PlayerJoined { seat: PlayerIdx(1), name: "Bob".into() }]);
}

#[tokio::test(start_paused = true)]
async fn a_knock_survives_a_settings_change() {
    let (room, alice, _) = private_lobby().await;
    let mut bob = room.join(2, "Bob").await;
    update_settings(&room, &alice, slow_turns());
    answer(&room, &alice, &bob, true);
    settle().await;
    assert_eq!(welcome(&bob.events()).expect("still let in").0.seat, Some(PlayerIdx(1)));
}

#[tokio::test(start_paused = true)]
async fn a_visitor_the_host_turns_away_is_closed_out() {
    let (mut room, alice, _) = private_lobby().await;
    let mut bob = room.join(2, "Bob").await;
    answer(&room, &alice, &bob, false);
    settle().await;

    assert_eq!(bob.events(), vec![ServerEvent::Knocking, ServerEvent::SeatRequestDeclined]);
    assert_eq!(bob.closed, Some(close_code::TURNED_AWAY));
    assert!(!room.is_shut_down().await, "a visitor leaving does not close the room");
}

#[tokio::test(start_paused = true)]
async fn the_invite_link_seats_once_and_the_host_gets_a_new_one() {
    let (room, mut alice, key) = private_lobby().await;
    let mut charlie = room.join(3, "Charlie").await; // knocks
    let mut bob = room.attach_with_key(id(2), 2, "Bob", Some(key.clone()));
    settle().await;

    assert_eq!(welcome(&bob.events()).unwrap().0.seat, Some(PlayerIdx(1)));
    let new_key = alice.events().into_iter().find_map(|e| match e {
        ServerEvent::InviteLink { key } => Some(key),
        _ => None,
    });
    assert!(new_key.is_some_and(|new_key| new_key != key), "the used link is replaced");
    charlie.events();
    assert_eq!(charlie.closed, Some(close_code::ROOM_FULL), "the room filled up");

    room.leave(bob.id);
    settle().await;
    let mut bob = room.attach_with_key(id(2), 20, "Bob", Some(key));
    settle().await;
    assert_eq!(bob.events(), vec![ServerEvent::Knocking], "the old link no longer seats");
}

#[tokio::test(start_paused = true)]
async fn only_the_host_makes_a_new_link() {
    let (room, mut alice, key) = private_lobby().await;
    let mut bob = room.attach_with_key(id(2), 2, "Bob", Some(key));
    settle().await;
    alice.events();

    room.request(bob.id, None, Request::Lobby(LobbyAction::NewInviteLink));
    room.request(alice.id, None, Request::Lobby(LobbyAction::NewInviteLink));
    settle().await;
    assert_eq!(bob.rejection(), Some(ErrorCode::NotHost));
    assert!(has(&alice.events(), |e| matches!(e, ServerEvent::InviteLink { .. })));
}

// ── Removing someone ──

fn remove(room: &TestRoom, host: &Client, target: PlayerId) {
    room.request(host.id, None, Request::Lobby(LobbyAction::Remove { player_id: target }));
}

#[tokio::test(start_paused = true)]
async fn the_host_removes_a_spectator_for_good() {
    let (room, mut alice, _bob) = lobby(true).await;
    let mut charlie = room.connect(id(3), 3);
    settle().await;
    alice.events();
    room.request(alice.id, None, Request::Lobby(LobbyAction::Resync));
    settle().await;
    let (_, view) = welcome(&alice.events()).unwrap();
    assert_eq!(view.watchers.iter().map(|w| w.player_id).collect::<Vec<_>>(), vec![charlie.id], "the host sees who watches");

    remove(&room, &alice, charlie.id);
    settle().await;
    charlie.events();
    assert_eq!(charlie.closed, Some(close_code::TURNED_AWAY));

    let mut again = room.reconnect(charlie.id, 30).await;
    again.events();
    assert_eq!(again.closed, Some(close_code::TURNED_AWAY), "can't come back");
}

#[tokio::test(start_paused = true)]
async fn the_host_removes_the_other_player_between_games() {
    let (room, mut alice, mut bob) = lobby(false).await;
    alice.events();
    remove(&room, &alice, bob.id);
    settle().await;

    bob.events();
    assert_eq!(bob.closed, Some(close_code::TURNED_AWAY));
    assert_eq!(alice.events(), vec![ServerEvent::PlayerLeft { seat: PlayerIdx(1) }]);
    assert_eq!(room.check_join(id(3)).await, JoinStatus::New, "the seat is free for someone else");
}

#[tokio::test(start_paused = true)]
async fn only_the_host_removes_and_not_during_a_game() {
    let (room, mut alice, mut bob) = lobby(false).await;
    remove(&room, &bob, alice.id);
    remove(&room, &alice, alice.id);
    settle().await;
    assert_eq!(bob.rejection(), Some(ErrorCode::NotHost));
    assert_eq!(alice.rejection(), Some(ErrorCode::NotAPlayer));

    let (room, mut alice, bob) = playing(false).await;
    remove(&room, &alice, bob.id);
    settle().await;
    assert_eq!(alice.rejection(), Some(ErrorCode::WrongPhase));
}

// ── Names ──

#[tokio::test(start_paused = true)]
async fn a_rename_reaches_the_room_at_once_and_nobody_can_copy_a_players_name() {
    let (room, mut alice, mut bob) = lobby(true).await;
    alice.events();
    room.send(RoomCommand::Rename { player_id: bob.id, name: "alice".into() });
    room.send(RoomCommand::Rename { player_id: id(9), name: "Nobody".into() }); // not here: ignored
    settle().await;
    let renamed = ServerEvent::PlayerRenamed { player_id: bob.id, seat: Some(PlayerIdx(1)), name: "alice (2)".into() };
    assert_eq!(alice.events(), vec![renamed]);

    let _charlie = room.attach(id(3), 3, "ALICE");
    settle().await;
    room.request(alice.id, None, Request::Lobby(LobbyAction::Resync));
    settle().await;
    let (_, view) = welcome(&alice.events()).unwrap();
    assert_eq!(view.seats[1].as_ref().map(|seat| seat.name.as_str()), Some("alice (2)"));
    assert_eq!(view.watchers.iter().map(|w| w.name.as_str()).collect::<Vec<_>>(), vec!["ALICE (2)"]);
    bob.events();
}

// ── After a game ──

/// A game Alice lost by missing three turns in a row while Bob drew on his. Both are still seated.
async fn finished_game() -> (TestRoom, Client, Client) {
    let (room, alice, bob) = playing(false).await;
    for turn in 0..5 {
        if turn % 2 == 1 {
            room.act(&bob, Action::Draw);
        }
        sleep(Duration::from_secs(TURN)).await;
    }
    (room, alice, bob)
}

fn score(events: &[ServerEvent]) -> Option<Score> {
    events.iter().find_map(|e| match e {
        ServerEvent::GameOver { score, .. } => Some(*score),
        _ => None,
    })
}

#[tokio::test(start_paused = true)]
async fn after_a_game_the_room_is_a_lobby_with_the_result_and_the_score() {
    let (room, mut alice, _bob) = finished_game().await;
    let events = alice.events();
    assert_eq!(game_over(&events), Some((Some(PlayerIdx(1)), EndReason::MissedTurns)));
    assert_eq!(score(&events), Some(Score { wins: [0, 1], draws: 0 }));

    room.request(alice.id, None, Request::Lobby(LobbyAction::Resync));
    settle().await;
    let (_, view) = welcome(&alice.events()).unwrap();
    assert_eq!(view.phase, PhaseView::Lobby);
    assert!(view.last_result.is_some());
    assert!(view.seats.iter().flatten().all(|seat| !seat.ready), "both get ready again for a rematch");
}

#[tokio::test(start_paused = true)]
async fn a_rematch_needs_both_ready_and_the_other_player_starts_it() {
    let (room, mut alice, mut bob) = finished_game().await;
    room.request(alice.id, None, Request::Lobby(LobbyAction::PlayAgain));
    room.ready_one(bob.id);
    settle().await;
    room.request(alice.id, None, Request::Lobby(LobbyAction::NotReady));
    sleep(Duration::from_secs(4)).await;
    let events = bob.events();
    assert!(has(&events, |e| *e == ServerEvent::PlayerReady { seat: PlayerIdx(0), ready: false }));
    assert!(!has(&events, |e| matches!(e, ServerEvent::GameStarted { .. })), "taking it back stopped the countdown");

    room.ready_one(alice.id);
    sleep(Duration::from_secs(4)).await;
    let started = alice.events().into_iter().find_map(|e| match e {
        ServerEvent::GameStarted { game } => Some(game.turn.seat),
        _ => None,
    });
    assert_eq!(started, Some(PlayerIdx(1)), "Alice started the first game, so Bob starts this one");
}

#[tokio::test(start_paused = true)]
async fn a_new_opponent_starts_a_new_score() {
    let (room, mut alice, bob) = finished_game().await;
    room.leave(bob.id);
    let _charlie = room.join(3, "Charlie").await;
    room.request(alice.id, None, Request::Lobby(LobbyAction::Resync));
    settle().await;
    let (_, view) = welcome(&alice.events()).unwrap();
    assert_eq!(view.score, Score::default());
}
