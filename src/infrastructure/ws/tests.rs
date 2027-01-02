//! Real sockets on a local port, as a browser opens them.

use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;
use std::time::{Duration, Instant};

use actix_web::{App, HttpServer, web};
use awc::error::{WsClientError, WsProtocolError};
use awc::ws::{Frame, Message};
use futures_util::{Sink, SinkExt, Stream, StreamExt};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio::time::timeout;

use crate::app_state::AppState;
use crate::core::game_id::GameId;
use crate::core::player::PlayerId;
use crate::infrastructure::http::routes::routes;
use crate::infrastructure::limits::rate_limit::{CONNECT_BURST, KeyedLimiter, WRONG_CODE_BURST};
use crate::infrastructure::room::command::RoomCommand;
use crate::infrastructure::room::finished::FinishedGames;
use crate::infrastructure::room::handle::RoomHandle;
use crate::infrastructure::room::listing::InvitePreview;
use crate::infrastructure::room::seat::JoinStatus;
use crate::infrastructure::room::settings::{RoomSettings, Visibility};

use super::open_sockets::MAX_SOCKETS_PER_IP;

/// Where every socket of these tests comes from.
const HERE: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);
/// Longest wait for something the server should do at once.
const SOON: Duration = Duration::from_secs(10);

struct Server {
    address: String,
    state: web::Data<AppState>,
}

struct Player {
    id: PlayerId,
    token: String,
}

impl Server {
    fn start() -> Self {
        let state = web::Data::new(AppState::for_tests(KeyedLimiter::new(1.0, 10.0)));
        let shared = state.clone();
        let http = HttpServer::new(move || App::new().app_data(shared.clone()).configure(routes))
            .workers(1)
            .disable_signals()
            .bind((HERE, 0))
            .expect("a free port");
        let address = http.addrs()[0].to_string();
        actix_rt::spawn(http.run());
        Self { address, state }
    }

    fn player(&self, name: &str) -> Player {
        let (token, id) = self.state.sessions.lock().unwrap().create(Instant::now(), name.into());
        Player { id, token }
    }

    /// Opens a room of `creator` and returns its invite code.
    fn room(&self, creator: &Player, visibility: Visibility) -> String {
        let game_id = GameId::random();
        let settings = RoomSettings { visibility, ..Default::default() };
        let (shutdown_tx, _) = mpsc::unbounded_channel();
        let thinkers = self.state.thinkers.clone();
        self.add(RoomHandle::new_arc(
            game_id,
            settings,
            creator.id,
            None,
            thinkers,
            FinishedGames::queue().0,
            shutdown_tx,
        ))
    }

    /// A room played by the test, which gets its commands.
    fn fake_room(&self) -> (String, mpsc::UnboundedReceiver<RoomCommand>) {
        let (cmd_tx, commands) = mpsc::unbounded_channel();
        (self.add(Arc::new(RoomHandle::new_with_tx(cmd_tx))), commands)
    }

    fn add(&self, room: Arc<RoomHandle>) -> String {
        let game_id = room.game_id.clone();
        self.state.rooms.lock().unwrap().insert(game_id.clone(), room);
        self.state.invite_codes.lock().unwrap().create_code(game_id).to_string()
    }

    async fn open(&self, path: &str, origin: Option<&str>) -> Result<Socket, WsClientError> {
        let mut request = awc::Client::new().ws(format!("ws://{}{path}", self.address));
        if let Some(origin) = origin {
            request = request.origin(origin);
        }
        let (_, io) = request.connect().await?;
        Ok(Socket { io: Box::new(io) })
    }

    async fn join(&self, player: &Player, code: &str) -> Socket {
        self.open(&path(player, code), None).await.expect("the handshake is accepted")
    }

    /// The close code and reason of a socket that is refused.
    async fn refusal(&self, path: &str) -> (u16, String) {
        self.open(path, None).await.expect("refused by a close code, not by the handshake").closed().await
    }

    /// Waits until the server has let go of every socket.
    async fn no_sockets_open(&self) {
        let none = async {
            while self.state.open_sockets.count() > 0 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        timeout(SOON, none).await.expect("the socket is still counted as open");
    }
}

fn path(player: &Player, code: &str) -> String {
    format!("/ws/{code}?v=1&token={}", player.token)
}

trait Io: Stream<Item = Result<Frame, WsProtocolError>> + Sink<Message, Error = WsProtocolError> + Unpin {}
impl<T: Stream<Item = Result<Frame, WsProtocolError>> + Sink<Message, Error = WsProtocolError> + Unpin> Io for T {}

/// The player's end of a socket.
struct Socket {
    io: Box<dyn Io>,
}

impl Socket {
    /// What the server sends next, its pings left out. `None` once the connection has ended.
    async fn next(&mut self) -> Option<Frame> {
        loop {
            match timeout(SOON, self.io.next()).await.expect("nothing came") {
                Some(Ok(Frame::Ping(_))) => {}
                Some(Ok(frame)) => return Some(frame),
                Some(Err(_)) | None => return None,
            }
        }
    }

    async fn message(&mut self) -> Value {
        match self.next().await {
            Some(Frame::Text(text)) => serde_json::from_slice(&text).expect("valid JSON"),
            other => panic!("expected a message, got {other:?}"),
        }
    }

    /// The code and reason the server closes with, after whatever it still had to say.
    async fn closed(&mut self) -> (u16, String) {
        loop {
            match self.next().await {
                Some(Frame::Text(_)) => {}
                Some(Frame::Close(Some(reason))) => {
                    return (reason.code.into(), reason.description.unwrap_or_default());
                }
                other => panic!("expected a close, got {other:?}"),
            }
        }
    }

    async fn send(&mut self, message: Message) {
        self.io.send(message).await.expect("sent");
    }

    async fn say(&mut self, message: Value) {
        self.send(Message::Text(message.to_string().into())).await;
    }
}

#[actix_web::test]
async fn messages_are_numbered_and_each_request_gets_its_reply() {
    let server = Server::start();
    let alice = server.player("Alice");
    let mut socket = server.join(&alice, &server.room(&alice, Visibility::Private)).await;

    let welcome = socket.message().await;
    assert_eq!((&welcome["seq"], &welcome["event"]["type"]), (&json!(1), &json!("welcome")));
    assert_eq!(welcome["event"]["you"], json!({ "player_id": alice.id, "seat": 0 }));

    socket.say(json!({ "req_id": 4, "type": "resync" })).await;
    let again = socket.message().await;
    assert_eq!((&again["seq"], &again["event"]["type"]), (&json!(2), &json!("welcome")));
    assert_eq!(socket.message().await, json!({ "seq": 3, "kind": "reply", "req_id": 4, "ok": true }));
}

#[actix_web::test]
async fn a_message_that_cannot_be_read_is_answered_and_the_socket_stays_open() {
    let server = Server::start();
    let alice = server.player("Alice");
    let mut socket = server.join(&alice, &server.room(&alice, Visibility::Private)).await;
    socket.message().await;

    for (text, req_id) in [(r#"{ "req_id": 6, "type": "fly" }"#, json!(6)), ("not JSON", Value::Null)] {
        socket.send(Message::Text(text.into())).await;
        let reply = socket.message().await;
        assert_eq!((&reply["req_id"], &reply["ok"]), (&req_id, &json!(false)));
        assert_eq!(reply["error"]["code"], "bad_message");
    }

    socket.send(Message::Ping("still there?".into())).await;
    assert_eq!(socket.next().await, Some(Frame::Pong("still there?".into())));
}

#[actix_web::test]
async fn too_many_messages_close_the_socket() {
    let server = Server::start();
    let alice = server.player("Alice");
    let mut socket = server.join(&alice, &server.room(&alice, Visibility::Private)).await;

    for _ in 0..60 {
        // The server may close while the rest are on their way.
        if socket.io.send(Message::Text(r#"{ "type": "resync" }"#.into())).await.is_err() {
            break;
        }
    }
    assert_eq!(socket.closed().await, (1008, "Too many messages".into()));
    server.no_sockets_open().await;
}

#[actix_web::test]
async fn a_message_that_is_too_large_ends_the_connection() {
    let server = Server::start();
    let alice = server.player("Alice");
    let mut socket = server.join(&alice, &server.room(&alice, Visibility::Private)).await;
    socket.message().await;

    socket.send(Message::Text("x".repeat(5000).into())).await;
    assert_eq!(socket.next().await, None);
    server.no_sockets_open().await;
}

#[actix_web::test]
async fn leaving_and_a_second_tab_close_the_socket_with_their_own_code() {
    let server = Server::start();
    let alice = server.player("Alice");
    let code = server.room(&alice, Visibility::Private);

    let mut first = server.join(&alice, &code).await;
    first.message().await;
    let mut second = server.join(&alice, &code).await;
    second.message().await;
    assert_eq!(first.closed().await, (4003, "Opened in another tab".into()));

    second.say(json!({ "req_id": 1, "type": "leave" })).await;
    assert_eq!(second.message().await["ok"], true);
    assert_eq!(second.closed().await, (1000, "Left the room".into()));
    server.no_sockets_open().await;
}

#[actix_web::test]
async fn the_others_hear_of_a_player_who_disconnects() {
    let server = Server::start();
    let (alice, bob) = (server.player("Alice"), server.player("Bob"));
    let code = server.room(&alice, Visibility::Public);
    let mut alices = server.join(&alice, &code).await;
    alices.message().await;

    let closes_politely = async |mut socket: Socket| {
        socket.message().await;
        socket.send(Message::Close(None)).await;
        socket
    };
    let bobs = closes_politely(server.join(&bob, &code).await).await;
    assert_eq!(alices.message().await["event"]["type"], "player_joined");
    let gone = alices.message().await;
    assert_eq!((&gone["event"]["type"], &gone["event"]["connected"]), (&json!("connection"), &json!(false)));
    drop(bobs);

    // And of one whose connection just ends.
    let mut bobs = server.join(&bob, &code).await;
    bobs.message().await;
    assert_eq!(alices.message().await["event"]["connected"], true);
    drop(bobs);
    assert_eq!(alices.message().await["event"]["connected"], false);
    assert_eq!(server.state.open_sockets.count(), 1, "only Alice's is still counted");
}

#[actix_web::test]
async fn whoever_cannot_come_in_is_told_why() {
    let server = Server::start();
    let (alice, bob, carol) = (server.player("Alice"), server.player("Bob"), server.player("Carol"));
    let (private, public) = (server.room(&alice, Visibility::Private), server.room(&alice, Visibility::Public));

    let old = format!("/ws/{private}?v=0&token={}", alice.token);
    assert_eq!(server.refusal(&old).await, (4004, "Unsupported protocol version".into()));
    let unknown = format!("/ws/{private}?v=1&token=nobody");
    assert_eq!(server.refusal(&unknown).await, (4001, "Unknown session".into()));
    assert_eq!(server.refusal(&path(&alice, "NOROOM")).await, (4002, "Room not found".into()));
    assert_eq!(server.refusal(&path(&bob, &private)).await.0, 4007, "nobody is there to let Bob in");

    let mut seated = [server.join(&alice, &public).await, server.join(&bob, &public).await];
    for socket in &mut seated {
        socket.message().await;
    }
    assert_eq!(server.refusal(&path(&carol, &public)).await, (4005, "Room is full".into()));

    let elsewhere = server.open(&path(&alice, &private), Some("https://example.com")).await;
    assert!(matches!(elsewhere, Err(WsClientError::InvalidResponseStatus(status)) if status == 403));
}

#[actix_web::test]
async fn each_limit_refuses_the_socket_with_its_own_reason() {
    let server = Server::start();
    let (alice, bob) = (server.player("Alice"), server.player("Bob"));
    let code = server.room(&alice, Visibility::Private);

    for _ in 0..CONNECT_BURST as usize {
        server.state.connect_limiter.lock().unwrap().allow(bob.id, Instant::now());
    }
    let refused = server.refusal(&path(&bob, &code)).await;
    assert_eq!(refused, (1008, "Connecting too often, try again later".into()));

    let others: Vec<_> = (0..MAX_SOCKETS_PER_IP).map(|_| server.state.open_sockets.open(HERE)).collect();
    let refused = server.refusal(&path(&alice, &code)).await;
    assert_eq!(refused, (1008, "Too many connections from your network".into()));
    drop(others);

    for _ in 0..WRONG_CODE_BURST as usize {
        server.state.code_limiter.lock().unwrap().allow(HERE, Instant::now());
    }
    let refused = server.refusal(&path(&alice, &code)).await;
    assert_eq!(refused, (1008, "Too many wrong invite codes, try again later".into()));
    server.no_sockets_open().await;
}

#[actix_web::test]
async fn a_room_that_stops_answering_closes_its_sockets() {
    let server = Server::start();
    let id = PlayerId(uuid::Uuid::new_v4());
    let sessions = &server.state.sessions;
    let token = sessions.lock().unwrap().create_for_account(Instant::now(), id, "Alice".into(), "login".into());
    let alice = Player { id, token };
    let (code, mut commands) = server.fake_room();

    let room = async {
        let Some(RoomCommand::Preview { reply, .. }) = commands.recv().await else { panic!("expected a preview") };
        let preview = InvitePreview {
            host_name: None,
            host_online: false,
            seats_free: 2,
            join: JoinStatus::New,
            settings: RoomSettings::default(),
        };
        assert!(reply.send(preview).is_ok());
        let Some(RoomCommand::Attach { sender, account, .. }) = commands.recv().await else {
            panic!("expected a socket")
        };
        assert!(account, "the room knows who plays with an account");
        sender
    };
    let (mut socket, outbox) = tokio::join!(server.join(&alice, &code), room);

    drop(commands);
    socket.say(json!({ "req_id": 9, "type": "resync" })).await;
    let reply = socket.message().await;
    assert_eq!((&reply["req_id"], &reply["error"]["code"]), (&json!(9), &json!("room_closed")));

    drop(outbox);
    assert_eq!(socket.closed().await, (1013, "Lost the room, reconnect".into()));
    server.no_sockets_open().await;
}
