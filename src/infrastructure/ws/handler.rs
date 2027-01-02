//! Opening a WebSocket: who may, and what the others are told.

use std::sync::Arc;
use std::time::Instant;

use actix_web::{HttpRequest, HttpResponse, web};
use actix_ws::CloseCode;
use serde::Deserialize;

use super::connection::{Connection, close};
use super::open_sockets::SocketGuard;
use crate::app_state::AppState;
use crate::core::player::PlayerId;
use crate::infrastructure::protocol::message::{PROTOCOL_VERSION, close_code};
use crate::infrastructure::room::handle::RoomHandle;
use crate::infrastructure::room::seat::JoinStatus;

/// Largest message a client may send. Every valid message is far smaller.
const MAX_FRAME: usize = 4 * 1024;

#[derive(Deserialize)]
pub struct WsQuery {
    /// The secret from `POST /api/session`. The player's name comes with it.
    token: Option<String>,
    /// The client's protocol version; must be `PROTOCOL_VERSION`.
    v: Option<u32>,
    /// The invite link's key (the `#k=` part of the link), to sit in a private room without knocking.
    key: Option<String>,
}

/// Someone who may connect to a room.
struct Visitor {
    player_id: PlayerId,
    username: String,
    /// Whether they play as their account, and not as a guest.
    account: bool,
    room: Arc<RoomHandle>,
    /// Their place among the open sockets of their IP, if we know it.
    place: Option<SocketGuard>,
}

/// Why a socket is refused, as its close code and reason.
struct Refusal(u16, &'static str);

pub async fn ws_handler(
    req: HttpRequest,
    body: web::Payload,
    state: web::Data<AppState>,
    path: web::Path<String>,
    query: web::Query<WsQuery>,
) -> Result<HttpResponse, actix_web::Error> {
    let origin = req.headers().get(actix_web::http::header::ORIGIN).and_then(|v| v.to_str().ok());
    if !state.allowed_origins.allows(origin) {
        log::warn!("socket refused: origin {origin:?} is not allowed");
        return Err(actix_web::error::ErrorForbidden("Origin not allowed"));
    }
    let Visitor { player_id, username, account, room, place } = match admit(&state, &req, &path, &query).await {
        Ok(visitor) => visitor,
        Err(refusal) => return refuse(&req, body, refusal),
    };

    let (response, session, messages) = actix_ws::handle(&req, body).map_err(|e| {
        log::warn!("room={} player={player_id} socket upgrade failed: {e}", room.game_id.short());
        actix_web::error::ErrorInternalServerError(e)
    })?;
    // The room seats, reconnects or lets the player watch.
    let (conn_id, outbox) = room.attach(player_id, username, account, query.into_inner().key);

    actix_rt::spawn(async move {
        let _place = place; // Counted as open until this task ends.
        let connection = Connection::new(room.clone(), player_id, session);
        connection.run(outbox, messages.max_frame_size(MAX_FRAME)).await;
        let _ = room.network_disconnect(player_id, conn_id);
    });

    Ok(response)
}

/// Checks that the player is known, within the limits, and has a place in the room.
async fn admit(state: &AppState, req: &HttpRequest, code: &str, query: &WsQuery) -> Result<Visitor, Refusal> {
    let too_many = |reason| Refusal(CloseCode::Policy.into(), reason);
    let not_found = || Refusal(close_code::ROOM_CLOSED, "Room not found");

    if query.v != Some(PROTOCOL_VERSION) {
        return Err(Refusal(close_code::BAD_VERSION, "Unsupported protocol version"));
    }
    let session = query.token.as_deref().and_then(|token| {
        let mut sessions = state.sessions.lock().unwrap();
        let (player_id, name) = sessions.guest(token, Instant::now())?;
        Some((player_id, name, sessions.is_account(token)))
    });
    let (player_id, username, account) = session.ok_or(Refusal(close_code::BAD_SESSION, "Unknown session"))?;

    if !state.connect_limiter.lock().unwrap().allow(player_id, Instant::now()) {
        return Err(too_many("Connecting too often, try again later"));
    }
    let place = match state.client_ip(req) {
        Some(ip) => {
            Some(state.open_sockets.open(ip).ok_or_else(|| too_many("Too many connections from your network"))?)
        }
        None => None,
    };
    let room = state
        .room_by_code(req, code)
        .map_err(|_| too_many("Too many wrong invite codes, try again later"))?
        .ok_or_else(not_found)?;

    match room.preview(Some(player_id), query.key.clone()).await.ok_or_else(not_found)?.join {
        JoinStatus::Full => Err(Refusal(close_code::ROOM_FULL, "Room is full")),
        JoinStatus::NoHost => Err(Refusal(close_code::NO_HOST, "Nobody is in the room to let you in")),
        JoinStatus::Returning | JoinStatus::New | JoinStatus::Knock | JoinStatus::Spectator => {
            Ok(Visitor { player_id, username, account, room, place })
        }
    }
}

/// Accepts the WebSocket only to close it straight away. Browsers can't read the HTTP status
/// of a refused handshake, but they can read a close code.
fn refuse(
    req: &HttpRequest,
    body: web::Payload,
    Refusal(code, reason): Refusal,
) -> Result<HttpResponse, actix_web::Error> {
    log::info!("socket refused: {code} {reason}");
    let (response, session, _messages) = actix_ws::handle(req, body)?;
    actix_rt::spawn(close(session, code, reason));
    Ok(response)
}
