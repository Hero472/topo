//! What the public room list shows. Each room writes its own entry after every change,
//! so the list is read without asking any room actor.

use std::sync::{Arc, Mutex};

use serde::Serialize;

use crate::infrastructure::clock::UnixMs;

use super::{room_phase::Phase, settings::{RoomSettings, Visibility}, state::Room};

/// A room's entry, or `None` while it is not open to strangers.
pub type SharedListing = Arc<Mutex<Option<Listed>>>;

/// A public room in the lobby with one player waiting for an opponent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    pub host_name: String,
    pub settings: RoomSettings,
}

/// One row of `GET /api/rooms`.
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct PublicRoom {
    /// Join with `WS /ws/{invite_code}`.
    pub invite_code: String,
    pub host_name: String,
    pub settings: RoomSettings,
    pub created_at: UnixMs,
}

/// The room's entry right now.
pub fn listing(room: &Room, phase: &Phase) -> Option<Listed> {
    let open = room.settings.visibility == Visibility::Public && matches!(phase, Phase::Lobby) && room.seated_count() == 1;
    if !open {
        return None;
    }
    let host = room.seats.iter().flatten().next()?;
    Some(Listed { host_name: host.username.clone(), settings: room.settings.clone() })
}
