use log::{info, warn};
use rand::RngExt;
use std::time::Duration;
use tokio::time::Instant;

use crate::core::game::actions::{Action, MoveError, MoveSuccess};
use crate::core::game::state::{GameState, Seconds, state_types::Seed};
use crate::core::player::{PlayerId, PlayerIdx};
use crate::infrastructure::clock::unix_ms;
use crate::infrastructure::error::ErrorCode;
use crate::infrastructure::message::ReplyError;
use crate::infrastructure::room::moves;
use crate::infrastructure::room::state::{LeaveReason, Room};
use crate::infrastructure::server_event::ServerEvent;
use crate::infrastructure::views::{GameView, TurnView, game_view};

use super::{OverState, Phase};

/// Turns in a row a player may let run out before losing: a game left open in two
/// forgotten tabs must end, or its room would never close.
const MAX_MISSED_TURNS: u8 = 3;

pub struct PlayingState {
    pub game: GameState,
    /// When the current turn times out. Only a new turn moves it; moves, disconnects
    /// and reconnects never pause or restart the clock.
    pub turn_deadline: Instant,
    /// The current turn, counted from 1.
    pub turn_number: u32,
    /// Turns in a row each seat let time out. A move resets it.
    missed: [u8; 2],
}

impl PlayingState {
    pub fn turn(&self) -> TurnView {
        TurnView { seat: self.game.current_turn(), number: self.turn_number, ends_at: unix_ms(self.turn_deadline) }
    }

    /// The game as the player in `viewer`'s seat sees it, or a spectator for `None`.
    pub fn view(&self, viewer: Option<PlayerIdx>) -> GameView {
        game_view(&self.game, viewer, self.turn())
    }

    fn start_turn(&mut self, turn_seconds: Seconds) {
        self.turn_deadline = Instant::now() + Duration::from_secs(turn_seconds.0);
        self.turn_number += 1;
    }

    /// Starts the next turn, which `game` has already moved to, and announces it.
    fn next_turn(&mut self, room: &Room, timed_out: bool) {
        self.start_turn(room.settings.turn_seconds);
        let TurnView { seat, number, ends_at } = self.turn();
        room.broadcast(&ServerEvent::Turn { seat, number, ends_at, timed_out });
    }
}

/// Deals a new game for the two seated players and starts the first turn.
/// Used for the first game and for rematches.
pub fn start(room: &mut Room) -> PlayingState {
    let seed = room.seed.take().unwrap_or_else(|| Seed(rand::rng().random::<u64>()));

    let rules = room.settings.rules;
    let mut game = GameState::new(room.game_id.clone(), seed, rules.board_size, rules.hand_size, room.settings.turn_seconds);
    game.start_game(); // Starter idx can be either 0 or 1

    for (i, seat) in room.seats.iter().enumerate() {
        if let Some(seat) = seat {
            game.assign_player(PlayerIdx(i), seat.player_id, seat.username.clone());
        }
    }

    let mut playing = PlayingState { game, turn_deadline: Instant::now(), turn_number: 0, missed: [0, 0] };
    playing.start_turn(room.settings.turn_seconds);
    room.send_views(|seat| ServerEvent::GameStarted { game: playing.view(seat) });

    playing
}

pub fn action(
    room: &mut Room,
    playing: &mut PlayingState,
    player_id: PlayerId,
    action: Action,
) -> Result<Option<Phase>, ReplyError> {
    let Some(player_idx) = room.seat_idx(player_id) else {
        return Err(ReplyError::new(ErrorCode::NotAPlayer, "Spectators can't play"));
    };
    if player_idx != playing.game.current_turn() {
        return Err(ReplyError::new(ErrorCode::NotYourTurn, "It's not your turn"));
    }

    let result = match playing.game.apply_move(player_idx, action.clone()) {
        Ok(result) => result,
        Err(move_err) => {
            let code = match move_err {
                MoveError::DoesNotFit { .. } => ErrorCode::InvalidMove,
                MoveError::NotAllowed => ErrorCode::InvalidMove,
                MoveError::InvalidIndex { .. } => ErrorCode::CardNotFound,
                MoveError::NotYourTurn => ErrorCode::NotYourTurn,
            };

            let message = match &move_err {
                MoveError::DoesNotFit { .. } => "This card doesn't fit there".into(),
                MoveError::NotAllowed => "You can't do that right now".into(),
                MoveError::InvalidIndex { kind, .. } => format!("Invalid {}", kind),
                MoveError::NotYourTurn => "It's not your turn".into(),
            };

            warn!(
                "Invalid move by player {:?} ({:?}): {:?} -> {:?}",
                player_id, player_idx, action, move_err
            );

            return Err(ReplyError::new(code, message));
        }
    };

    playing.missed[player_idx.as_usize()] = 0;
    moves::announce(room, &playing.game, player_idx, &action, &result);

    if let MoveSuccess::GameWon { winner_idx } = result.success {
        info!("Game won by seat {:?} in room {}", winner_idx, room.game_id);
        return Ok(Some(Phase::Over(OverState::new(room, winner_idx, "All cards cleared".into()))));
    }

    if result.success.turn_ended() {
        playing.next_turn(room, false);
    }

    Ok(None)
}

/// The current turn's deadline passed: the turn goes to the other player, unless this
/// was the player's `MAX_MISSED_TURNS`th in a row, which loses the game.
pub fn timeout(room: &mut Room, playing: &mut PlayingState) -> Option<Phase> {
    let idle = playing.game.current_turn();
    let missed = &mut playing.missed[idle.as_usize()];
    *missed += 1;
    if *missed >= MAX_MISSED_TURNS {
        info!("Seat {:?} missed {} turns in a row in room {}", idle, MAX_MISSED_TURNS, room.game_id);
        let reason = format!("Opponent missed {MAX_MISSED_TURNS} turns in a row");
        return Some(Phase::Over(OverState::new(room, PlayerIdx(1 - idle.as_usize()), reason)));
    }
    playing.game.advance_turn();
    playing.next_turn(room, true);
    None
}

/// A player's seat was freed mid-game: the opponent wins.
pub fn on_leave(
    room: &mut Room,
    player_id: PlayerId,
    leaving_idx: PlayerIdx,
    reason: LeaveReason,
) -> Option<Phase> {
    let winner_idx = PlayerIdx(1 - leaving_idx.as_usize());
    if room.player_at(winner_idx).is_none() {
        warn!("Player {:?} left but no opponent exists", player_id);
        return None;
    }

    let reason = match reason {
        LeaveReason::Left => {
            room.broadcast(&ServerEvent::PlayerLeft { seat: leaving_idx });
            "Opponent left the game"
        }
        LeaveReason::TimedOut => "Opponent did not reconnect in time",
    };

    Some(Phase::Over(OverState::new(room, winner_idx, reason.into())))
}
