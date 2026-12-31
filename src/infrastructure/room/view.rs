//! The room as each player and spectator sees it.

use crate::core::player::PlayerIdx;
use crate::infrastructure::{
    clock::unix_ms,
    protocol::views::{PhaseView, RoomView, SeatRequestView, SeatView},
};

use super::{phase::Phase, room::Room};

impl Room {
    /// The room as the player in `viewer`'s seat sees it, or a spectator for `None`.
    pub fn view(&self, phase: &Phase, viewer: Option<PlayerIdx>) -> RoomView {
        let seats = self.seats.each_ref().map(|seat| {
            seat.as_ref().map(|s| SeatView {
                player_id: s.player_id,
                name: s.username.clone(),
                ready: s.ready,
                connected: s.conn.is_some() || s.bot.is_some(),
                grace_until: self.grace_deadlines.get(&s.player_id).map(|&deadline| unix_ms(deadline)),
                bot: s.bot,
            })
        });
        let phase = match phase {
            Phase::Lobby => PhaseView::Lobby,
            Phase::Countdown(countdown) => PhaseView::Countdown { starts_at: unix_ms(countdown.starts_at) },
            Phase::Playing(playing) => PhaseView::Playing { game: playing.view(viewer) },
        };
        RoomView {
            settings: self.settings.clone(),
            host: self.host(),
            seats,
            spectators: self.spectators.len(),
            // Only the seated player decides, so only they see who is asking.
            seat_requests: if viewer.is_some() { self.seat_request_views() } else { vec![] },
            invite_key: (viewer.is_some() && viewer == self.host()).then(|| self.invite_key.clone()),
            watchers: if viewer.is_some() && viewer == self.host() { self.watcher_views() } else { vec![] },
            last_result: self.last_result.clone(),
            score: self.score,
            chat: if self.settings.chat { self.chat.history_for(viewer.is_none()) } else { vec![] },
            phase,
        }
    }

    pub fn seat_request_views(&self) -> Vec<SeatRequestView> {
        self.seat_requests
            .iter()
            .filter_map(|&id| self.visitor(id).map(|w| SeatRequestView { player_id: id, name: w.name.clone() }))
            .collect()
    }

    /// Who is watching, for the host to remove someone.
    fn watcher_views(&self) -> Vec<SeatRequestView> {
        self.spectators.iter().map(|(&player_id, w)| SeatRequestView { player_id, name: w.name.clone() }).collect()
    }
}
