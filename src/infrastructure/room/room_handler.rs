use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::sync::{mpsc, oneshot};
use tokio::sync::mpsc::error::SendError;
use crate::core::game::state::Seconds;
use crate::core::game_id::GameId;
use crate::core::player::PlayerId;
use crate::infrastructure::room::seat::{ConnId, JoinStatus, OUTBOX};
use crate::infrastructure::room::room_command::{Request, RoomCommand};
use crate::infrastructure::{
    message::{ReqId, ServerMsg},
    room::room_actor::room_actor,
};

pub struct RoomHandle {
    /// Who created the room; rooms are limited per creator.
    pub creator: Option<PlayerId>,
    cmd_tx: mpsc::UnboundedSender<RoomCommand>,
    next_conn_id: AtomicU64,
}

impl RoomHandle {
    pub fn new_arc(
        game_id: GameId,
        turn_seconds: Seconds,
        allow_spectators: bool,
        creator: PlayerId,
        shutdown_tx: mpsc::UnboundedSender<GameId>,
    ) -> Arc<Self> {
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let actor_tx = cmd_tx.clone();
        let handle = Arc::new(Self { creator: Some(creator), cmd_tx: cmd_tx.clone(), next_conn_id: AtomicU64::new(0) });

        tokio::spawn(room_actor(game_id, turn_seconds, allow_spectators, cmd_rx, actor_tx, shutdown_tx));
        handle
    }

    #[cfg(test)]
    pub fn new_with_tx(cmd_tx: mpsc::UnboundedSender<RoomCommand>) -> Self {
        Self { creator: None, cmd_tx, next_conn_id: AtomicU64::new(0) }
    }

    pub fn subscribe_player(&self, player_id: PlayerId) -> (ConnId, mpsc::Receiver<ServerMsg>) {
        let (tx, rx) = mpsc::channel(OUTBOX);
        let conn_id = ConnId(self.next_conn_id.fetch_add(1, Ordering::Relaxed));
        let _ = self.cmd_tx.send(RoomCommand::SubscribePlayer { player_id, conn_id, sender: tx });
        (conn_id, rx)
    }

    pub fn unsubscribe_player(&self, player_id: PlayerId) -> Result<(), SendError<RoomCommand>> {
        self.cmd_tx.send(RoomCommand::UnsubscribePlayer { player_id })
    }

    pub async fn check_join(&self, player_id: PlayerId) -> JoinStatus {
        let (tx, rx) = oneshot::channel();
        let _ = self.cmd_tx.send(RoomCommand::CheckJoin { player_id, reply: tx });
        rx.await.unwrap_or(JoinStatus::New)
    }

    pub fn reconnect_player(&self, player_id: PlayerId) -> Result<(), SendError<RoomCommand>> {
        self.cmd_tx.send(RoomCommand::PlayerReconnected { player_id })
    }

    pub fn add_player(&self, player_id: PlayerId, username: String,) -> Result<(), SendError<RoomCommand>> {
        self.cmd_tx.send(RoomCommand::PlayerJoined { player_id, username })
    }

    pub fn network_disconnect(&self, player_id: PlayerId, conn_id: ConnId) -> Result<(), SendError<RoomCommand>> {
        self.cmd_tx.send(RoomCommand::NetworkDisconnect { player_id, conn_id })
    }

    /// Passes a client message to the room, which answers it on the player's socket.
    pub fn request(&self, player_id: PlayerId, req_id: Option<ReqId>, request: Request) -> Result<(), SendError<RoomCommand>> {
        self.cmd_tx.send(RoomCommand::Request { player_id, req_id, request })
    }
}

#[cfg(test)]
mod unit_tests {
    use crate::{
        core::{game::actions::Action, player::PlayerIdx},
        infrastructure::{room::room_command::LobbyAction, server_event::ServerEvent},
    };

    use super::*;
    use tokio::sync::mpsc;
    use uuid::Uuid;

    fn id(n: u8) -> PlayerId {
        PlayerId(Uuid::from_u128(n as u128))
    }

    #[tokio::test]
    async fn add_player_sends_player_joined_command() {
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        let handle = RoomHandle::new_with_tx(cmd_tx);

        handle.add_player(id(1), "Alice".to_string()).unwrap();

        match cmd_rx.recv().await.unwrap() {
            RoomCommand::PlayerJoined { player_id, username } => {
                assert_eq!(player_id, id(1));
                assert_eq!(username, "Alice");
            }
            other => panic!("Expected PlayerJoined, got {:?}", other),
        }
    }

    #[tokio::test]
    async fn request_sends_the_request_with_its_id() {
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        let handle = RoomHandle::new_with_tx(cmd_tx);

        handle.request(id(3), Some(7), Request::Game(Action::Draw)).unwrap();
        handle.request(id(3), None, Request::Lobby(LobbyAction::Leave)).unwrap();

        match cmd_rx.recv().await.unwrap() {
            RoomCommand::Request { player_id, req_id, request } => {
                assert_eq!((player_id, req_id, request), (id(3), Some(7), Request::Game(Action::Draw)));
            }
            other => panic!("Expected Request, got {:?}", other),
        }
        match cmd_rx.recv().await.unwrap() {
            RoomCommand::Request { req_id: None, request: Request::Lobby(LobbyAction::Leave), .. } => {}
            other => panic!("Expected a leave Request, got {:?}", other),
        }
    }

    #[tokio::test]
    async fn subscribe_player_sends_subscribe_command_and_returns_receiver() {
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        let handle = RoomHandle::new_with_tx(cmd_tx);

        let (_conn_id, _player_rx) = handle.subscribe_player(id(99));

        match cmd_rx.recv().await.unwrap() {
            RoomCommand::SubscribePlayer { player_id, sender, .. } => {
                assert_eq!(player_id, id(99));
                // Send a dummy event to verify the sender works
                let msg = ServerMsg::event(ServerEvent::PlayerJoined {
                    player_id: id(99),
                    player_idx: PlayerIdx(0),
                    username: "Joe".to_string(),
                });
                assert!(sender.try_send(msg).is_ok());
            }
            other => panic!("Expected SubscribePlayer, got {:?}", other),
        }
    }
}