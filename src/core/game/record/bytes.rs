//! The record as bytes, version 1:
//!
//! - Header, 10 bytes: the version, who started (1 or 2), and the seed (8 bytes, big-endian).
//! - One byte per move. Its first hex digit is where the card was: `1`-`9` the hand, `A` the
//!   personal pile, `B`-`E` the side stacks. The second is where it went: `1`-`8` the scales,
//!   `B`-`E` the side stacks.
//! - Turns lost after drawing make a hand grow, so it can have more than 9 cards. From the 10th
//!   on, the first digit is `0` and one more byte has the position.
//! - `F0` and `F1`: a turn lost to the clock, before and after drawing. `F2`, only at the end:
//!   the player drew and did nothing else.
//! - After each move that ends a turn (a hand card to a side stack, `F0` or `F1`), one byte
//!   with the seconds it took.
//!
//! Saved games are in this format: to change it, add a version and keep reading this one.

use std::fmt;

use super::{Entry, From, GameRecord, To};
use crate::core::{
    game_index::{HandIdx, ScaleIdx, StackIdx},
    player::PlayerIdx,
};

pub(super) const VERSION: u8 = 1;
const HEADER: usize = 10;

/// The digit of a hand card whose position does not fit in one.
const FAR_IN_HAND: u8 = 0;
const PERSONAL: u8 = 0xA;
const FIRST_SIDE: u8 = 0xB;
const TIMEOUT_BEFORE_DRAWING: u8 = 0xF0;
const TIMEOUT_AFTER_DRAWING: u8 = 0xF1;
const DREW: u8 = 0xF2;

/// Why some bytes are not a record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadError {
    UnknownVersion(u8),
    /// The header is not complete or says that nobody started.
    BadHeader,
    /// The byte at this position means nothing there.
    BadByte(usize),
    /// The bytes end in the middle of a move or a turn.
    CutShort,
}

impl fmt::Display for ReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownVersion(version) => write!(f, "unknown version {version}"),
            Self::BadHeader => write!(f, "bad header"),
            Self::BadByte(at) => write!(f, "byte {at} means nothing there"),
            Self::CutShort => write!(f, "the last move or turn is not complete"),
        }
    }
}

impl std::error::Error for ReadError {}

impl GameRecord {
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(HEADER + 2 * self.entries.len());
        bytes.extend([VERSION, self.starter.as_usize() as u8 + 1]);
        bytes.extend(self.seed.to_be_bytes());
        for entry in &self.entries {
            match *entry {
                Entry::Move { from, to, seconds } => {
                    let (digit, position) = from.digit();
                    bytes.push(digit << 4 | to.digit());
                    bytes.extend(position);
                    bytes.extend(seconds);
                }
                Entry::Timeout { drawn, seconds } => {
                    bytes.extend([if drawn { TIMEOUT_AFTER_DRAWING } else { TIMEOUT_BEFORE_DRAWING }, seconds]);
                }
                Entry::Drew => bytes.push(DREW),
            }
        }
        bytes
    }

    /// Reads what [`to_bytes`](Self::to_bytes) wrote. Only [`replay`](Self::replay) tells
    /// whether the moves follow the rules.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, ReadError> {
        match bytes.first() {
            Some(&VERSION) => {}
            Some(&other) => return Err(ReadError::UnknownVersion(other)),
            None => return Err(ReadError::BadHeader),
        }
        let (header, moves) = bytes.split_first_chunk::<HEADER>().ok_or(ReadError::BadHeader)?;
        let [_, starter @ 1..=2, seed @ ..] = *header else { return Err(ReadError::BadHeader) };

        let mut entries = vec![];
        let mut rest = moves.iter().copied().zip(HEADER..);
        while let Some((byte, at)) = rest.next() {
            let mut next = || rest.next().ok_or(ReadError::CutShort);
            entries.push(match byte {
                TIMEOUT_BEFORE_DRAWING => Entry::Timeout { drawn: false, seconds: next()?.0 },
                TIMEOUT_AFTER_DRAWING => Entry::Timeout { drawn: true, seconds: next()?.0 },
                DREW if at + 1 == bytes.len() => Entry::Drew,
                _ => {
                    let to = To::of_digit(byte & 0xF).ok_or(ReadError::BadByte(at))?;
                    let from = match byte >> 4 {
                        FAR_IN_HAND => match next()? {
                            (position @ 10.., _) => From::Hand(HandIdx(usize::from(position - 1))),
                            (_, at) => return Err(ReadError::BadByte(at)),
                        },
                        digit => From::of_digit(digit).ok_or(ReadError::BadByte(at))?,
                    };
                    let seconds = match (from, to) {
                        (From::Side(_), To::Side(_)) => return Err(ReadError::BadByte(at)),
                        (From::Hand(_), To::Side(_)) => Some(next()?.0),
                        _ => None,
                    };
                    Entry::Move { from, to, seconds }
                }
            });
        }
        Ok(Self { seed: u64::from_be_bytes(seed), starter: PlayerIdx(usize::from(starter) - 1), entries })
    }
}

impl From {
    /// And the position in the hand, if the digit can't tell it. There are 104 cards, so it
    /// fits in a byte.
    fn digit(self) -> (u8, Option<u8>) {
        match self {
            From::Hand(hand) => match hand.as_usize() as u8 + 1 {
                position @ 1..=9 => (position, None),
                position => (FAR_IN_HAND, Some(position)),
            },
            From::Personal => (PERSONAL, None),
            From::Side(stack) => (FIRST_SIDE + stack.as_usize() as u8, None),
        }
    }

    fn of_digit(digit: u8) -> Option<Self> {
        match digit {
            1..=9 => Some(From::Hand(HandIdx(usize::from(digit - 1)))),
            PERSONAL => Some(From::Personal),
            _ => side_stack(digit).map(From::Side),
        }
    }
}

impl To {
    fn digit(self) -> u8 {
        match self {
            To::Scale(scale) => scale.as_usize() as u8 + 1,
            To::Side(stack) => FIRST_SIDE + stack.as_usize() as u8,
        }
    }

    fn of_digit(digit: u8) -> Option<Self> {
        match digit {
            1..=8 => Some(To::Scale(ScaleIdx(usize::from(digit - 1)))),
            _ => side_stack(digit).map(To::Side),
        }
    }
}

fn side_stack(digit: u8) -> Option<StackIdx> {
    (FIRST_SIDE..FIRST_SIDE + 4).contains(&digit).then(|| StackIdx(usize::from(digit - FIRST_SIDE)))
}
