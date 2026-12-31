//! Trained bots, saved as `src/ai/models/<name>_bot.bin`.
//!
//! A file holds a short header, the kind of bot (a formula, or a network and its layer sizes),
//! the training settings and the weights, then a checksum. A network trained with [`Adam`]
//! also keeps Adam's history after its weights, so `--resume` goes on exactly. A file from other code, or a
//! damaged one, is refused with a reason, never misread.

use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use super::eval::{Brain, FEATURES, FEATURES_VERSION, Formula, INPUTS, INPUTS_VERSION, Network};
use super::train::{Adam, Settings};

/// A trained bot, and how far its training got.
#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    pub brain: Brain,
    pub settings: Settings,
    /// Training games played.
    pub games: u64,
    /// Where the current run stops, for `--resume`.
    pub target: u64,
    /// For a network that learns with Adam: its history. `None` learns with plain steps.
    pub adam: Option<Adam>,
}

/// Where trained bots are kept. Inside `src/`, which is what the Docker build copies.
pub fn models_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src").join("ai").join("models")
}

/// The file of the bot named `name`, in `dir`.
pub fn path(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{name}_bot.bin"))
}

/// Whether a network may have these hidden layers.
pub fn are_valid_layers(hidden: &[usize]) -> bool {
    hidden.len() <= MOST_LAYERS && hidden.iter().all(|size| (1..=BIGGEST_LAYER).contains(size))
}

/// Whether `name` can name a trained bot: lowercase letters, digits, `-` and `_`.
pub fn is_valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 40
        && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

/// The trained bots in `dir`, by name, sorted.
pub fn saved(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| entry.file_name().to_str()?.strip_suffix("_bot.bin").map(String::from))
        .filter(|name| is_valid_name(name))
        .collect();
    names.sort();
    names
}

/// Why a file could not be loaded.
#[derive(Debug)]
pub enum LoadError {
    Io(io::Error),
    /// Not a bot file at all.
    NotABot,
    /// Cut off or changed since it was saved.
    Damaged,
    /// Saved by other code: a different kind of bot, or different counts.
    Mismatch(String),
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "{e}"),
            Self::NotABot => write!(f, "not a bot file"),
            Self::Damaged => write!(f, "the file is damaged: it was cut off or changed"),
            Self::Mismatch(why) => write!(f, "made by other code: {why}"),
        }
    }
}

impl std::error::Error for LoadError {}

const MAGIC: &[u8; 8] = b"TOPOBOT\0";
/// Format 1 files hold a formula. Format 2 added networks, format 3 networks trained with
/// Adam, and format 4 any bot trained with TD(λ) above 0, saying λ and how it learns. Each bot
/// is written in the oldest format that holds it, so older code reads it.
const FORMAT_FORMULA: u16 = 1;
const FORMAT_NETWORK: u16 = 2;
const FORMAT_ADAM: u16 = 3;
const FORMAT_LAMBDA: u16 = 4;
/// How a format 3 or 4 bot learns: format 3 is always Adam.
const PLAIN: u8 = 0;
const ADAM: u8 = 1;
/// The kinds of bot, each with [`crate::ai::bots::SearchBot`]: a [`Formula`], or a [`Network`].
const FORMULA: u8 = 1;
const NETWORK: u8 = 2;
/// Hidden layers a network may have, and their largest size: more is surely a damaged file.
pub const MOST_LAYERS: usize = 16;
pub const BIGGEST_LAYER: usize = 4096;

impl Model {
    pub fn load(path: &Path) -> Result<Self, LoadError> {
        Self::from_bytes(&fs::read(path).map_err(LoadError::Io)?)
    }

    /// Writes a temporary file, then puts it in place of the old one, so a crash or Ctrl+C
    /// never leaves half a file.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let temporary = path.with_extension("bin.tmp");
        fs::write(&temporary, self.to_bytes())?;
        fs::rename(&temporary, path)
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let s = &self.settings;
        let mut bytes = MAGIC.to_vec();
        let adam = match (&self.brain, &self.adam) {
            (Brain::Network(_), Some(adam)) => Some(adam),
            _ => None,
        };
        let format = match (&self.brain, adam) {
            _ if s.lambda != 0.0 => FORMAT_LAMBDA,
            (Brain::Formula(_), _) => FORMAT_FORMULA,
            (Brain::Network(_), None) => FORMAT_NETWORK,
            (Brain::Network(_), Some(_)) => FORMAT_ADAM,
        };
        bytes.extend(format.to_le_bytes());
        match &self.brain {
            Brain::Formula(_) => {
                bytes.push(FORMULA);
                bytes.extend(FEATURES_VERSION.to_le_bytes());
                bytes.extend((FEATURES as u16).to_le_bytes());
            }
            Brain::Network(network) => {
                bytes.push(NETWORK);
                bytes.extend(INPUTS_VERSION.to_le_bytes());
                bytes.extend((INPUTS as u16).to_le_bytes());
                let hidden = network.hidden();
                bytes.push(hidden.len() as u8);
                for size in hidden {
                    bytes.extend((size as u16).to_le_bytes());
                }
            }
        }
        for n in [self.games, self.target, s.seed, s.batch] {
            bytes.extend(n.to_le_bytes());
        }
        for n in [s.limit, s.max_turns] {
            bytes.extend(n.to_le_bytes());
        }
        for x in [s.rate, s.explore] {
            bytes.extend(x.to_le_bytes());
        }
        if format == FORMAT_LAMBDA {
            bytes.extend(s.lambda.to_le_bytes());
            if adam.is_none() {
                bytes.push(PLAIN);
            }
        }
        if let Some(adam) = adam {
            bytes.push(ADAM);
            bytes.extend(adam.updates.to_le_bytes());
        }
        match &self.brain {
            Brain::Formula(formula) => {
                for x in formula.weights.iter().chain([&formula.bias]) {
                    bytes.extend(x.to_le_bytes());
                }
            }
            Brain::Network(network) => {
                let history = adam.into_iter().flat_map(|adam| adam.first.numbers().chain(adam.second.numbers()));
                for x in network.numbers().chain(history) {
                    bytes.extend(x.to_le_bytes());
                }
            }
        }
        bytes.extend(checksum(&bytes).to_le_bytes());
        bytes
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, LoadError> {
        if !bytes.starts_with(MAGIC) {
            return Err(LoadError::NotABot);
        }
        let (body, sum) = bytes.split_at_checked(bytes.len().saturating_sub(4)).ok_or(LoadError::Damaged)?;
        if sum.len() != 4 || checksum(body).to_le_bytes() != sum {
            return Err(LoadError::Damaged);
        }
        let mut r = Reader(&body[MAGIC.len()..]);
        let format = r.u16()?;
        if !(FORMAT_FORMULA..=FORMAT_LAMBDA).contains(&format) {
            return Err(LoadError::Mismatch(format!("file format {format}, this code reads up to {FORMAT_LAMBDA}")));
        }
        let kind = r.take(1)?[0];
        let (expected_version, expected_count, what) = match (format, kind) {
            (FORMAT_FORMULA | FORMAT_NETWORK | FORMAT_LAMBDA, FORMULA) => (FEATURES_VERSION, FEATURES, "counts"),
            (FORMAT_NETWORK | FORMAT_ADAM | FORMAT_LAMBDA, NETWORK) => (INPUTS_VERSION, INPUTS, "inputs"),
            _ => return Err(LoadError::Mismatch("an unknown kind of bot".into())),
        };
        let (version, count) = (r.u16()?, r.u16()?);
        if version != expected_version || usize::from(count) != expected_count {
            return Err(LoadError::Mismatch(format!(
                "{what} version {version} with {count} {what}, this code has version {expected_version} with {expected_count}"
            )));
        }
        let hidden = if kind == NETWORK {
            let layers = usize::from(r.take(1)?[0]);
            let hidden = (0..layers).map(|_| r.u16().map(usize::from)).collect::<Result<Vec<_>, _>>()?;
            if !are_valid_layers(&hidden) {
                return Err(LoadError::Damaged);
            }
            Some(hidden)
        } else {
            None
        };
        let (games, target, seed, batch) = (r.u64()?, r.u64()?, r.u64()?, r.u64()?);
        let (limit, max_turns) = (r.u32()?, r.u32()?);
        let (rate, explore) = (r.f32()?, r.f32()?);
        let lambda = if format == FORMAT_LAMBDA { r.f32()? } else { 0.0 };
        if !(0.0..=1.0).contains(&lambda) {
            return Err(LoadError::Damaged);
        }
        let updates = match format {
            FORMAT_ADAM | FORMAT_LAMBDA => match r.take(1)?[0] {
                PLAIN if format == FORMAT_LAMBDA => None,
                ADAM if kind == NETWORK => Some(r.u64()?),
                _ => return Err(LoadError::Mismatch("an unknown way of learning".into())),
            },
            _ => None,
        };
        let mut adam = None;
        let brain = match hidden {
            None => {
                let mut weights = [0.0; FEATURES];
                for weight in &mut weights {
                    *weight = r.f32()?;
                }
                Brain::Formula(Formula { weights, bias: r.f32()? })
            }
            Some(hidden) => {
                let mut network = Network::new(&hidden, 0).zero_like();
                for x in network.numbers_mut() {
                    *x = r.f32()?;
                }
                if let Some(updates) = updates {
                    let mut history = Adam { updates, ..Adam::new(&network) };
                    for x in history.first.numbers_mut().chain(history.second.numbers_mut()) {
                        *x = r.f32()?;
                    }
                    adam = Some(history);
                }
                Brain::Network(network)
            }
        };
        if !r.0.is_empty() {
            return Err(LoadError::Damaged);
        }
        Ok(Self {
            brain,
            settings: Settings { seed, rate, explore, limit, max_turns, batch, lambda },
            games,
            target,
            adam,
        })
    }
}

/// FNV-1a: enough to notice a file that was cut off or changed by accident.
pub(in crate::ai) fn checksum(bytes: &[u8]) -> u32 {
    bytes.iter().fold(0x811c_9dc5, |hash, byte| (hash ^ u32::from(*byte)).wrapping_mul(0x0100_0193))
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], LoadError> {
        let (taken, rest) = self.0.split_at_checked(n).ok_or(LoadError::Damaged)?;
        self.0 = rest;
        Ok(taken)
    }

    fn u16(&mut self) -> Result<u16, LoadError> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }

    fn u32(&mut self) -> Result<u32, LoadError> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }

    fn u64(&mut self) -> Result<u64, LoadError> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }

    fn f32(&mut self) -> Result<f32, LoadError> {
        Ok(f32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
}
