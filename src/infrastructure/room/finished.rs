//! Finished games, on their way from the rooms to the database.

use std::time::{Duration, SystemTime};

use tokio::sync::mpsc::{self, error::TrySendError};
use uuid::Uuid;

use crate::ai::ladder::BotChoice;
use crate::core::player::{PlayerId, PlayerIdx};

use super::result::EndReason;

/// Most games waiting to be saved. Only a database that is down for long gets there, and then
/// the newest games are lost instead of filling the memory.
const MAX_WAITING: usize = 1_000;

/// Who played in a seat, as they were when the game started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Contestant {
    Account(PlayerId),
    /// Only a name: a guest is someone new each time.
    Guest(String),
    Bot(BotChoice),
}

/// A game that ended, with all that is saved of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FinishedGame {
    pub id: Uuid,
    /// Indexed by seat.
    pub players: [Contestant; 2],
    /// Whether it moves the ratings of its players.
    pub rated: bool,
    /// `None` for a draw.
    pub winner: Option<PlayerIdx>,
    pub reason: EndReason,
    pub ended_at: SystemTime,
    pub duration: Duration,
    /// The bytes of its [`GameRecord`](crate::core::game::record::GameRecord).
    pub moves: Vec<u8>,
}

/// Where rooms leave their finished games. They never wait for the database.
#[derive(Clone)]
pub struct FinishedGames(mpsc::Sender<FinishedGame>);

impl FinishedGames {
    /// The queue, and the end its games come out of. If that end is dropped, nothing is saved.
    pub fn queue() -> (Self, mpsc::Receiver<FinishedGame>) {
        let (sender, receiver) = mpsc::channel(MAX_WAITING);
        (Self(sender), receiver)
    }

    /// Adds a game, if someone with an account played it.
    pub fn add(&self, game: FinishedGame) {
        if !game.players.iter().any(|player| matches!(player, Contestant::Account(_))) {
            return;
        }
        if let Err(TrySendError::Full(game)) = self.0.try_send(game) {
            log::error!("game={} is lost: {MAX_WAITING} games are waiting to be saved", game.id);
        }
    }
}
