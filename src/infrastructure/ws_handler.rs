use std::time::{Duration, Instant};

use actix_web::{web, HttpRequest, HttpResponse};
use actix_ws::Message;
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};

use crate::app_state::AppState;
use crate::core::game::actions::Action;
use crate::infrastructure::rate_limit::TokenBucket;
use crate::infrastructure::room::seat::JoinStatus;
use crate::infrastructure::room::room_command::LobbyAction;
use crate::utils::invite_code::InviteCode;

/// How often the server pings, and how long a silent client is kept.
const PING_EVERY: Duration = Duration::from_secs(30);
const SILENCE_LIMIT: Duration = Duration::from_secs(75);
/// Largest message a client may send. Every valid message is far smaller.
const MAX_FRAME: usize = 4 * 1024;
/// Messages per second a client may send, and how many at once.
const MSGS_PER_SECOND: f64 = 10.0;
const MSG_BURST: f64 = 20.0;

// ── Router enum for incoming WebSocket messages ──
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ClientMessage {
    Lobby(LobbyAction),
    Game(Action),
}

#[derive(Deserialize)]
pub struct WsQuery {
    /// The secret from `POST /api/session`.
    token: String,
    username: Option<String>,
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

    let invite_code = InviteCode(path.into_inner());

    let game_id = {
        let codes = state.invite_codes.lock().unwrap();
        match codes.resolve(&invite_code) {
            Some(id) => id.clone(),
            None => {
                return Err(actix_web::error::ErrorNotFound("Invalid or expired game invite code"));
            }
        }
    };

    let player_id = state.sessions.lock().unwrap().resolve(&query.token, std::time::Instant::now())
        .ok_or_else(|| actix_web::error::ErrorUnauthorized("Unknown session token"))?;
    let username = query.username.as_deref().unwrap_or("Anonymous").to_string();

    log::info!("ws_handler room={}, player={:?}, username={}", game_id, player_id, username);

    // ── 1. Get the room ──
    let room = {
        let rooms = state.rooms.lock().unwrap();
        match rooms.get(&game_id) {
            Some(room) => room.clone(),
            None => {
                return Err(actix_web::error::ErrorNotFound("Game not found"));
            }
        }
    };

    let join_status = room.check_join(player_id).await;
    if join_status == JoinStatus::Full {
        return Err(actix_web::error::ErrorConflict("Room is full"));
    }

    // ── 2. Subscribe FIRST to ensure the actor has a channel to send to ──
    let (conn_id, mut event_rx) = room.subscribe_player(player_id);

    // ── 3. Handle join/reconnect logic (a spectator only needs the subscription) ──
    let join_result = match join_status {
        JoinStatus::Returning => room.reconnect_player(player_id),
        JoinStatus::New => room.add_player(player_id, username.clone()),
        JoinStatus::Spectator | JoinStatus::Full => Ok(()),
    };

    if let Err(e) = join_result {
        log::error!("Failed to join/reconnect player {:?}: {:?}", player_id, e);
        // Cleanup the subscription placeholder we just created since the join failed
        let _ = room.unsubscribe_player(player_id);
        return Err(actix_web::error::ErrorInternalServerError("Could not join room"));
    }

    // ── 4. Upgrade to WebSocket ──
    let (response, mut session, msg_stream) = actix_ws::handle(&req, body)
        .map_err(|e| {
            log::error!("WebSocket upgrade failed: {}", e);
            actix_web::error::ErrorInternalServerError(e)
        })?;

    let mut msg_stream = msg_stream.max_frame_size(MAX_FRAME);
    let room_clone = room.clone();

    // ── 5. Spawn the WebSocket handling task ──
    actix_rt::spawn(async move {
        log::debug!("Spawned WebSocket task for player {:?}", player_id);

        let mut heartbeat = tokio::time::interval(PING_EVERY);
        let mut last_heard = Instant::now();
        let mut rate = TokenBucket::new(MSGS_PER_SECOND, MSG_BURST, Instant::now());

        loop {
            tokio::select! {
                // ── Incoming Server Events ──
                maybe_event = event_rx.recv() => {
                    match maybe_event {
                        Some(game_msg) => {
                            let json = match serde_json::to_string(&game_msg.event) {
                                Ok(s) => s,
                                Err(e) => {
                                    log::error!("Serialization error for player {:?}: {}", player_id, e);
                                    continue;
                                }
                            };
                            if session.text(json).await.is_err() {
                                log::debug!("Failed to send message to player {:?}, breaking loop", player_id);
                                break;
                            }
                        }
                        None => {
                            // Room shut down – channel closed
                            log::info!("Room channel closed for player {:?}", player_id);
                            let _ = session.close(Some(actix_ws::CloseReason {
                                code: actix_ws::CloseCode::Normal,
                                description: Some("Room closed".into()),
                            })).await;
                            break;
                        }
                    }
                }

                // ── Heartbeat ──
                _ = heartbeat.tick() => {
                    if last_heard.elapsed() > SILENCE_LIMIT {
                        log::info!("No pong from player {:?}, closing", player_id);
                        let _ = session.close(Some(actix_ws::CloseReason {
                            code: actix_ws::CloseCode::Away,
                            description: Some("No response to ping".into()),
                        })).await;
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
                                let _ = session.close(Some(actix_ws::CloseReason {
                                    code: actix_ws::CloseCode::Policy,
                                    description: Some("Too many messages".into()),
                                })).await;
                                break;
                            }
                            Message::Text(text) => {
                                match serde_json::from_str::<ClientMessage>(&text) {
                                    Ok(ClientMessage::Lobby(lobby_action)) => {
                                        if let Err(e) = room_clone.apply_lobby_action(player_id, lobby_action) {
                                            log::warn!("Failed to apply lobby action for {:?}: {:?}", player_id, e);
                                            let err = serde_json::json!({
                                                "type": "error",
                                                "code": "invalid_lobby_action",
                                                "message": format!("{:?}", e)
                                            });
                                            let _ = session.text(err.to_string()).await;
                                        }
                                    }
                                    Ok(ClientMessage::Game(game_action)) => {
                                        if let Err(e) = room_clone.apply_action(player_id, game_action) {
                                            log::warn!("Failed to apply game action for {:?}: {:?}", player_id, e);
                                            let err = serde_json::json!({
                                                "type": "error",
                                                "code": "invalid_move",
                                                "message": format!("{:?}", e)
                                            });
                                            let _ = session.text(err.to_string()).await;
                                        }
                                    }
                                    Err(e) => {
                                        log::warn!("Failed to parse client message from {:?}: {}", player_id, e);
                                        let err = serde_json::json!({
                                            "type": "error",
                                            "code": "invalid_action",
                                            "message": e.to_string()
                                        });
                                        let _ = session.text(err.to_string()).await;
                                    }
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