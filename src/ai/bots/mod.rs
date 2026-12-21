//! Every bot, and how to make one from its name.

pub mod random;
pub mod scales_first;

pub use random::RandomBot;
pub use scales_first::ScalesFirstBot;

use super::Bot;

/// Makes a fresh bot from a seed. Each game gets its own bot, so results don't depend on which
/// games a bot played before, or on which thread.
pub type MakeBot = Box<dyn Fn(u64) -> Box<dyn Bot> + Send + Sync>;

/// The names [`by_name`] knows, for help and error messages.
pub const NAMES: &[&str] = &["random", "scales-first"];

/// The bot with this name, as `arena` and other tools take it from the command line.
pub fn by_name(name: &str) -> Option<MakeBot> {
    let make: MakeBot = match name {
        "random" => Box::new(|seed| Box::new(RandomBot::new(seed))),
        "scales-first" => Box::new(|seed| Box::new(ScalesFirstBot::new(seed))),
        _ => return None,
    };
    Some(make)
}
