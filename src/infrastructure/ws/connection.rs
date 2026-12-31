//! One open socket, between a player and their room.

use std::ops::ControlFlow::{self, Break, Continue};
use std::sync::Arc;
use std::time::{Duration, Instant};

use actix_ws::{CloseCode, CloseReason, Message, MessageStream, ProtocolError, Session};
use futures_util::StreamExt;
use tokio::sync::mpsc;

use crate::core::player::PlayerId;
use crate::infrastructure::limits::rate_limit::TokenBucket;
use crate::infrastructure::protocol::error::ErrorCode;
use crate::infrastructure::protocol::message::{ClientMsg, Envelope, ReplyError, ReqId, ReqIdOnly, ServerMsg};
use crate::infrastructure::room::command::Request;
use crate::infrastructure::room::handle::RoomHandle;

/// How often the server pings, and how long a silent client is kept.
const PING_EVERY: Duration = Duration::from_secs(30);
const SILENCE_LIMIT: Duration = Duration::from_secs(75);
/// Messages per second a client may send, and how many at once.
const MSGS_PER_SECOND: f64 = 10.0;
const MSG_BURST: f64 = 20.0;

/// Whether the connection goes on, or why it ended, for the log.
type Flow = ControlFlow<String>;

pub struct Connection {
    room: Arc<RoomHandle>,
    player_id: PlayerId,
    session: Session,
    /// The number of the last message sent.
    seq: u64,
    last_heard: Instant,
    rate: TokenBucket,
}

impl Connection {
    pub fn new(room: Arc<RoomHandle>, player_id: PlayerId, session: Session) -> Self {
        let now = Instant::now();
        let rate = TokenBucket::new(MSGS_PER_SECOND, MSG_BURST, now);
        Self { room, player_id, session, seq: 0, last_heard: now, rate }
    }

    /// Carries messages both ways until the socket closes. `outbox` is what the room sends.
    pub async fn run(mut self, mut outbox: mpsc::Receiver<ServerMsg>, mut messages: MessageStream) {
        let (room_id, player_id, opened) = (self.room.game_id.short().to_string(), self.player_id, Instant::now());
        log::info!("room={room_id} player={player_id} socket opened");

        let mut heartbeat = tokio::time::interval(PING_EVERY);
        let why = loop {
            let flow = tokio::select! {
                msg = outbox.recv() => self.on_room_msg(msg).await,
                _ = heartbeat.tick() => self.on_heartbeat().await,
                msg = messages.next() => self.on_client_msg(msg).await,
            };
            if let Break(why) = flow {
                break why;
            }
        };

        log::info!("room={room_id} player={player_id} socket closed after {}s: {why}", opened.elapsed().as_secs());
    }

    async fn on_room_msg(&mut self, msg: Option<ServerMsg>) -> Flow {
        match msg {
            Some(ServerMsg::Close { code, reason }) => {
                self.close(code, reason).await;
                Break(format!("by the server, {code} {reason}"))
            }
            Some(msg) => self.send(&msg).await,
            None => {
                // The room dropped this socket without a word: it fell too far behind,
                // or the room's actor stopped. Reconnecting gets a fresh snapshot, or
                // 4002 if the room is really gone.
                self.close(CloseCode::Again, "Lost the room, reconnect").await;
                Break("the room let go of it".into())
            }
        }
    }

    async fn on_heartbeat(&mut self) -> Flow {
        if self.last_heard.elapsed() > SILENCE_LIMIT {
            self.close(CloseCode::Away, "No response to ping").await;
            return Break("no answer to pings".into());
        }
        match self.session.ping(b"").await {
            Ok(()) => Continue(()),
            Err(_) => Break("could not ping".into()),
        }
    }

    async fn on_client_msg(&mut self, msg: Option<Result<Message, ProtocolError>>) -> Flow {
        let msg = match msg {
            Some(Ok(msg)) => msg,
            Some(Err(e)) => return Break(format!("connection error, {e}")),
            None => return Break("the stream ended".into()),
        };
        self.last_heard = Instant::now();
        match msg {
            Message::Text(_) if !self.rate.try_take(self.last_heard) => {
                self.close(CloseCode::Policy, "Too many messages").await;
                Break("too many messages".into())
            }
            Message::Text(text) => match self.pass_on(&text) {
                Ok(()) => Continue(()),
                Err((req_id, error)) => self.send(&ServerMsg::reply(req_id, Err(error))).await,
            },
            Message::Ping(bytes) => match self.session.pong(&bytes).await {
                Ok(()) => Continue(()),
                Err(_) => Break("could not answer a ping".into()),
            },
            Message::Close(reason) => {
                let code = reason.map_or("no code".into(), |r| u16::from(r.code).to_string());
                Break(format!("by the player, {code}"))
            }
            _ => Continue(()),
        }
    }

    /// Gives a request to the room, which replies to it. One that can't reach the room is
    /// answered here, with the error returned.
    fn pass_on(&self, text: &str) -> Result<(), (Option<ReqId>, ReplyError)> {
        let ClientMsg { req_id, body } = serde_json::from_str::<ClientMsg<Request>>(text).map_err(|e| {
            // Quoted and cut: the error repeats the player's own text, which could fake log lines.
            let error: String = e.to_string().chars().take(200).collect();
            let (room_id, player_id) = (self.room.game_id.short(), self.player_id);
            log::warn!("room={room_id} player={player_id} sent a message we can't read: {error:?}");
            let req_id = serde_json::from_str::<ReqIdOnly>(text).ok().and_then(|r| r.req_id);
            (req_id, ReplyError::new(ErrorCode::BadMessage, e.to_string()))
        })?;
        self.room
            .request(self.player_id, req_id, body)
            .map_err(|_| (req_id, ReplyError::new(ErrorCode::RoomClosed, "The room is closed")))
    }

    /// Writes one message, with the next number.
    async fn send(&mut self, msg: &ServerMsg) -> Flow {
        self.seq += 1;
        let json = match serde_json::to_string(&Envelope { seq: self.seq, msg }) {
            Ok(json) => json,
            Err(e) => {
                log::error!("could not serialize a message: {e}");
                return Continue(());
            }
        };
        match self.session.text(json).await {
            Ok(()) => Continue(()),
            Err(_) => Break("could not send".into()),
        }
    }

    async fn close(&self, code: impl Into<CloseCode>, reason: &str) {
        close(self.session.clone(), code, reason).await;
    }
}

/// Closes a socket, telling the client why.
pub async fn close(session: Session, code: impl Into<CloseCode>, reason: &str) {
    let _ = session.close(Some(CloseReason { code: code.into(), description: Some(reason.into()) })).await;
}
