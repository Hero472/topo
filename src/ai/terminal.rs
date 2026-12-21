//! A person at a terminal: playing against a bot, or watching two bots play.
//!
//! A person is just another [`Bot`], whose `choose` asks the keyboard, and a bot being watched
//! is wrapped in [`Shown`], which prints what it does. So games run through the same
//! [`play`](super::play::play) as everywhere else.
//!
//! Quitting stops the game by answering with an action that is not on the list, which `play`
//! turns into an error. [`Table::quit`] then says it was the person, not a broken bot.

use std::cell::RefCell;
use std::io::Write;
use std::rc::Rc;
use std::time::Duration;

use crate::core::game::actions::Action;

use super::{Bot, BotView, show};

/// Reads one line typed by the person, without its line break. `None` once there is no more
/// input.
pub type ReadLine = Box<dyn FnMut() -> Option<String>>;

/// What the players at one table share: who acted last, and whether the person quit.
#[derive(Clone, Default)]
pub struct Table(Rc<RefCell<Shared>>);

#[derive(Default)]
struct Shared {
    /// The seat that acted last, and whether that ended its turn.
    last: Option<(usize, bool)>,
    quit: bool,
}

impl Table {
    /// Whether the person stopped the game.
    pub fn quit(&self) -> bool {
        self.0.borrow().quit
    }

    /// Whether `seat` is starting a turn. Turns end with a card put on a side stack, or when
    /// a stuck player is skipped, in which case the other seat acts next.
    fn new_turn(&self, seat: usize) -> bool {
        match self.0.borrow().last {
            None => true,
            Some((last, ended)) => last != seat || ended,
        }
    }

    fn acted(&self, seat: usize, action: &Action) {
        self.0.borrow_mut().last = Some((seat, matches!(action, Action::MoveToSide { .. })));
    }

    /// Stops the game: `play` gets an answer that is never legal.
    fn stop(&self) -> Action {
        self.0.borrow_mut().quit = true;
        Action::Draw
    }
}

/// When a watched game goes on to the next turn.
pub enum Pause {
    /// At once.
    No,
    /// When Enter is pressed. Typing `q` quits.
    Enter(ReadLine),
    /// After this long.
    Every(Duration),
}

/// A bot whose actions are printed as it plays.
pub struct Shown {
    pub bot: Box<dyn Bot>,
    pub seat: usize,
    pub table: Table,
    pub out: Box<dyn Write>,
    /// Print the table at the start of each of its turns: when watching, not when playing
    /// against it, since the person's own turns show it.
    pub show_table: bool,
    pub pause: Pause,
    /// The opponent's name, for the table.
    pub opponent: String,
}

impl Bot for Shown {
    fn name(&self) -> &str {
        self.bot.name()
    }

    fn choose(&mut self, view: &BotView, legal: &[Action]) -> Action {
        if self.table.new_turn(self.seat) {
            match &mut self.pause {
                Pause::No => {}
                Pause::Every(wait) => std::thread::sleep(*wait),
                Pause::Enter(read_line) => {
                    let _ = write!(self.out, "\n(Enter: next turn, q: quit) ");
                    let _ = self.out.flush();
                    match read_line() {
                        Some(line) if line.trim() != "q" => {}
                        _ => return self.table.stop(),
                    }
                }
            }
            let _ = writeln!(self.out, "\n── {}'s turn ──", self.bot.name());
            if self.show_table {
                let _ = write!(self.out, "{}", show::position(view, [self.bot.name(), &self.opponent]));
            }
        }
        let action = self.bot.choose(view, legal);
        let _ = writeln!(self.out, "{}: {}", self.bot.name(), show::action(view, &action));
        self.table.acted(self.seat, &action);
        action
    }
}

/// A person, choosing each action from a numbered list.
pub struct Human {
    pub seat: usize,
    pub table: Table,
    pub read_line: ReadLine,
    pub out: Box<dyn Write>,
    /// The opponent's name, for the table.
    pub opponent: String,
}

impl Bot for Human {
    fn name(&self) -> &str {
        "you"
    }

    fn choose(&mut self, view: &BotView, legal: &[Action]) -> Action {
        if self.table.new_turn(self.seat) {
            let _ = writeln!(self.out, "\n── your turn ──");
        }
        let _ = write!(self.out, "\n{}\nYour moves:\n", show::position(view, ["you", &self.opponent]));
        // Plays on the scales first, then the moves to a side stack
        let mut order: Vec<usize> = (0..legal.len()).collect();
        order.sort_by_key(|&i| matches!(legal[i], Action::MoveToSide { .. } | Action::MovePersonalToSide { .. }));
        for (n, &i) in order.iter().enumerate() {
            let _ = writeln!(self.out, "  {}. {}", n + 1, show::action(view, &legal[i]));
        }
        loop {
            let _ = write!(self.out, "Type a number, or q to quit: ");
            let _ = self.out.flush();
            let Some(line) = (self.read_line)() else { return self.table.stop() };
            let line = line.trim();
            if line == "q" {
                return self.table.stop();
            }
            match line.parse::<usize>() {
                Ok(n) if (1..=legal.len()).contains(&n) => {
                    let action = legal[order[n - 1]].clone();
                    self.table.acted(self.seat, &action);
                    return action;
                }
                _ => {
                    let _ = writeln!(self.out, "{line:?} is not on the list: pick from 1 to {}.", legal.len());
                }
            }
        }
    }
}
