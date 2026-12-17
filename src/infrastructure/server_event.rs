use serde::Serialize;

use crate::{
    core::{
        game::{card::Card, state::Seconds},
        game_index::{ScaleIdx, StackIdx},
        player::{PlayerId, PlayerIdx},
    },
    infrastructure::{
        clock::UnixMs,
        views::{GameView, PersonalPileView, RoomView, You},
    },
};

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerEvent {
    // ── Room ──
    /// The first message on every socket: who you are and everything you may see.
    Welcome {
        protocol: u32,
        /// The server's clock, to compare every other time with.
        server_now: UnixMs,
        you: You,
        room: RoomView,
    },
    PlayerJoined { seat: PlayerIdx, name: String },
    PlayerLeft { seat: PlayerIdx },
    PlayerReady { seat: PlayerIdx },
    /// A seated player's socket dropped or came back.
    Connection {
        seat: PlayerIdx,
        connected: bool,
        /// When a disconnected player loses the seat.
        #[serde(skip_serializing_if = "Option::is_none")]
        grace_until: Option<UnixMs>,
    },
    /// Both players are ready; the game starts at `starts_at`.
    Countdown { starts_at: UnixMs },
    GameStarted { game: GameView },
    /// The whole game again, as this viewer sees it, after every turn.
    Sync { game: GameView },
    GameOver { winner: PlayerIdx, reason: String },
    RematchRequested { seat: PlayerIdx },

    // ── Game moves ──
    /// Private: the cards the player drew.
    HandRefill {
        player_id: PlayerId,
        player_idx: PlayerIdx,
        cards: Vec<Card>,
        turn_seconds_remaining: Seconds,
    },
    /// Public: the personal pile changed and its next card shows.
    PersonalPileUpdated {
        player_id: PlayerId,
        player_idx: PlayerIdx,
        personal_view: PersonalPileView,
    },
    /// Public: a card was placed onto a scale.
    CardPlayedOnScale {
        player_id: PlayerId,
        player_idx: PlayerIdx,
        card: Card,
        scale_idx: ScaleIdx,
        completed: bool,
        turn_seconds_remaining: Seconds,
    },
    /// Public: a card was placed onto a side stack.
    CardPlacedOnSide {
        player_id: PlayerId,
        player_idx: PlayerIdx,
        card: Card,
        stack_idx: StackIdx,
        turn_seconds_remaining: Seconds,
    },
    ScaleCompleted {
        scale_idx: ScaleIdx,
        by_player_id: PlayerId,
        by_player_idx: PlayerIdx,
    },
    /// To the opponent: the acting player's visible state changed.
    OpponentUpdate {
        player_id: PlayerId,
        player_idx: PlayerIdx,
        personal_count: usize,
        personal_top: Option<Card>,
        hand: Vec<Card>,
        side: [Vec<Card>; 4],
        turn_seconds_remaining: Seconds,
    },
    TurnEnded {
        next_player_id: PlayerId,
        next_player_idx: PlayerIdx,
        turn_seconds: Seconds,
        timed_out_player_id: Option<PlayerId>,
        timed_out_player_idx: Option<PlayerIdx>,
    },
}
