//! Tasks that run for as long as the server does.

use std::sync::PoisonError;
use std::time::{Duration, Instant};

use actix_web::web;
use tokio::sync::mpsc;

use crate::app_state::AppState;
use crate::core::game_id::GameId;

use super::http::health::Health;

const PRUNE_EVERY: Duration = Duration::from_secs(10 * 60);
const STATUS_EVERY: Duration = Duration::from_secs(10 * 60);

/// Starts them all. `closed_rooms` gets the id of each room that shuts down.
pub fn spawn_all(state: &web::Data<AppState>, closed_rooms: mpsc::UnboundedReceiver<GameId>) {
    tokio::spawn(forget_closed_rooms(state.clone(), closed_rooms));
    tokio::spawn(prune_idle(state.clone()));
    tokio::spawn(log_status(state.clone()));
    if let Some(accounts) = state.accounts.clone() {
        tokio::spawn(async move { accounts.prepare().await });
    }
}

/// Takes rooms that shut down, and their invite codes, off the lists.
async fn forget_closed_rooms(state: web::Data<AppState>, mut closed_rooms: mpsc::UnboundedReceiver<GameId>) {
    while let Some(room_id) = closed_rooms.recv().await {
        // Even if a crash poisoned a lock: closed rooms must not pile up.
        state.rooms.lock().unwrap_or_else(PoisonError::into_inner).remove(&room_id);
        state.invite_codes.lock().unwrap_or_else(PoisonError::into_inner).remove_game(&room_id);
    }
}

/// Drops idle sessions, and the limits of callers not seen for a while.
async fn prune_idle(state: web::Data<AppState>) {
    let mut every = tokio::time::interval(PRUNE_EVERY);
    loop {
        every.tick().await;
        let now = Instant::now();
        state.sessions.lock().unwrap().prune(now);
        state.session_limiter.lock().unwrap().prune(now);
        state.code_limiter.lock().unwrap().prune(now);
        state.connect_limiter.lock().unwrap().prune(now);
    }
}

/// Logs how busy the server is.
async fn log_status(state: web::Data<AppState>) {
    let mut every = tokio::time::interval(STATUS_EVERY);
    every.tick().await; // The first one is immediate, and nothing has happened yet.
    loop {
        every.tick().await;
        if let Some(Health { uptime_seconds, rooms: public_rooms, connections, .. }) = Health::of(&state) {
            let rooms = state.rooms.lock().unwrap_or_else(PoisonError::into_inner).len();
            log::info!(
                "status rooms={rooms} public_rooms={public_rooms} connections={connections} uptime_seconds={uptime_seconds}"
            );
        }
    }
}
