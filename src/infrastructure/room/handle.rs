use crate::core::game_id::GameId;
use crate::core::player::PlayerId;
use crate::infrastructure::clock::{UnixMs, now_ms};
use crate::infrastructure::room::command::{Request, RoomCommand};
use crate::infrastructure::room::finished::FinishedGames;
use crate::infrastructure::room::listing::InvitePreview;
use crate::infrastructure::room::listing::SharedListing;
use crate::infrastructure::room::room::Room;
use crate::infrastructure::room::seat::{ConnId, OUTBOX};
use crate::infrastructure::room::settings::RoomSettings;
use crate::infrastructure::room::thinkers::Thinkers;
use crate::infrastructure::{
    protocol::message::{ReqId, ServerMsg},
    room::actor::room_actor,
};
use std::net::IpAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::sync::mpsc::error::SendError;
use tokio::sync::{mpsc, oneshot};

pub struct RoomHandle {
    pub game_id: GameId,
    /// Who created the room; rooms are limited per creator.
    pub creator: Option<PlayerId>,
    /// The IP it was created from; rooms are limited per IP too.
    pub creator_ip: Option<IpAddr>,
    pub created_at: UnixMs,
    /// The room's entry in the public room list and whether it is public, kept up to date by the room.
    pub listed: SharedListing,
    cmd_tx: mpsc::UnboundedSender<RoomCommand>,
    next_conn_id: AtomicU64,
}

impl RoomHandle {
    pub fn new_arc(
        game_id: GameId,
        settings: RoomSettings,
        creator: PlayerId,
        creator_ip: Option<IpAddr>,
        thinkers: Thinkers,
        finished: FinishedGames,
        shutdown_tx: mpsc::UnboundedSender<GameId>,
    ) -> Arc<Self> {
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let room = Room::new(game_id.clone(), settings, Some(creator), cmd_tx.clone(), thinkers, finished);
        let listed = SharedListing::default();
        let handle = Arc::new(Self {
            game_id,
            creator: Some(creator),
            creator_ip,
            created_at: now_ms(),
            listed: listed.clone(),
            cmd_tx,
            next_conn_id: AtomicU64::new(0),
        });

        tokio::spawn(room_actor(room, listed, cmd_rx, shutdown_tx));
        handle
    }

    #[cfg(test)]
    pub fn new_with_tx(cmd_tx: mpsc::UnboundedSender<RoomCommand>) -> Self {
        Self {
            game_id: GameId("test".into()),
            creator: None,
            creator_ip: None,
            created_at: 0,
            listed: SharedListing::default(),
            cmd_tx,
            next_conn_id: AtomicU64::new(0),
        }
    }

    /// Connects a socket to the room, which seats, reconnects or lets the player watch.
    /// The room's messages for this socket arrive on the returned receiver.
    pub fn attach(
        &self,
        player_id: PlayerId,
        username: String,
        account: bool,
        key: Option<String>,
    ) -> (ConnId, mpsc::Receiver<ServerMsg>) {
        let (sender, rx) = mpsc::channel(OUTBOX);
        let conn_id = ConnId(self.next_conn_id.fetch_add(1, Ordering::Relaxed));
        let _ = self.cmd_tx.send(RoomCommand::Attach { player_id, username, account, key, conn_id, sender });
        (conn_id, rx)
    }

    /// The room as `player_id` (or anyone, if `None`) would find it; `None` if it has closed.
    pub async fn preview(&self, player_id: Option<PlayerId>, key: Option<String>) -> Option<InvitePreview> {
        let (reply, rx) = oneshot::channel();
        self.cmd_tx.send(RoomCommand::Preview { player_id, key, reply }).ok()?;
        rx.await.ok()
    }

    /// Tells the room a player changed their name.
    pub fn rename(&self, player_id: PlayerId, name: String) {
        let _ = self.cmd_tx.send(RoomCommand::Rename { player_id, name });
    }

    pub fn network_disconnect(&self, player_id: PlayerId, conn_id: ConnId) -> Result<(), SendError<RoomCommand>> {
        self.cmd_tx.send(RoomCommand::NetworkDisconnect { player_id, conn_id })
    }

    /// Passes a client message to the room, which answers it on the player's socket.
    pub fn request(
        &self,
        player_id: PlayerId,
        req_id: Option<ReqId>,
        request: Request,
    ) -> Result<(), SendError<RoomCommand>> {
        self.cmd_tx.send(RoomCommand::Request { player_id, req_id, request })
    }
}

#[cfg(test)]
mod unit_tests {
    use crate::{
        core::{game::actions::Action, player::PlayerIdx},
        infrastructure::{protocol::server_event::ServerEvent, room::command::LobbyAction},
    };

    use super::*;
    use tokio::sync::mpsc;
    use uuid::Uuid;

    fn id(n: u8) -> PlayerId {
        PlayerId(Uuid::from_u128(n as u128))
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
    async fn attach_sends_the_socket_to_the_room() {
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        let handle = RoomHandle::new_with_tx(cmd_tx);

        let (first, _rx) = handle.attach(id(99), "Joe".into(), false, None);
        let (second, _rx) = handle.attach(id(99), "Joe".into(), false, None);
        assert_ne!(first, second, "every socket gets its own id");

        match cmd_rx.recv().await.unwrap() {
            RoomCommand::Attach { player_id, username, sender, .. } => {
                assert_eq!((player_id, username.as_str()), (id(99), "Joe"));
                // Send a dummy event to verify the sender works
                let msg = ServerMsg::event(ServerEvent::PlayerJoined { seat: PlayerIdx(0), name: "Joe".into() });
                assert!(sender.try_send(msg).is_ok());
            }
            other => panic!("Expected Attach, got {:?}", other),
        }
    }
}
