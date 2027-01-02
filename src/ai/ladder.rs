//! The site's opponents: a ladder of bots, weakest first.
//!
//! Everything about a level is in its row, in [`BotChoice::row`]. Each name stands for a
//! level, not for a file: a better Level 4 is the same Winston with a new file.
//! `cargo ladder <bot> winston` puts a trained bot there.
//!
//! The trained bots' files are built in with `include_bytes!`, so the server never looks for
//! them at run time, and a test makes sure each one loads.

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use serde::{Deserialize, Serialize};

use super::Bot;
use super::bots::{RulesBot, SearchBot};
use super::eval::Brain;
use super::model::Model;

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

/// What there is to know about a level.
struct Row {
    level: u8,
    name: &'static str,
    seat_name: &'static str,
    plays: Plays,
}

/// How a level plays.
enum Plays {
    Rules,
    Formula,
    Trained(&'static Trained),
}

static JOULE: Trained = Trained::new(include_bytes!("ladder/joule.bin"));
static WINSTON: Trained = Trained::new(include_bytes!("ladder/winston.bin"));

impl BotChoice {
    /// Every level, weakest first.
    pub const ALL: [BotChoice; 4] = [BotChoice::Rex, BotChoice::Lenora, BotChoice::Joule, BotChoice::Winston];

    /// The one place that describes the levels. A new one goes here and in [`Self::ALL`].
    fn row(self) -> Row {
        let (level, name, seat_name, plays) = match self {
            BotChoice::Rex => (1, "rex", "Rex", Plays::Rules),
            BotChoice::Lenora => (2, "lenora", "Lenora", Plays::Formula),
            BotChoice::Joule => (3, "joule", "Joule", Plays::Trained(&JOULE)),
            BotChoice::Winston => (4, "winston", "Winston", Plays::Trained(&WINSTON)),
        };
        Row { level, name, seat_name, plays }
    }

    /// Its level, from 1.
    pub fn level(self) -> u8 {
        self.row().level
    }

    /// Its name for the client, in logs, tools and file names: `joule`.
    pub fn name(self) -> &'static str {
        self.row().name
    }

    /// The name players see in its seat.
    pub fn seat_name(self) -> &'static str {
        self.row().seat_name
    }

    /// A fresh bot of this level.
    pub fn make(self) -> Box<dyn Bot> {
        match self.row().plays {
            Plays::Rules => Box::new(RulesBot),
            Plays::Formula => Box::new(SearchBot::default()),
            Plays::Trained(trained) => Box::new(SearchBot::new(self.name(), trained.brain())),
        }
    }

    /// Its trained bot. `None` for the levels written in code.
    pub fn trained(self) -> Option<&'static Trained> {
        match self.row().plays {
            Plays::Trained(trained) => Some(trained),
            Plays::Rules | Plays::Formula => None,
        }
    }

    /// The levels with a trained bot, weakest first.
    pub fn all_trained() -> impl Iterator<Item = BotChoice> {
        Self::ALL.into_iter().filter(|level| level.trained().is_some())
    }
}

/// A trained bot, as built into the server.
pub struct Trained {
    pub bytes: &'static [u8],
    brain: OnceLock<Arc<Brain>>,
}

impl Trained {
    const fn new(bytes: &'static [u8]) -> Self {
        Self { bytes, brain: OnceLock::new() }
    }

    /// Its network, read once and shared by every game.
    pub fn brain(&self) -> Arc<Brain> {
        let read = || Model::from_bytes(self.bytes).unwrap_or_else(|e| panic!("a bot of the ladder is broken: {e}"));
        self.brain.get_or_init(|| Arc::new(read().brain)).clone()
    }
}

/// Reads every trained level now, so the server starts with them ready.
pub fn load_all() {
    for trained in BotChoice::ALL.into_iter().filter_map(BotChoice::trained) {
        trained.brain();
    }
}

/// Where the files are kept in the source tree, for `cargo ladder`.
pub fn dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src").join("ai").join("ladder")
}

/// The file of `level` in `dir`.
pub fn path(dir: &Path, level: BotChoice) -> PathBuf {
    dir.join(format!("{}.bin", level.name()))
}
