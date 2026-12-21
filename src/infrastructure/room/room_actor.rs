use tokio::sync::mpsc;
use tokio::time::{Instant, sleep_until};

use crate::core::game_id::GameId;
use crate::core::player::PlayerId;
use crate::infrastructure::room::listing::{SharedListing, listing};
use crate::infrastructure::room::room_command::RoomCommand;
use crate::infrastructure::room::room_phase::Phase;
use crate::infrastructure::room::settings::RoomSettings;
use crate::infrastructure::room::state::Room;

pub async fn room_actor(
    game_id: GameId,
    settings: RoomSettings,
    creator: Option<PlayerId>,
    listed: SharedListing,
    mut cmd_rx: mpsc::UnboundedReceiver<RoomCommand>,
    cmd_tx: mpsc::UnboundedSender<RoomCommand>,
    shutdown_tx: mpsc::UnboundedSender<GameId>,
) {
    let _guard = Unregister { game_id: game_id.clone(), listed: listed.clone(), shutdown_tx };
    let mut room = Room::new(game_id, settings, creator, cmd_tx);
    let mut phase = Phase::Lobby;

    loop {
        let deadline = room.next_deadline(&phase);
        tokio::select! {
            cmd = cmd_rx.recv() => match cmd {
                None | Some(RoomCommand::Shutdown) => break,
                Some(cmd) => room.handle(&mut phase, cmd),
            },
            _ = sleep_until_some(deadline) => room.on_deadline(&mut phase, Instant::now()),
        }
        *listed.lock().unwrap() = listing(&room, &phase);
    }
}

/// Takes the room off the public list and out of the registry when the actor ends,
/// even by a panic, so a crashed room never lingers as a room nobody can join.
struct Unregister {
    game_id: GameId,
    listed: SharedListing,
    shutdown_tx: mpsc::UnboundedSender<GameId>,
}

impl Drop for Unregister {
    fn drop(&mut self) {
        *self.listed.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
        let _ = self.shutdown_tx.send(self.game_id.clone());
        if std::thread::panicking() {
            log::error!("room={} crashed, its game is lost", self.game_id.short());
        } else {
            log::info!("room={} closed", self.game_id.short());
        }
    }
}

/// Sleeps until `deadline`, or forever if there is none.
async fn sleep_until_some(deadline: Option<Instant>) {
    match deadline {
        Some(deadline) => sleep_until(deadline).await,
        None => std::future::pending().await,
    }
}
