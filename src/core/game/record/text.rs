//! The record as text, for people. `docs/NOTATION.md` explains it.
//!
//! Who plays each turn and who was stuck are not in the record: replaying it tells.

use std::fmt::{self, Display, Write};

use super::{Entry, From, GameRecord, ReplayError, To, bytes::VERSION};
use crate::core::{
    game::state::Passed,
    game_index::{HandIdx, ScaleIdx, StackIdx},
    player::PlayerIdx,
};

const TIMEOUT: &str = "TIMEOUT";
const TIMEOUT_AFTER_DRAWING: &str = "TIMEOUT AFTER DRAWING";
const DREW: &str = "DREW";
const STUCK: &str = "STUCK";

/// Why a text is not a record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextError {
    /// This line, counted from 1, is wrong or means nothing there.
    BadLine(usize),
    /// The text ends too soon.
    CutShort,
    /// The moves are against the rules.
    Replay(ReplayError),
}

impl Display for TextError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadLine(line) => write!(f, "line {line} is wrong"),
            Self::CutShort => write!(f, "the text ends too soon"),
            Self::Replay(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for TextError {}

impl GameRecord {
    /// The `GAME` and `MOVES` parts. The names and the result are not in the record.
    pub fn to_text(&self) -> Result<String, ReplayError> {
        let mut text = format!("GAME\n  VERSION: {VERSION}\n  STARTS: {}\n  SEED: {}\n", name(self.starter), self.seed);
        text.push_str("\nMOVES\n");
        let mut turn = None;
        let mut line = |player: PlayerIdx, what: &dyn Display, ends_turn: bool| {
            if turn != Some(player) {
                let _ = writeln!(text, "  {}:", name(player));
            }
            let _ = writeln!(text, "    {what}");
            turn = (!ends_turn).then_some(player);
        };
        self.replay_with(|player, entry, passed| {
            line(player, entry, entry.ends_turn());
            let next = if entry.ends_turn() { other(player) } else { player };
            if passed != Passed::No {
                line(next, &STUCK, true);
            }
            if passed == Passed::NoMovesLeft {
                line(other(next), &STUCK, true);
            }
        })?;
        Ok(text)
    }

    /// Reads what [`to_text`](Self::to_text) wrote, also with names and a `FINAL` part added.
    /// Spaces and empty lines make no difference.
    pub fn from_text(text: &str) -> Result<Self, TextError> {
        let lines = meaningful_lines(text);
        let mut rest = lines.iter().map(|(number, line)| (TextError::BadLine(*number), line.as_str()));
        let mut header = |start: &str| {
            let (bad, line) = rest.next().ok_or(TextError::CutShort)?;
            line.strip_prefix(start).map(|value| (bad, value)).ok_or(bad)
        };
        header("GAME")?;
        let (bad, version) = header("VERSION: ")?;
        if version != VERSION.to_string() {
            return Err(bad);
        }
        let (bad, starter) = header("STARTS: ")?;
        let starter = [PlayerIdx(0), PlayerIdx(1)].into_iter().find(|player| name(*player) == starter).ok_or(bad)?;
        let (bad, seed) = header("SEED: ")?;
        let seed = seed.parse().map_err(|_| bad)?;
        header("MOVES")?;
        let mut moves = rest.filter(|(_, line)| !["P1:", "P2:", STUCK].contains(line)).peekable();
        let mut entries = vec![];
        while let Some((bad, line)) = moves.next() {
            let entry = Entry::of_text(line).ok_or(bad)?;
            if entry == Entry::Drew && moves.peek().is_some() {
                return Err(bad);
            }
            entries.push(entry);
        }
        let record = Self { seed, starter, entries };

        // The text also says things the record doesn't, like whose turn it was. They must be right.
        let right = meaningful_lines(&record.to_text().map_err(TextError::Replay)?);
        for (i, (number, line)) in lines.iter().enumerate() {
            if right.get(i).is_none_or(|(_, right)| right != line) {
                return Err(TextError::BadLine(*number));
            }
        }
        if lines.len() < right.len() { Err(TextError::CutShort) } else { Ok(record) }
    }
}

/// The lines that [`GameRecord::to_text`] writes, with their number and single spaces: without
/// the names of the players and the `FINAL` part.
fn meaningful_lines(text: &str) -> Vec<(usize, String)> {
    let lines = (1..).zip(text.lines().map(|line| line.split_whitespace().collect::<Vec<_>>().join(" ")));
    let mut in_moves = false;
    lines
        .take_while(|(_, line)| line != "FINAL")
        .filter(|(_, line)| {
            in_moves |= line == "MOVES";
            !line.is_empty() && (in_moves || !(line.starts_with("P1:") || line.starts_with("P2:")))
        })
        .collect()
}

fn name(player: PlayerIdx) -> String {
    format!("P{}", player.as_usize() + 1)
}

fn other(player: PlayerIdx) -> PlayerIdx {
    PlayerIdx(1 - player.as_usize())
}

impl Display for Entry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let seconds = match *self {
            Entry::Move { from, to, seconds } => {
                // Lined up, whether the card was at `P` or at `H1`.
                write!(f, "{:<2} -> {to}", from.to_string())?;
                seconds
            }
            Entry::Timeout { drawn, seconds } => {
                f.write_str(if drawn { TIMEOUT_AFTER_DRAWING } else { TIMEOUT })?;
                Some(seconds)
            }
            Entry::Drew => return f.write_str(DREW),
        };
        match seconds {
            Some(u8::MAX) => write!(f, " (255s or more)"),
            Some(seconds) => write!(f, " ({seconds}s)"),
            None => Ok(()),
        }
    }
}

impl Entry {
    fn of_text(line: &str) -> Option<Self> {
        if line == DREW {
            return Some(Entry::Drew);
        }
        let (what, seconds) = match line.split_once(" (") {
            Some((what, "255s or more)")) => (what, Some(u8::MAX)),
            Some((what, seconds)) => (what, Some(seconds.strip_suffix("s)")?.parse().ok()?)),
            None => (line, None),
        };
        match what {
            TIMEOUT => return Some(Entry::Timeout { drawn: false, seconds: seconds? }),
            TIMEOUT_AFTER_DRAWING => return Some(Entry::Timeout { drawn: true, seconds: seconds? }),
            _ => {}
        }
        let (from, to) = what.split_once(" -> ")?;
        let (from, to) = (From::of_text(from)?, To::of_text(to)?);
        // Exactly the moves that end a turn have a time.
        let right = match (from, to) {
            (From::Side(_), To::Side(_)) => false,
            (From::Hand(_), To::Side(_)) => seconds.is_some(),
            _ => seconds.is_none(),
        };
        right.then_some(Entry::Move { from, to, seconds })
    }
}

impl Display for From {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            From::Hand(hand) => write!(f, "H{}", hand.as_usize() + 1),
            From::Personal => write!(f, "P"),
            From::Side(stack) => write!(f, "E{}", stack.as_usize() + 1),
        }
    }
}

impl From {
    fn of_text(text: &str) -> Option<Self> {
        if text == "P" {
            return Some(From::Personal);
        }
        numbered(text, 'H', usize::from(u8::MAX))
            .map(|i| From::Hand(HandIdx(i)))
            .or_else(|| side_stack(text).map(From::Side))
    }
}

impl Display for To {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            To::Scale(scale) => write!(f, "S{}", scale.as_usize() + 1),
            To::Side(stack) => write!(f, "E{}", stack.as_usize() + 1),
        }
    }
}

impl To {
    fn of_text(text: &str) -> Option<Self> {
        numbered(text, 'S', 8).map(|i| To::Scale(ScaleIdx(i))).or_else(|| side_stack(text).map(To::Side))
    }
}

fn side_stack(text: &str) -> Option<StackIdx> {
    numbered(text, 'E', 4).map(StackIdx)
}

/// The index that a place like `H2` has in its `kind`, which has places from 1 to `last`.
fn numbered(text: &str, kind: char, last: usize) -> Option<usize> {
    let number: usize = text.strip_prefix(kind)?.parse().ok()?;
    (1..=last).contains(&number).then(|| number - 1)
}
