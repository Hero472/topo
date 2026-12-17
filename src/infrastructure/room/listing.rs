//! What the public room list shows. Each room writes its own entry after every change,
//! so the list is read without asking any room actor.

use std::sync::{Arc, Mutex};

use serde::Serialize;

use crate::infrastructure::clock::UnixMs;

use crate::core::player::PlayerId;

use super::{room_phase::Phase, seat::JoinStatus, settings::{RoomSettings, Visibility}, state::Room};

/// A room's entry, or `None` while it is not open to strangers.
pub type SharedListing = Arc<Mutex<Option<Listed>>>;

/// A public room in the lobby with one player online, waiting for an opponent.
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

/// What `GET /api/games/{invite_code}` shows before joining.
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct InvitePreview {
    /// `None` while nobody is seated.
    pub host_name: Option<String>,
    pub host_online: bool,
    pub seats_free: u8,
    /// How the caller would join if they connected now.
    pub join: JoinStatus,
    pub settings: RoomSettings,
}

pub fn preview(room: &Room, phase: &Phase, player_id: Option<PlayerId>, key: Option<&str>) -> InvitePreview {
    let host = room.host().and_then(|idx| room.seats[idx.0].as_ref());
    InvitePreview {
        host_name: host.map(|seat| seat.username.clone()),
        host_online: host.is_some_and(|seat| seat.conn.is_some()),
        seats_free: 2 - room.seated_count() as u8,
        join: room.join_status(phase, player_id, key),
        settings: room.settings.clone(),
    }
}

/// The room's entry right now.
pub fn listing(room: &Room, phase: &Phase) -> Option<Listed> {
    let open = room.settings.visibility == Visibility::Public && matches!(phase, Phase::Lobby) && room.seated_count() == 1;
    if !open {
        return None;
    }
    let host = room.seats.iter().flatten().next()?;
    // A host who closed the tab keeps the seat for a while, but nobody should be sent to wait for them.
    host.conn.as_ref()?;
    Some(Listed { host_name: host.username.clone(), settings: room.settings.clone() })
}
