use serde::Serialize;

use crate::{
    core::{
        game_index::ScaleIdx,
        player::{PlayerId, PlayerIdx},
    },
    infrastructure::{
        clock::UnixMs,
        protocol::views::{CardView, ChatLine, DealerView, GameView, PersonalPileView, RoomView, You, Zone},
        room::{
            chat::Reaction,
            result::{GameResult, Score},
            settings::RoomSettings,
        },
    },
};

#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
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
        room: Box<RoomView>,
    },
    PlayerJoined {
        seat: PlayerIdx,
        name: String,
    },
    PlayerLeft {
        seat: PlayerIdx,
    },
    /// A player got ready (or asked for a rematch), or took it back.
    PlayerReady {
        seat: PlayerIdx,
        ready: bool,
    },
    /// A player or spectator changed their name. `seat` is null for a spectator.
    PlayerRenamed {
        player_id: PlayerId,
        seat: Option<PlayerIdx>,
        name: String,
    },
    /// A seated player's socket dropped or came back.
    Connection {
        seat: PlayerIdx,
        connected: bool,
        /// When a disconnected player loses the seat.
        #[serde(skip_serializing_if = "Option::is_none")]
        #[cfg_attr(test, ts(optional))]
        grace_until: Option<UnixMs>,
    },
    /// Both players are ready; the game starts at `starts_at`.
    Countdown {
        starts_at: UnixMs,
    },
    GameStarted {
        game: GameView,
    },
    /// The game ended; the room is back in the lobby. `score` counts this game too.
    GameOver {
        result: GameResult,
        score: Score,
    },
    /// The host changed the settings. Every ready flag and rematch request is cleared.
    SettingsChanged {
        settings: RoomSettings,
    },
    /// To the seated player: a spectator asks for the free seat.
    SeatRequested {
        player_id: PlayerId,
        name: String,
    },
    /// To the spectator who asked: the seated player said no.
    SeatRequestDeclined,
    /// The first message to a visitor with only the code: the host was asked to let them in.
    /// Next comes a `welcome` as a player, or the socket closes.
    Knocking,
    /// To the host: the invite link's new key. The old link no longer works.
    InviteLink {
        key: String,
    },
    /// A chat line. Spectators' lines reach only spectators.
    Chat(ChatLine),
    /// A quick reaction, under the same rules as chat.
    Reaction {
        seat: Option<PlayerIdx>,
        name: String,
        reaction: Reaction,
    },

    // ── Game ──
    /// One card moved. A card dealt into a hand is face up only for that hand's owner.
    CardMoved {
        from: Zone,
        to: Zone,
        card: CardView,
    },
    /// The scale took its last card and was cleared to the discard pile.
    ScaleCompleted {
        scale: ScaleIdx,
    },
    /// A personal pile lost its top card: the next one shows.
    PersonalPileUpdated {
        seat: PlayerIdx,
        pile: PersonalPileView,
    },
    /// Cards were drawn: the dealer's count and preview changed.
    DealerUpdated {
        dealer: DealerView,
    },
    /// A new turn began. `ended_by` says how the last one ended.
    Turn {
        seat: PlayerIdx,
        number: u32,
        ends_at: UnixMs,
        ended_by: TurnEnd,
    },
}

/// How a turn ended.
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TurnEnd {
    /// The player moved a card to a side stack.
    Move,
    /// The turn's time ran out.
    Timeout,
    /// The player could do nothing at all, so the turn was skipped.
    Stuck,
}
