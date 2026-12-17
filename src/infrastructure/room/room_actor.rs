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
    let mut room = Room::new(game_id.clone(), settings, creator, cmd_tx);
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

    *listed.lock().unwrap() = None;
    let _ = shutdown_tx.send(game_id);
    log::info!("Room actor shut down");
}

/// Sleeps until `deadline`, or forever if there is none.
async fn sleep_until_some(deadline: Option<Instant>) {
    match deadline {
        Some(deadline) => sleep_until(deadline).await,
        None => std::future::pending().await,
    }
}
