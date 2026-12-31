//! What happens in a room without a command: turns, countdowns and lost seats running out.
//!
//! Nothing is scheduled with spawned tasks: the actor loop sleeps until `next_deadline`
//! and then calls `on_deadline`, so a timeout can never arrive late or for an old turn.

use std::time::Duration;

use tokio::time::Instant;

use crate::core::player::PlayerId;

use super::{
    bot,
    connections::LeaveReason,
    phase::{Phase, lobby, playing},
    room::Room,
};

/// How long a room may sit in the lobby: a host nobody joins, two players who never get ready,
/// or a finished game nobody plays again.
/// Counted again from each time someone takes a seat, so a newcomer always gets the full time.
const LOBBY_TTL: Duration = Duration::from_secs(30 * 60);
/// How long a new room waits for its first player. Whoever opens a room connects at once,
/// so one that stays empty is abandoned.
pub(super) const EMPTY_TTL: Duration = Duration::from_secs(5 * 60);

impl Room {
    /// The earliest moment something has to happen without a command.
    pub fn next_deadline(&self, phase: &Phase) -> Option<Instant> {
        let phase_deadline = match phase {
            Phase::Countdown(countdown) => Some(countdown.starts_at),
            Phase::Playing(playing) => Some(playing.turn_deadline),
            Phase::Lobby => None,
        };
        let bot_due = match phase {
            Phase::Playing(playing) => playing.bot.due,
            _ => None,
        };
        self.grace_deadlines.values().copied().chain(phase_deadline).chain(bot_due).chain(self.expires_at).min()
    }

    /// Handles every deadline that has passed by `now`.
    pub fn on_deadline(&mut self, phase: &mut Phase, now: Instant) {
        if self.expires_at.is_some_and(|expiry| expiry <= now) {
            self.expires_at = None;
            self.shutdown("Room expired");
            return;
        }

        let expired: Vec<PlayerId> = self
            .grace_deadlines
            .iter()
            .filter(|(_, deadline)| **deadline <= now)
            .map(|(&player_id, _)| player_id)
            .collect();
        for player_id in expired {
            if let Some(next) = self.grace_expired(phase, player_id) {
                self.enter(phase, next);
            }
        }

        let next = match phase {
            Phase::Countdown(countdown) if countdown.starts_at <= now => lobby::start(self),
            Phase::Playing(playing) if playing.turn_deadline <= now => playing::timeout(self, playing),
            Phase::Playing(playing) if playing.bot.due.is_some_and(|due| due <= now) => {
                bot::think(self, playing);
                None
            }
            _ => None,
        };
        if let Some(next) = next {
            self.enter(phase, next);
        }
        self.bot_step(phase);
    }

    /// Lets a bot whose turn has begun draw and plan its first action.
    pub(super) fn bot_step(&mut self, phase: &mut Phase) {
        if let Some(next) = bot::step(self, phase) {
            self.enter(phase, next);
        }
    }

    /// Moves to the next phase and sets when the room expires in it.
    pub(super) fn enter(&mut self, phase: &mut Phase, next: Phase) {
        self.expires_at = match next {
            Phase::Lobby => Some(Instant::now() + LOBBY_TTL),
            Phase::Countdown(_) | Phase::Playing(_) => None,
        };
        *phase = next;
    }

    /// Someone took a seat: in the lobby, the room's time starts over.
    pub(super) fn restart_lobby_timer(&mut self, phase: &Phase) {
        if matches!(phase, Phase::Lobby) {
            self.expires_at = Some(Instant::now() + LOBBY_TTL);
        }
    }

    pub(super) fn start_grace(&mut self, player_id: PlayerId, seconds: u64) -> Instant {
        let deadline = Instant::now() + Duration::from_secs(seconds);
        self.grace_deadlines.insert(player_id, deadline);
        deadline
    }

    pub(super) fn cancel_grace(&mut self, player_id: PlayerId) {
        self.grace_deadlines.remove(&player_id);
    }

    /// A disconnected player's grace period ran out: they lose their seat.
    fn grace_expired(&mut self, phase: &mut Phase, player_id: PlayerId) -> Option<Phase> {
        self.grace_deadlines.remove(&player_id);
        match self.seat(player_id) {
            Some(seat) if seat.conn.is_none() => self.leave(phase, player_id, LeaveReason::TimedOut),
            _ => None, // Reconnected in time, or already gone
        }
    }
}
