//! The trained bots the site plays, built into the server.
//!
//! The site's opponents are a ladder, weakest first: Rex (`rules`), Lenora (`search`), then
//! the trained bots here. Each name stands for a level, not for a file: a better Level 4 is
//! the same Winston with a new file. `cargo ladder <bot> winston` puts a trained bot there.
//!
//! The files are built in with `include_bytes!`, so the server never looks for them at run
//! time, and a test makes sure each one loads.

use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};

use super::eval::Brain;
use super::model::Model;

/// The trained levels, weakest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trained {
    /// Level 3.
    Joule,
    /// Level 4.
    Winston,
}

impl Trained {
    pub const ALL: [Trained; 2] = [Trained::Joule, Trained::Winston];

    /// Its name in tools and file names: `joule`.
    pub fn name(self) -> &'static str {
        match self {
            Trained::Joule => "joule",
            Trained::Winston => "winston",
        }
    }

    /// Its level on the site.
    pub fn level(self) -> u8 {
        match self {
            Trained::Joule => 3,
            Trained::Winston => 4,
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|level| level.name() == name)
    }

    /// Its file, as built into the server.
    pub fn bytes(self) -> &'static [u8] {
        match self {
            Trained::Joule => include_bytes!("ladder/joule.bin"),
            Trained::Winston => include_bytes!("ladder/winston.bin"),
        }
    }

    /// Its network, read once and shared by every game.
    pub fn brain(self) -> Arc<Brain> {
        static JOULE: LazyLock<Arc<Brain>> = LazyLock::new(|| read(Trained::Joule));
        static WINSTON: LazyLock<Arc<Brain>> = LazyLock::new(|| read(Trained::Winston));
        match self {
            Trained::Joule => JOULE.clone(),
            Trained::Winston => WINSTON.clone(),
        }
    }
}

fn read(level: Trained) -> Arc<Brain> {
    let model =
        Model::from_bytes(level.bytes()).unwrap_or_else(|e| panic!("the ladder's {} is broken: {e}", level.name()));
    Arc::new(model.brain)
}

/// Reads every trained level now, so the server starts with them ready.
pub fn load_all() {
    for level in Trained::ALL {
        level.brain();
    }
}

/// Where the files are kept in the source tree, for `cargo ladder`.
pub fn dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src").join("ai").join("ladder")
}

/// The file of `level` in `dir`.
pub fn path(dir: &Path, level: Trained) -> PathBuf {
    dir.join(format!("{}.bin", level.name()))
}
