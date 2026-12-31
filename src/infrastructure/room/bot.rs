//! A bot in a room's second seat, for playing alone.
//!
//! The bot sits in its seat from the start, is always connected and ready, and plays through
//! the same path as a person (`playing::action`). At the start of its turn it draws; then it
//! makes one action at a time, each after a short pause so the person can follow it.
//!
//! The pause is one more deadline of the room, like the turn clock. The thinking runs in
//! [`Thinkers`](super::thinkers::Thinkers), a few bots at a time, on the bots' copy of the
//! game, and the answer comes back as a [`RoomCommand::BotAction`]. An answer the room no
//! longer waits for (the turn timed out, the game ended) is ignored.

use std::time::Duration;

use log::{debug, error};
use serde::{Deserialize, Serialize};
use tokio::time::Instant;
use uuid::Uuid;

use crate::ai::{
    Bot,
    bots::{RulesBot, SearchBot},
    ladder::Trained,
    live,
};
use crate::core::game::actions::{Action, TurnPhase};
use crate::core::player::{PlayerId, PlayerIdx};

use super::{
    command::RoomCommand,
    phase::{
        Phase,
        playing::{self, PlayingState},
    },
    room::Room,
    seat::Seat,
};

/// How long the bot waits before each action.
pub const PAUSE: Duration = Duration::from_millis(750);

/// Which bot plays: a level of the ladder, weakest first. It is a list, not a file name, so a
/// client can only pick what the server offers. Each name stands for a level: a stronger
/// trained bot can take Winston's place without the name changing.
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotChoice {
    /// Level 1: plays by a few fixed rules. Was called `rules`.
    #[serde(alias = "rules")]
    Rex,
    /// Level 2: tries out what it could do this turn and keeps the best, by a hand-made
    /// formula. Was called `search`.
    #[serde(alias = "search")]
    Lenora,
    /// Level 3: searches like Lenora, judging by a trained network.
    Joule,
    /// Level 4: the strongest trained network.
    Winston,
}

impl BotChoice {
    /// Every level, weakest first.
    pub const ALL: [BotChoice; 4] = [BotChoice::Rex, BotChoice::Lenora, BotChoice::Joule, BotChoice::Winston];

    /// Its level, from 1.
    pub fn level(self) -> u8 {
        match self {
            BotChoice::Rex => 1,
            BotChoice::Lenora => 2,
            BotChoice::Joule => 3,
            BotChoice::Winston => 4,
        }
    }

    /// The name in logs.
    pub fn as_str(self) -> &'static str {
        match self {
            BotChoice::Rex => "rex",
            BotChoice::Lenora => "lenora",
            BotChoice::Joule => "joule",
            BotChoice::Winston => "winston",
        }
    }

    /// The name players see in its seat.
    pub fn seat_name(self) -> &'static str {
        match self {
            BotChoice::Rex => "Rex",
            BotChoice::Lenora => "Lenora",
            BotChoice::Joule => "Joule",
            BotChoice::Winston => "Winston",
        }
    }

    fn make(self) -> Box<dyn Bot> {
        match self {
            BotChoice::Rex => Box::new(RulesBot),
            BotChoice::Lenora => Box::new(SearchBot::default()),
            BotChoice::Joule => trained(Trained::Joule),
            BotChoice::Winston => trained(Trained::Winston),
        }
    }

    /// A seat for this bot, with an id of its own.
    pub fn seat(self) -> Seat {
        Seat {
            player_id: PlayerId(Uuid::new_v4()),
            username: self.seat_name().into(),
            conn: None,
            ready: true,
            bot: Some(self),
        }
    }
}

fn trained(level: Trained) -> Box<dyn Bot> {
    Box::new(SearchBot::new(level.name(), level.brain()))
}

/// Where the bot is in its turn.
#[derive(Debug, Default)]
pub struct BotTurn {
    /// When it asks the bot for its next action.
    pub due: Option<Instant>,
    /// The ticket of the answer the room is waiting for, while the bot thinks.
    waiting: Option<u64>,
    /// How long the bot thought this game, for the log at the end.
    pub thought: Thinking,
}

impl BotTurn {
    /// A turn began: whatever was planned or asked in the last one no longer counts.
    pub fn new_turn(&mut self) {
        self.due = None;
        self.waiting = None;
    }
}

/// What a bot plays, and how long it thought.
#[derive(Debug)]
pub struct BotAnswer {
    pub action: Action,
    pub micros: u64,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct Thinking {
    pub moves: u32,
    pub total_micros: u64,
    pub slowest_micros: u64,
}

/// The seat of the bot whose turn it is, if it is a bot's turn.
fn bot_to_play(room: &Room, playing: &PlayingState) -> Option<(PlayerIdx, PlayerId, BotChoice)> {
    let seat = playing.game.current_turn();
    let bot = room.seats[seat.as_usize()].as_ref()?;
    Some((seat, bot.player_id, bot.bot?))
}

/// Runs after everything a room does: when a bot's turn has begun, it draws and its first
/// action is planned. Returns the next phase if drawing changed it.
pub fn step(room: &mut Room, phase: &mut Phase) -> Option<Phase> {
    let Phase::Playing(playing) = phase else { return None };
    let (_, player_id, _) = bot_to_play(room, playing)?;
    if playing.bot.due.is_some() || playing.bot.waiting.is_some() {
        return None;
    }
    if playing.game.turn_phase() == TurnPhase::Draw {
        match playing::action(room, playing, player_id, Action::Draw) {
            Ok(None) => {}
            Ok(next) => return next,
            Err(refused) => {
                error!(
                    "room={} the bot could not draw: {refused:?} seed={}",
                    room.game_id.short(),
                    playing.game.seed().as_u64()
                );
                return None;
            }
        }
    }
    playing.bot.due = Some(Instant::now() + PAUSE);
    None
}

/// The pause is over: hands the bot a copy of the game to think on, off the room's task.
pub fn think(room: &mut Room, playing: &mut PlayingState) {
    playing.bot.due = None;
    let Some((seat, _, choice)) = bot_to_play(room, playing) else { return };
    let ticket = room.next_bot_ticket();
    playing.bot.waiting = Some(ticket);
    let game = live::game(&playing.game);
    let cmd_tx = room.cmd_tx.clone();
    let thinkers = room.thinkers.clone();
    tokio::spawn(async move {
        let answer = thinkers.run(move || {
            let started = std::time::Instant::now();
            let view = game.view(seat.as_usize());
            let legal = view.legal_actions();
            let action = choice.make().choose(&view, &legal);
            BotAnswer { action, micros: started.elapsed().as_micros() as u64 }
        });
        let _ = cmd_tx.send(RoomCommand::BotAction { ticket, answer: answer.await });
    });
}

/// The bot answered. If the room still waits for this answer, its action is played. If the
/// bot crashed, or the game refuses the action, which would be a bug in the bots' copy of the
/// game, the first legal action that the game accepts is played instead, so the game goes on.
pub fn answer(room: &mut Room, playing: &mut PlayingState, ticket: u64, answer: Option<BotAnswer>) -> Option<Phase> {
    if playing.bot.waiting != Some(ticket) {
        debug!("room={} old bot answer ignored", room.game_id.short());
        return None;
    }
    playing.bot.waiting = None;
    let (seat, player_id, choice) = bot_to_play(room, playing)?;
    if let Some(BotAnswer { action, micros }) = answer {
        let thought = &mut playing.bot.thought;
        thought.moves += 1;
        thought.total_micros += micros;
        thought.slowest_micros = thought.slowest_micros.max(micros);

        let refused = match playing::action(room, playing, player_id, action.clone()) {
            Ok(next) => return next,
            Err(refused) => refused,
        };
        error!(
            "room={} the game refused the bot's {action:?}: {} seed={}",
            room.game_id.short(),
            refused.message,
            playing.game.seed().as_u64(),
        );
        // Tests stop here: the copy must never be wrong.
        if cfg!(test) {
            panic!("the game refused the bot's {action:?}");
        }
    } else {
        error!(
            "room={} bot={} crashed while thinking seed={}",
            room.game_id.short(),
            choice.as_str(),
            playing.game.seed().as_u64()
        );
    }
    let legal = live::game(&playing.game).view(seat.as_usize()).legal_actions();
    for action in legal {
        if let Ok(next) = playing::action(room, playing, player_id, action) {
            return next;
        }
    }
    None
}
