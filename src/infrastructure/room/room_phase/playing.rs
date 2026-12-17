use log::{info, warn};
use rand::RngExt;
use std::time::Duration;
use tokio::time::Instant;

use crate::core::game::actions::move_result::MoveResult;
use crate::core::game::actions::{Action, MoveError, MoveSuccess};
use crate::core::game::state::{GameState, Seconds, state_types::Seed};
use crate::core::player::{PlayerId, PlayerIdx};
use crate::infrastructure::error::{ErrorCode, ErrorDetails};
use crate::infrastructure::room::state::{LeaveReason, Room};
use crate::infrastructure::room::utils::{process_action, send_full_state};
use crate::infrastructure::server_event::ServerEvent;

use super::{OverState, Phase};

const BOARD_SIZE: usize = 13;
const HAND_SIZE: usize = 5;

pub struct PlayingState {
    pub game: GameState,
    /// When the current turn times out. Only a new turn moves it; moves, disconnects
    /// and reconnects never pause or restart the clock.
    pub turn_deadline: Instant,
}

impl PlayingState {
    /// Whole seconds left in the current turn, rounded up.
    pub fn turn_seconds_remaining(&self) -> Seconds {
        let left = self.turn_deadline.saturating_duration_since(Instant::now());
        Seconds((left.as_millis() as u64).div_ceil(1000))
    }

    fn start_turn(&mut self, turn_seconds: Seconds) {
        self.turn_deadline = Instant::now() + Duration::from_secs(turn_seconds.0);
    }
}

/// Deals a new game for the two seated players and starts the first turn.
/// Used for the first game and for rematches.
pub fn start(room: &mut Room) -> PlayingState {
    let seed = room.seed.take().unwrap_or_else(|| Seed(rand::rng().random::<u64>()));

    let mut game = GameState::new(room.game_id.clone(), seed, BOARD_SIZE, HAND_SIZE, room.turn_seconds);
    game.start_game(); // Starter idx can be either 0 or 1

    for (i, seat) in room.seats.iter().enumerate() {
        if let Some(seat) = seat {
            game.assign_player(PlayerIdx(i), seat.player_id, seat.username.clone());
        }
    }

    let starter_idx = game.current_turn();
    let starter_id = room.player_at(starter_idx).expect("Starter not found in seats");

    let mut playing = PlayingState { game, turn_deadline: Instant::now() };
    playing.start_turn(room.turn_seconds);

    send_full_state(room, &playing);
    room.broadcast(&ServerEvent::GameStarted {
        current_player_id: starter_id,
        current_player_idx: starter_idx,
        turn_seconds: room.turn_seconds,
    });

    playing
}

pub fn action(room: &mut Room, playing: &mut PlayingState, player_id: PlayerId, action: Action) -> Option<Phase> {
    let Some(player_idx) = room.seat_idx(player_id) else {
        warn!("Player {:?} without a seat sent an action", player_id);
        room.send_to(
            player_id,
            ServerEvent::Error {
                code: ErrorCode::NotAPlayer,
                message: Some("Spectators can't play".into()),
                details: None,
            },
        );
        return None;
    };

    if player_idx != playing.game.current_turn() {
        room.send_to(
            player_id,
            ServerEvent::Error {
                code: ErrorCode::NotYourTurn,
                message: Some("It's not your turn".into()),
                details: Some(ErrorDetails {
                    player_id: Some(player_id),
                    action: Some(format!("{:?}", action)),
                    card_id: None,
                }),
            },
        );
        return None;
    }

    let MoveResult {
        success,
        drawn_cards,
        discarded_cards: _,
    } = match playing.game.apply_move(player_idx, action.clone()) {
        Ok(result) => result,
        Err(move_err) => {
            let code = match move_err {
                MoveError::DoesNotFit { .. } => ErrorCode::InvalidMove,
                MoveError::NotAllowed => ErrorCode::InvalidMove,
                MoveError::InvalidIndex { .. } => ErrorCode::CardNotFound,
                MoveError::NotYourTurn => ErrorCode::NotYourTurn,
            };

            let action_card_id = match &move_err {
                MoveError::DoesNotFit { card_id } => card_id.clone(),
                MoveError::InvalidIndex { card_id, .. } => card_id.clone(),
                _ => None,
            };

            let error_message = match &move_err {
                MoveError::DoesNotFit { .. } => Some("This card doesn't fit there".into()),
                MoveError::NotAllowed => Some("You can't do that right now".into()),
                MoveError::InvalidIndex { kind, .. } => Some(format!("Invalid {}", kind)),
                MoveError::NotYourTurn => Some("It's not your turn!".into()),
            };

            warn!(
                "Invalid move by player {:?} ({:?}): {:?} -> {:?}",
                player_id, player_idx, action, move_err
            );

            room.send_to(
                player_id,
                ServerEvent::Error {
                    code,
                    message: error_message,
                    details: Some(ErrorDetails {
                        player_id: Some(player_id),
                        action: Some(format!("{:?}", action)),
                        card_id: action_card_id,
                    }),
                },
            );
            return None;
        }
    };

    if let Some(drawn) = drawn_cards {
        room.send_to(
            player_id,
            ServerEvent::HandRefill {
                player_id,
                player_idx,
                cards: drawn,
                turn_seconds_remaining: playing.turn_seconds_remaining(),
            },
        );
    }

    process_action(
        room,
        &playing.game,
        &action,
        &success,
        player_id,
        playing.turn_seconds_remaining(),
    );

    if let MoveSuccess::GameWon { winner_idx } = success {
        let winner_id = room.player_at(winner_idx).expect("Winner not found in seats");
        info!("Game won by player {:?} ({:?}) in room {}", winner_id, winner_idx, room.game_id);
        return Some(Phase::Over(OverState::new(room, winner_id, winner_idx, "All cards cleared".into())));
    }

    if success.turn_ended() {
        let next_idx = playing.game.current_turn();
        let next_id = room.player_at(next_idx).expect("Next player not found in seats");

        info!("Turn ended. Next player: {:?} ({:?})", next_id, next_idx);

        playing.start_turn(room.turn_seconds);

        room.broadcast(&ServerEvent::TurnEnded {
            next_player_id: next_id,
            next_player_idx: next_idx,
            turn_seconds: room.turn_seconds,
            timed_out_player_id: None,
            timed_out_player_idx: None,
        });
        send_full_state(room, playing);
    }

    None
}

/// The current turn's deadline passed: the turn goes to the other player.
pub fn timeout(room: &mut Room, playing: &mut PlayingState) -> Option<Phase> {
    let timed_out_idx = playing.game.current_turn();
    let Some(player_id) = room.player_at(timed_out_idx) else {
        warn!("Turn timed out for empty seat {:?}", timed_out_idx);
        return None;
    };

    let next_idx = playing.game.advance_turn();
    let next_id = room.player_at(next_idx).expect("Next player not found in seats");
    playing.start_turn(room.turn_seconds);

    room.broadcast(&ServerEvent::TurnEnded {
        next_player_id: next_id,
        next_player_idx: next_idx,
        turn_seconds: room.turn_seconds,
        timed_out_player_id: Some(player_id),
        timed_out_player_idx: Some(timed_out_idx),
    });

    send_full_state(room, playing);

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
    let Some(winner_id) = room.player_at(winner_idx) else {
        warn!("Player {:?} left but no opponent exists", player_id);
        return None;
    };

    let reason = match reason {
        LeaveReason::Left => {
            room.broadcast(&ServerEvent::PlayerLeft { player_id, player_idx: leaving_idx });
            "Opponent left the game"
        }
        LeaveReason::TimedOut => "Opponent did not reconnect in time",
    };

    Some(Phase::Over(OverState::new(room, winner_id, winner_idx, reason.into())))
}
