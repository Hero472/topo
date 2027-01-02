use log::{info, warn};
use rand::RngExt;
use std::time::{Duration, SystemTime};
use tokio::time::Instant;
use uuid::Uuid;

use crate::ai::ladder::BotChoice;
use crate::core::game::actions::{Action, MoveError, MoveSuccess};
use crate::core::game::record::GameRecord;
use crate::core::game::state::{GameState, Passed, Seconds, state_types::Seed};
use crate::core::player::{PlayerId, PlayerIdx};
use crate::infrastructure::clock::unix_ms;
use crate::infrastructure::protocol::error::ErrorCode;
use crate::infrastructure::protocol::message::ReplyError;
use crate::infrastructure::protocol::server_event::{ServerEvent, TurnEnd};
use crate::infrastructure::protocol::views::{GameView, TurnView, final_view, game_view};
use crate::infrastructure::room::bot::BotTurn;
use crate::infrastructure::room::connections::LeaveReason;
use crate::infrastructure::room::finished::{Contestant, FinishedGame};
use crate::infrastructure::room::moves;
use crate::infrastructure::room::result::{EndReason, GameResult, PlayerStats};
use crate::infrastructure::room::room::Room;
use crate::infrastructure::room::settings::Visibility;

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
    turn_started_at: Instant,
    /// Who plays, by seat: an account that logs out, or a guest who logs in, changes nothing.
    /// `None` if the game can't be saved.
    contestants: Option<[Contestant; 2]>,
    /// Whether the game moves ratings: two accounts in a public room, as the game started.
    rated: bool,
    /// Everything played so far, to save it. `None` if the deal is not one it knows.
    record: Option<GameRecord>,
    /// Where a bot is in its turn, in a room with a bot.
    pub bot: BotTurn,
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
            cards_left: self
                .game
                .players()
                .iter()
                .find(|b| b.player_idx == PlayerIdx(seat))
                .map_or(0, |b| b.hand.len() + b.personal.len()),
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

    /// Hands the game over to be saved.
    fn save(&self, room: &Room, result: &GameResult) {
        let (Some(players), Some(record)) = (&self.contestants, &self.record) else { return };
        room.finished.add(FinishedGame {
            id: Uuid::new_v4(),
            players: players.clone(),
            rated: self.rated,
            winner: result.winner,
            reason: result.reason,
            ended_at: SystemTime::now(),
            duration: Duration::from_millis(result.duration_ms),
            moves: record.to_bytes(),
        });
    }

    /// Ends the game: counts it in the score, announces the result, and the room goes
    /// back to the lobby, where both players get ready again for a rematch.
    fn end(&self, room: &mut Room, winner: Option<PlayerIdx>, reason: EndReason) -> Phase {
        let result = self.result(winner, reason);
        // With the seed, the same cards can be dealt again to look into a problem.
        info!(
            "room={} game ended winner={} reason={reason:?} turns={} seconds={} seed={}",
            room.game_id.short(),
            winner.map_or("none".into(), |seat| seat.as_usize().to_string()),
            result.turns,
            result.duration_ms / 1000,
            self.game.seed().as_u64(),
        );
        self.save(room, &result);
        let thought = self.bot.thought;
        if thought.moves > 0 {
            info!(
                "room={} bot thought moves={} average_us={} slowest_us={}",
                room.game_id.short(),
                thought.moves,
                thought.total_micros / u64::from(thought.moves),
                thought.slowest_micros,
            );
        }
        match winner {
            Some(seat) => room.score.wins[seat.as_usize()] += 1,
            None => room.score.draws += 1,
        }
        room.unready_people();
        room.broadcast(&ServerEvent::GameOver { result: result.clone(), score: room.score });
        // A bot wants the rematch at once.
        for (i, seat) in room.seats.iter().enumerate() {
            if seat.as_ref().is_some_and(|s| s.bot.is_some()) {
                room.broadcast(&ServerEvent::PlayerReady { seat: PlayerIdx(i), ready: true });
            }
        }
        room.last_result = Some(result);
        Phase::Lobby
    }

    fn start_turn(&mut self, turn_seconds: Seconds) {
        self.turn_started_at = Instant::now();
        self.turn_deadline = self.turn_started_at + Duration::from_secs(turn_seconds.0);
        self.turn_number += 1;
        self.bot.new_turn();
    }

    /// Starts the next turn, which `game` has already moved to, and announces it.
    fn next_turn(&mut self, room: &Room, ended_by: TurnEnd) {
        self.start_turn(room.settings.turn_seconds);
        let TurnView { seat, number, ends_at } = self.turn();
        room.broadcast(&ServerEvent::Turn { seat, number, ends_at, ended_by });
    }
}

/// Deals a new game for the two seated players and starts the first turn.
/// Used for the first game and for rematches.
pub fn start(room: &mut Room) -> PlayingState {
    let seed = room.seed.take().unwrap_or_else(|| Seed(rand::rng().random::<u64>()));

    let rules = room.settings.rules;
    let mut game = GameState::new(seed, rules.board_size, rules.hand_size); // The seed picks who starts the first game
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

    let contestants = room.contestant(PlayerIdx(0)).zip(room.contestant(PlayerIdx(1))).map(|(one, two)| [one, two]);
    // In a private room, two friends could trade wins.
    let rated = room.settings.visibility == Visibility::Public
        && matches!(contestants, Some([Contestant::Account(_), Contestant::Account(_)]));
    let mut playing = PlayingState {
        record: GameRecord::start(&game),
        contestants,
        rated,
        game,
        turn_deadline: Instant::now(),
        turn_number: 0,
        missed: [0, 0],
        played: [0, 0],
        started_at: Instant::now(),
        turn_started_at: Instant::now(),
        bot: BotTurn::default(),
    };
    playing.start_turn(room.settings.turn_seconds);
    info!(
        "room={} game started first_seat={} bot={}",
        room.game_id.short(),
        playing.game.current_turn().as_usize(),
        room.settings.bot.map_or("none", BotChoice::name),
    );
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

            info!("room={} player={player_id} move refused: {action:?} -> {move_err:?}", room.game_id.short());

            return Err(ReplyError::new(code, message));
        }
    };

    if let Some(record) = &mut playing.record {
        record.played(&action, &result, playing.turn_started_at.elapsed());
    }

    // Drawing is automatic, so only moving a card shows the player is there.
    if action != Action::Draw {
        playing.missed[player_idx.as_usize()] = 0;
    }
    if matches!(
        action,
        Action::OpenScale { .. } | Action::PlayHand { .. } | Action::PlayPersonal { .. } | Action::PlaySide { .. }
    ) {
        playing.played[player_idx.as_usize()] += 1;
    }
    moves::announce(room, &playing.game, player_idx, &action, &result);

    if let MoveSuccess::GameWon { winner_idx } = result.success {
        return Ok(Some(playing.end(room, Some(winner_idx), EndReason::Cleared)));
    }

    if result.success.turn_ended() {
        playing.next_turn(room, TurnEnd::Move);
    }

    Ok(pass_if_stuck(room, playing))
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
    if let Some(record) = &mut playing.record {
        record.timed_out(&playing.game, playing.turn_started_at.elapsed());
    }
    playing.game.advance_turn();
    playing.next_turn(room, TurnEnd::Timeout);
    pass_if_stuck(room, playing)
}

/// Announces it if the game skips a stuck player, which doesn't count as a missed turn,
/// or ends in a draw because neither can play.
fn pass_if_stuck(room: &mut Room, playing: &mut PlayingState) -> Option<Phase> {
    match playing.game.pass_if_stuck() {
        Passed::No => None,
        Passed::Skipped => {
            playing.next_turn(room, TurnEnd::Stuck);
            None
        }
        Passed::NoMovesLeft => Some(playing.end(room, None, EndReason::NoMovesLeft)),
    }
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
        warn!("room={} player={player_id} left but no opponent exists", room.game_id.short());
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

#[cfg(test)]
mod tests {
    use tokio::sync::mpsc;

    use super::*;
    use crate::core::game::{
        board::PlayerBoard,
        card::{Card, Suit},
        dealer::CardDealer,
        deck::DeckColor,
    };
    use crate::core::game_id::GameId;
    use crate::infrastructure::room::{finished::FinishedGames, settings::RoomSettings, thinkers::Thinkers};

    fn card(value: u8) -> Card {
        Card { suit: Suit::Hearts, value, deck: DeckColor::Red }
    }

    /// Seat 0 to play. Nothing left to draw, no scale open. Seat 0 has only a 5 on its
    /// personal pile, so it can do nothing; seat 1 holds `seat_1_hand`.
    fn stuck(seat_1_hand: Vec<Card>) -> (Room, PlayingState) {
        let (cmd_tx, _) = mpsc::unbounded_channel();
        let room = Room::new(
            GameId("test".into()),
            RoomSettings::default(),
            None,
            cmd_tx,
            Thinkers::default(),
            FinishedGames::queue().0,
        );
        let mut seat_0 = PlayerBoard::new(PlayerIdx(0), "Alice".into());
        seat_0.set_personal(vec![card(5)]);
        let mut seat_1 = PlayerBoard::new(PlayerIdx(1), "Bob".into());
        seat_1.hand = seat_1_hand;
        let mut dealer = CardDealer::new(Seed(0));
        dealer.draw_pile.cards.clear();
        let game = GameState::test_new(vec![seat_0, seat_1], PlayerIdx(0), dealer);
        let playing = PlayingState {
            game,
            turn_deadline: Instant::now(),
            turn_number: 1,
            missed: [0, 0],
            played: [0, 0],
            started_at: Instant::now(),
            turn_started_at: Instant::now(),
            contestants: None,
            rated: false,
            record: None,
            bot: BotTurn::default(),
        };
        (room, playing)
    }

    #[tokio::test]
    async fn a_stuck_player_is_skipped_without_it_counting_as_missed() {
        let (mut room, mut playing) = stuck(vec![card(7)]);
        assert!(pass_if_stuck(&mut room, &mut playing).is_none());
        assert_eq!((playing.game.current_turn(), playing.turn_number), (PlayerIdx(1), 2));
        assert_eq!(playing.missed, [0, 0]);
    }

    #[tokio::test]
    async fn when_neither_player_can_do_anything_it_is_a_draw() {
        let (mut room, mut playing) = stuck(vec![]);
        assert!(matches!(pass_if_stuck(&mut room, &mut playing), Some(Phase::Lobby)));
        let result = room.last_result.expect("a result");
        assert_eq!((result.winner, result.reason), (None, EndReason::NoMovesLeft));
        assert_eq!(room.score.draws, 1);
    }
}
