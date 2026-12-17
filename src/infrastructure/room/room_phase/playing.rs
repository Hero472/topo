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
use crate::infrastructure::room::result::{EndReason, GameResult, PlayerStats};
use crate::infrastructure::room::state::{LeaveReason, Room};
use crate::infrastructure::server_event::ServerEvent;
use crate::infrastructure::views::{GameView, TurnView, final_view, game_view};

use super::Phase;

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
    /// Cards each seat put on scales.
    played: [u32; 2],
    started_at: Instant,
}

impl PlayingState {
    pub fn turn(&self) -> TurnView {
        TurnView { seat: self.game.current_turn(), number: self.turn_number, ends_at: unix_ms(self.turn_deadline) }
    }

    /// The game as the player in `viewer`'s seat sees it, or a spectator for `None`.
    pub fn view(&self, viewer: Option<PlayerIdx>) -> GameView {
        game_view(&self.game, viewer, self.turn())
    }

    /// The result of the game, ending now.
    fn result(&self, winner: Option<PlayerIdx>, reason: EndReason) -> GameResult {
        let stats = |seat: usize| PlayerStats {
            cards_played: self.played[seat],
            cards_left: self.game.players().iter().find(|b| b.player_idx == PlayerIdx(seat)).map_or(0, |b| b.hand.len() + b.personal.len()),
        };
        GameResult {
            winner,
            reason,
            turns: self.turn_number,
            duration_ms: self.started_at.elapsed().as_millis() as u64,
            players: [stats(0), stats(1)],
            board: final_view(&self.game, self.turn()),
        }
    }

    /// Ends the game: counts it in the score, announces the result, and the room goes
    /// back to the lobby, where both players get ready again for a rematch.
    fn end(&self, room: &mut Room, winner: Option<PlayerIdx>, reason: EndReason) -> Phase {
        info!("Game in room {} ended: {:?} wins ({:?})", room.game_id, winner, reason);
        let result = self.result(winner, reason);
        match winner {
            Some(seat) => room.score.wins[seat.as_usize()] += 1,
            None => room.score.draws += 1,
        }
        for seat in room.seats.iter_mut().flatten() {
            seat.ready = false;
        }
        room.broadcast(&ServerEvent::GameOver { result: result.clone(), score: room.score });
        room.last_result = Some(result);
        Phase::Lobby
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
    game.start_game(); // The seed picks who starts the first game
    // After that, the players take turns starting.
    if let Some(last) = room.last_starter {
        game.set_first_turn(PlayerIdx(1 - last.as_usize()));
    }
    room.last_starter = Some(game.current_turn());
    room.last_result = None;

    for (i, seat) in room.seats.iter().enumerate() {
        if let Some(seat) = seat {
            game.assign_player(PlayerIdx(i), seat.player_id, seat.username.clone());
        }
    }

    let mut playing = PlayingState { game, turn_deadline: Instant::now(), turn_number: 0, missed: [0, 0], played: [0, 0], started_at: Instant::now() };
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
    if matches!(action, Action::OpenScale { .. } | Action::PlayHand { .. } | Action::PlayPersonal { .. } | Action::PlaySide { .. }) {
        playing.played[player_idx.as_usize()] += 1;
    }
    moves::announce(room, &playing.game, player_idx, &action, &result);

    if let MoveSuccess::GameWon { winner_idx } = result.success {
        return Ok(Some(playing.end(room, Some(winner_idx), EndReason::Cleared)));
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
        return Some(playing.end(room, Some(PlayerIdx(1 - idle.as_usize())), EndReason::MissedTurns));
    }
    playing.game.advance_turn();
    playing.next_turn(room, true);
    None
}

/// A player's seat was freed mid-game: the opponent wins.
pub fn on_leave(
    room: &mut Room,
    playing: &PlayingState,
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
            EndReason::OpponentLeft
        }
        LeaveReason::TimedOut => EndReason::OpponentGone,
    };

    Some(playing.end(room, Some(winner_idx), reason))
}
