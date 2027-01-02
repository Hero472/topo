use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

use crate::{
    core::{
        game::{actions::Action, state::state_types::Seed},
        player::PlayerId,
    },
    infrastructure::{
        protocol::message::{ReqId, ServerMsg},
        room::{bot::BotAnswer, chat::Reaction, listing::InvitePreview, seat::ConnId, settings::RoomSettings},
    },
};
use tokio::sync::oneshot;

#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum LobbyAction {
    PlayerReady,
    /// The same as `player_ready`, after a game.
    PlayAgain,
    /// Takes back a ready (or a rematch request). Stops the start countdown.
    NotReady,
    Leave,
    /// Send me the whole room again (a new `welcome`), e.g. after the client got confused.
    Resync,
    /// A spectator asks for the free seat.
    RequestSeat,
    /// A chat line. Players' lines reach everyone; spectators' lines reach only spectators.
    Chat {
        text: String,
    },
    /// A quick reaction, under the same rules as chat.
    React {
        reaction: Reaction,
    },
    /// The seated player lets a spectator take the free seat, or not.
    AnswerSeatRequest {
        player_id: PlayerId,
        accept: bool,
    },
    /// The host changes the settings, between games only. Both players must get ready again.
    UpdateSettings {
        settings: RoomSettings,
    },
    /// The host replaces the invite link; the old one stops working.
    NewInviteLink,
    /// The host sends someone away: a spectator, someone knocking, or the other player
    /// between games. They can't come back with the same session.
    Remove {
        player_id: PlayerId,
    },
}

/// Anything a client may ask of its room. Each one gets exactly one reply.
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(untagged)]
pub enum Request {
    Lobby(LobbyAction),
    Game(Action),
}

#[derive(Debug)]
pub enum RoomCommand {
    // ── Connection Lifecycle ──
    /// A WebSocket opened. The room seats the player, gives them back their seat,
    /// or lets them watch, and sends everything for them on `sender`.
    /// If the player already had a socket, the new one replaces it.
    Attach {
        player_id: PlayerId,
        username: String,
        /// Whether they play as their account, and not as a guest.
        account: bool,
        /// The invite link's key, if the player came by the link.
        key: Option<String>,
        conn_id: ConnId,
        sender: mpsc::Sender<ServerMsg>,
    },

    /// Player's WebSocket dropped unexpectedly (network loss, browser crash, etc.).
    /// Starts a grace period timer. Does NOT remove the player yet.
    /// Ignored if `conn_id` is not the player's current connection.
    NetworkDisconnect {
        player_id: PlayerId,
        conn_id: ConnId,
    },

    // ── Client requests ──
    /// A message from a player's socket: ready, play again, leave, or a game move.
    /// Leaving bypasses the grace period and removes the player immediately.
    Request {
        player_id: PlayerId,
        req_id: Option<ReqId>,
        request: Request,
    },

    /// The player changed their name. Ignored by rooms they are not in.
    Rename {
        player_id: PlayerId,
        name: String,
    },

    /// What the room looks like to someone holding its invite, and how they would join.
    Preview {
        player_id: Option<PlayerId>,
        key: Option<String>,
        reply: oneshot::Sender<InvitePreview>,
    },

    /// The bot's answer to the room's `ticket`: what it plays now and how long it thought, or
    /// `None` if it crashed.
    BotAction {
        ticket: u64,
        answer: Option<BotAnswer>,
    },

    // ── Game Lifecycle ──
    /// Fixes the seed of the next game (tests; later, game setup).
    SetSeed(Seed),
    Shutdown,
}
