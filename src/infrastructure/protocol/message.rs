use serde::{Deserialize, Serialize};

use crate::infrastructure::protocol::{error::ErrorCode, server_event::ServerEvent};

/// Clients must connect with `?v=` set to this. Bumped on every breaking protocol change,
/// so a stale frontend is told to reload instead of misreading messages.
pub const PROTOCOL_VERSION: u32 = 1;

/// WebSocket close codes that tell the client what to do next.
pub mod close_code {
    /// The player left the room: go back to the menu.
    pub const LEFT: u16 = 1000;
    /// The session token is missing or unknown: get a new session.
    pub const BAD_SESSION: u16 = 4001;
    /// The room doesn't exist or has closed: go back to the menu.
    pub const ROOM_CLOSED: u16 = 4002;
    /// The same player connected from another tab, which took over: don't reconnect.
    pub const REPLACED: u16 = 4003;
    /// The client speaks another protocol version: reload the page.
    pub const BAD_VERSION: u16 = 4004;
    /// No free seat and no room to watch.
    pub const ROOM_FULL: u16 = 4005;
    /// The host did not let this visitor in: don't reconnect.
    pub const TURNED_AWAY: u16 = 4006;
    /// A private room with nobody in it to let this visitor in: ask for the invite link.
    pub const NO_HOST: u16 = 4007;
}

/// Identifies a client request. Chosen by the client and echoed in its reply.
pub type ReqId = u64;

/// What the server sends on a socket: something happened, or the answer to a request.
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[allow(clippy::large_enum_variant)] // Nearly every message is an event; boxing them would cost more.
pub enum ServerMsg {
    Event {
        event: ServerEvent,
    },
    Reply(Reply),
    /// Not sent as a message: tells the socket to close with this code. Always the last one.
    #[serde(skip)]
    Close {
        code: u16,
        reason: &'static str,
    },
}

impl ServerMsg {
    pub fn event(event: ServerEvent) -> Self {
        Self::Event { event }
    }

    pub fn reply(req_id: Option<ReqId>, result: Result<(), ReplyError>) -> Self {
        Self::Reply(Reply { req_id, ok: result.is_ok(), error: result.err() })
    }
}

/// The one answer to each client message. It comes after every event the request caused.
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Reply {
    /// The request's `req_id`, or null if it had none.
    pub req_id: Option<ReqId>,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, ts(optional))]
    pub error: Option<ReplyError>,
}

#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReplyError {
    pub code: ErrorCode,
    pub message: String,
}

impl ReplyError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self { code, message: message.into() }
    }
}

/// A `ServerMsg` as written on the wire, numbered per socket from 1 so a client can spot gaps.
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[derive(Serialize)]
pub struct Envelope<'a> {
    pub seq: u64,
    #[serde(flatten)]
    pub msg: &'a ServerMsg,
}

/// A client message: `{ "req_id": 4, "type": "draw", ... }`. `req_id` is optional.
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[derive(Debug, Deserialize)]
pub struct ClientMsg<T> {
    #[serde(default)]
    #[cfg_attr(test, ts(optional))]
    pub req_id: Option<ReqId>,
    #[serde(flatten)]
    pub body: T,
}

/// Reads only the `req_id` of a message that failed to parse, to echo it in the error.
#[derive(Deserialize)]
pub struct ReqIdOnly {
    #[serde(default)]
    pub req_id: Option<ReqId>,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::core::game::actions::Action;
    use crate::infrastructure::room::command::{LobbyAction, Request};

    fn wire(seq: u64, msg: &ServerMsg) -> serde_json::Value {
        serde_json::to_value(Envelope { seq, msg }).unwrap()
    }

    #[test]
    fn an_event_is_wrapped_with_its_seq() {
        let msg = ServerMsg::event(ServerEvent::PlayerReady { seat: crate::core::player::PlayerIdx(1), ready: true });
        assert_eq!(
            wire(7, &msg),
            json!({ "seq": 7, "kind": "event", "event": { "type": "player_ready", "seat": 1, "ready": true } })
        );
    }

    fn parse(json: &str) -> Result<ClientMsg<Request>, serde_json::Error> {
        serde_json::from_str(json)
    }

    #[test]
    fn a_client_message_has_an_optional_req_id() {
        let msg = parse(r#"{ "req_id": 4, "type": "draw" }"#).unwrap();
        assert_eq!((msg.req_id, msg.body), (Some(4), Request::Game(Action::Draw)));

        let msg = parse(r#"{ "type": "player_ready" }"#).unwrap();
        assert_eq!((msg.req_id, msg.body), (None, Request::Lobby(LobbyAction::PlayerReady)));
    }

    #[test]
    fn the_req_id_of_a_bad_message_can_still_be_read() {
        let text = r#"{ "req_id": 6, "type": "fly" }"#;
        assert!(parse(text).is_err());
        assert_eq!(serde_json::from_str::<ReqIdOnly>(text).unwrap().req_id, Some(6));
    }

    #[test]
    fn a_successful_reply_has_no_error() {
        assert_eq!(
            wire(8, &ServerMsg::reply(Some(4), Ok(()))),
            json!({ "seq": 8, "kind": "reply", "req_id": 4, "ok": true })
        );
    }

    #[test]
    fn a_failed_reply_carries_code_and_message() {
        let msg = ServerMsg::reply(None, Err(ReplyError::new(ErrorCode::NotYourTurn, "It's not your turn")));
        assert_eq!(
            wire(9, &msg),
            json!({ "seq": 9, "kind": "reply", "req_id": null, "ok": false,
                    "error": { "code": "not_your_turn", "message": "It's not your turn" } })
        );
    }
}
