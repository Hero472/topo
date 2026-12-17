use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

use crate::{core::{game::{actions::Action, state::state_types::Seed}, player::PlayerId}, infrastructure::{message::{ReqId, ServerMsg}, room::seat::{ConnId, JoinStatus}}};
use tokio::sync::oneshot;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum LobbyAction {
    PlayerReady,
    PlayAgain,
    Leave
}

/// Anything a client may ask of its room. Each one gets exactly one reply.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(untagged)]
pub enum Request {
    Lobby(LobbyAction),
    Game(Action),
}


#[derive(Debug)]
pub enum RoomCommand {
    // ── Connection Lifecycle ──
    
    /// WebSocket opened. Register the sender so the actor can push events to this player.
    SubscribePlayer {
        player_id: PlayerId,
        conn_id: ConnId,
        sender: mpsc::Sender<ServerMsg>,
    },

    /// Pure cleanup: removes the subscription placeholder if a join fails.
    /// Does NOT trigger grace periods or game logic.
    UnsubscribePlayer { player_id: PlayerId },

    /// Player entered the room/lobby.
    PlayerJoined {
        player_id: PlayerId,
        username: String,
    },

    /// Player's WebSocket dropped unexpectedly (network loss, browser crash, etc.).
    /// Starts a grace period timer. Does NOT remove the player yet.
    /// Ignored if `conn_id` is not the player's current connection.
    NetworkDisconnect { player_id: PlayerId, conn_id: ConnId },

    /// Player's WebSocket reconnected before the grace period expired.
    /// Cancels the timer and marks them as connected.
    PlayerReconnected { player_id: PlayerId },


    // ── Client requests ──

    /// A message from a player's socket: ready, play again, leave, or a game move.
    /// Leaving bypasses the grace period and removes the player immediately.
    Request {
        player_id: PlayerId,
        req_id: Option<ReqId>,
        request: Request,
    },

    /// Ask whether a player is new, returning, or the room is full.
    CheckJoin {
        player_id: PlayerId,
        reply: oneshot::Sender<JoinStatus>,
    },

    // ── Game Lifecycle ──
    /// Fixes the seed of the next game (tests; later, game setup).
    SetSeed(Seed),
    Shutdown,
}