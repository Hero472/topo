use std::time::{Duration, Instant};

use actix_web::{web, HttpRequest, HttpResponse};
use actix_ws::{CloseCode, CloseReason, Message, Session};
use futures_util::StreamExt;
use serde::Deserialize;

use crate::app_state::AppState;
use crate::infrastructure::error::ErrorCode;
use crate::infrastructure::message::{ClientMsg, Envelope, PROTOCOL_VERSION, ReplyError, ReqIdOnly, ServerMsg, close_code};
use crate::infrastructure::rate_limit::{TokenBucket, client_ip};
use crate::infrastructure::room::room_command::Request;
use crate::infrastructure::room::seat::JoinStatus;

/// How often the server pings, and how long a silent client is kept.
const PING_EVERY: Duration = Duration::from_secs(30);
const SILENCE_LIMIT: Duration = Duration::from_secs(75);
/// Largest message a client may send. Every valid message is far smaller.
const MAX_FRAME: usize = 4 * 1024;
/// Messages per second a client may send, and how many at once.
const MSGS_PER_SECOND: f64 = 10.0;
const MSG_BURST: f64 = 20.0;

#[derive(Deserialize)]
pub struct WsQuery {
    /// The secret from `POST /api/session`. The player's name comes with it.
    token: Option<String>,
    /// The client's protocol version; must be `PROTOCOL_VERSION`.
    v: Option<u32>,
    /// The invite link's key (the `#k=` part of the link), to sit in a private room without knocking.
    key: Option<String>,
}

pub async fn ws_handler(
    req: HttpRequest,
    body: web::Payload,
    state: web::Data<AppState>,
    path: web::Path<String>,
    query: web::Query<WsQuery>,
) -> Result<HttpResponse, actix_web::Error> {

    let origin = req.headers().get(actix_web::http::header::ORIGIN).and_then(|v| v.to_str().ok());
    if !state.allowed_origins.allows(origin) {
        log::warn!("WebSocket refused for origin {:?}", origin);
        return Err(actix_web::error::ErrorForbidden("Origin not allowed"));
    }

    if query.v != Some(PROTOCOL_VERSION) {
        return refuse(&req, body, close_code::BAD_VERSION, "Unsupported protocol version");
    }

    let guest = query.token.as_deref().and_then(|token| state.sessions.lock().unwrap().guest(token, Instant::now()));
    let Some((player_id, username)) = guest else {
        return refuse(&req, body, close_code::BAD_SESSION, "Unknown session");
    };

    if !state.connect_limiter.lock().unwrap().allow(player_id, Instant::now()) {
        return refuse(&req, body, CloseCode::Policy.into(), "Connecting too often, try again later");
    }
    let ip = client_ip(&req);
    let socket = ip.map(|ip| state.open_sockets.open(ip));
    if let Some(None) = socket {
        return refuse(&req, body, CloseCode::Policy.into(), "Too many connections from your network");
    }

    let Ok(room) = state.room_by_code(&req, &path) else {
        return refuse(&req, body, CloseCode::Policy.into(), "Too many wrong invite codes, try again later");
    };
    let Some(room) = room else {
        return refuse(&req, body, close_code::ROOM_CLOSED, "Room not found");
    };

    log::info!("ws_handler code={}, player={:?}, username={}", path.as_str(), player_id, username);

    // ── 1. Check there's a place for this player ──
    match room.preview(Some(player_id), query.key.clone()).await.map(|preview| preview.join) {
        None => return refuse(&req, body, close_code::ROOM_CLOSED, "Room not found"),
        Some(JoinStatus::Full) => return refuse(&req, body, close_code::ROOM_FULL, "Room is full"),
        Some(JoinStatus::NoHost) => return refuse(&req, body, close_code::NO_HOST, "Nobody is in the room to let you in"),
        Some(_) => {}
    }

    // ── 2. Upgrade, then attach: the room seats, reconnects or lets the player watch ──
    let (response, mut session, msg_stream) = actix_ws::handle(&req, body)
        .map_err(|e| {
            log::error!("WebSocket upgrade failed: {}", e);
            actix_web::error::ErrorInternalServerError(e)
        })?;

    let mut msg_stream = msg_stream.max_frame_size(MAX_FRAME);
    let (conn_id, mut event_rx) = room.attach(player_id, username, query.key.clone());
    let room_clone = room.clone();

    // ── 3. Spawn the WebSocket handling task ──
    actix_rt::spawn(async move {
        let _socket = socket; // Counted as open until this task ends.
        log::debug!("Spawned WebSocket task for player {:?}", player_id);

        let mut heartbeat = tokio::time::interval(PING_EVERY);
        let mut last_heard = Instant::now();
        let mut rate = TokenBucket::new(MSGS_PER_SECOND, MSG_BURST, Instant::now());
        let mut seq = 0;

        loop {
            tokio::select! {
                // ── Incoming Server Events ──
                maybe_event = event_rx.recv() => {
                    match maybe_event {
                        Some(ServerMsg::Close { code, reason }) => {
                            log::info!("Closing the socket of player {:?}: {}", player_id, reason);
                            let _ = session.close(Some(close_reason(code, reason))).await;
                            break;
                        }
                        Some(msg) => {
                            if !send(&mut session, &mut seq, &msg).await {
                                log::debug!("Failed to send message to player {:?}, breaking loop", player_id);
                                break;
                            }
                        }
                        None => {
                            // The room dropped this socket without a word: it fell too far behind,
                            // or the room's actor stopped. Reconnecting gets a fresh snapshot, or
                            // 4002 if the room is really gone.
                            log::info!("Room channel closed for player {:?}", player_id);
                            let _ = session.close(Some(close_reason(CloseCode::Again, "Lost the room, reconnect"))).await;
                            break;
                        }
                    }
                }

                // ── Heartbeat ──
                _ = heartbeat.tick() => {
                    if last_heard.elapsed() > SILENCE_LIMIT {
                        log::info!("No pong from player {:?}, closing", player_id);
                        let _ = session.close(Some(close_reason(CloseCode::Away, "No response to ping"))).await;
                        break;
                    }
                    if session.ping(b"").await.is_err() {
                        log::debug!("Heartbeat ping failed for player {:?}", player_id);
                        break;
                    }
                }

                // ── Incoming Client Messages ──
                maybe_msg = msg_stream.next() => {
                    if matches!(maybe_msg, Some(Ok(_))) {
                        last_heard = Instant::now();
                    }
                    match maybe_msg {
                        Some(Ok(msg)) => match msg {
                            Message::Text(_) if !rate.try_take(Instant::now()) => {
                                log::warn!("Player {:?} sends too fast, closing", player_id);
                                let _ = session.close(Some(close_reason(CloseCode::Policy, "Too many messages"))).await;
                                break;
                            }
                            Message::Text(text) => {
                                // The room replies to a request it receives; the rest is answered here.
                                let reply = match serde_json::from_str::<ClientMsg<Request>>(&text) {
                                    Ok(ClientMsg { req_id, body }) => match room_clone.request(player_id, req_id, body) {
                                        Ok(()) => None,
                                        Err(_) => Some((req_id, ReplyError::new(ErrorCode::RoomClosed, "The room is closed"))),
                                    },
                                    Err(e) => {
                                        log::warn!("Failed to parse client message from {:?}: {}", player_id, e);
                                        let req_id = serde_json::from_str::<ReqIdOnly>(&text).ok().and_then(|r| r.req_id);
                                        Some((req_id, ReplyError::new(ErrorCode::BadMessage, e.to_string())))
                                    }
                                };
                                if let Some((req_id, error)) = reply
                                    && !send(&mut session, &mut seq, &ServerMsg::reply(req_id, Err(error))).await
                                {
                                    break;
                                }
                            }
                            Message::Ping(bytes) => {
                                if session.pong(&bytes).await.is_err() {
                                    break;
                                }
                            }
                            Message::Pong(_) => {}
                            Message::Close(reason) => {
                                log::info!("Client sent Close frame for player {:?}: {:?}", player_id, reason);
                                break;
                            }
                            _ => {}
                        },
                        Some(Err(e)) => {
                            if let actix_ws::ProtocolError::Io(ref io_err) = e {
                                log::info!(
                                    "Client disconnected (I/O: {:?}) for player {:?}", 
                                    io_err, 
                                    player_id
                                );
                            } else {
                                log::error!("WebSocket protocol error for player {:?}: {}", player_id, e);
                            }
                            break;
                        }
                        None => {
                            log::info!("WebSocket stream ended for player {:?}", player_id);
                            break;
                        }
                    }
                }
            }
        }

        log::info!("Player {:?} network disconnected, starting grace period", player_id);
        let _ = room_clone.network_disconnect(player_id, conn_id);
    });

    Ok(response)
}
/// Writes one message, numbered with the socket's next `seq`. False if the socket is gone.
async fn send(session: &mut Session, seq: &mut u64, msg: &ServerMsg) -> bool {
    *seq += 1;
    match serde_json::to_string(&Envelope { seq: *seq, msg }) {
        Ok(json) => session.text(json).await.is_ok(),
        Err(e) => {
            log::error!("Could not serialize {:?}: {}", msg, e);
            true
        }
    }
}

fn close_reason(code: impl Into<CloseCode>, description: &str) -> CloseReason {
    CloseReason { code: code.into(), description: Some(description.into()) }
}

/// Accepts the WebSocket only to close it straight away with `code`. Browsers can't read the
/// HTTP status of a refused handshake, but they can read a close code.
fn refuse(req: &HttpRequest, body: web::Payload, code: u16, description: &str) -> Result<HttpResponse, actix_web::Error> {
    log::info!("WebSocket refused with {}: {}", code, description);
    let (response, session, _msg_stream) = actix_ws::handle(req, body)?;
    let reason = close_reason(code, description);
    actix_rt::spawn(async move {
        let _ = session.close(Some(reason)).await;
    });
    Ok(response)
}
