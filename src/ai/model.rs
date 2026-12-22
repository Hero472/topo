//! Trained bots, saved as `src/ai/models/<name>_bot.bin`.
//!
//! A file holds a short header, the training settings and the weights, then a checksum. A
//! file from other code, or a damaged one, is refused with a reason, never misread.

use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use super::eval::{FEATURES, FEATURES_VERSION, Formula};
use super::train::Settings;

/// A trained bot, and how far its training got.
#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    pub formula: Formula,
    pub settings: Settings,
    /// Training games played.
    pub games: u64,
    /// Where the current run stops, for `--resume`.
    pub target: u64,
}

/// Where trained bots are kept. Inside `src/`, which is what the Docker build copies.
pub fn models_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src").join("ai").join("models")
}

/// The file of the bot named `name`, in `dir`.
pub fn path(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{name}_bot.bin"))
}

/// Whether `name` can name a trained bot: lowercase letters, digits, `-` and `_`.
pub fn is_valid_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 40 && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

/// The trained bots in `dir`, by name, sorted.
pub fn saved(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir).into_iter().flatten().flatten()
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
const FORMAT: u16 = 1;
/// The kind of bot: a [`Formula`] with [`crate::ai::bots::SearchBot`].
const FORMULA: u8 = 1;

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
        bytes.extend(FORMAT.to_le_bytes());
        bytes.push(FORMULA);
        bytes.extend(FEATURES_VERSION.to_le_bytes());
        bytes.extend((FEATURES as u16).to_le_bytes());
        for n in [self.games, self.target, s.seed, s.batch] {
            bytes.extend(n.to_le_bytes());
        }
        for n in [s.limit, s.max_turns] {
            bytes.extend(n.to_le_bytes());
        }
        for x in [s.rate, s.explore].iter().chain(&self.formula.weights).chain([&self.formula.bias]) {
            bytes.extend(x.to_le_bytes());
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
        if format != FORMAT {
            return Err(LoadError::Mismatch(format!("file format {format}, this code reads {FORMAT}")));
        }
        if r.take(1)?[0] != FORMULA {
            return Err(LoadError::Mismatch("an unknown kind of bot".into()));
        }
        let (version, count) = (r.u16()?, r.u16()?);
        if version != FEATURES_VERSION || usize::from(count) != FEATURES {
            return Err(LoadError::Mismatch(format!(
                "counts version {version} with {count} counts, this code has version {FEATURES_VERSION} with {FEATURES}"
            )));
        }
        let (games, target, seed, batch) = (r.u64()?, r.u64()?, r.u64()?, r.u64()?);
        let (limit, max_turns) = (r.u32()?, r.u32()?);
        let (rate, explore) = (r.f32()?, r.f32()?);
        let mut weights = [0.0; FEATURES];
        for weight in &mut weights {
            *weight = r.f32()?;
        }
        let bias = r.f32()?;
        if !r.0.is_empty() {
            return Err(LoadError::Damaged);
        }
        Ok(Self { formula: Formula { weights, bias }, settings: Settings { seed, rate, explore, limit, max_turns, batch }, games, target })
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
