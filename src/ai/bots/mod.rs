//! Every bot, and how to make one from its name.

pub mod random;
pub mod rules;
pub mod scales_first;
pub mod search;

pub use random::RandomBot;
pub use rules::RulesBot;
pub use scales_first::ScalesFirstBot;
pub use search::SearchBot;

use std::path::Path;

use super::Bot;
use super::ladder::Trained;
use super::model::{self, Model, models_dir};

/// Makes a fresh bot from a seed. Each game gets its own bot, so results don't depend on which
/// games a bot played before, or on which thread.
pub type MakeBot = Box<dyn Fn(u64) -> Box<dyn Bot> + Send + Sync>;

/// The bots built in, weakest first: the ones written in code, then the site's trained levels
/// (see [`ladder`](super::ladder)). Trained bots in `src/ai/models/` come on top.
pub const NAMES: &[&str] = &["random", "scales-first", "rules", "search", "joule", "winston"];

/// Every bot [`by_name`] can make: [`NAMES`], then the trained ones.
pub fn all_names() -> Vec<String> {
    all_names_in(&models_dir())
}

/// [`all_names`], with the trained bots from `dir`.
pub fn all_names_in(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = NAMES.iter().map(|name| name.to_string()).collect();
    names.extend(model::saved(dir).into_iter().filter(|name| !NAMES.contains(&name.as_str())));
    names
}

/// The bot with this name, as `arena` and other tools take it from the command line: one of
/// [`NAMES`], or a trained bot loaded from `src/ai/models/<name>_bot.bin`.
pub fn by_name(name: &str) -> Result<MakeBot, String> {
    by_name_in(&models_dir(), name)
}

/// [`by_name`], with the trained bots from `dir`.
pub fn by_name_in(dir: &Path, name: &str) -> Result<MakeBot, String> {
    let make: MakeBot = match name {
        "random" => Box::new(|seed| Box::new(RandomBot::new(seed))),
        "scales-first" => Box::new(|seed| Box::new(ScalesFirstBot::new(seed))),
        "rules" => Box::new(|_| Box::new(RulesBot)),
        "search" => Box::new(|_| Box::new(SearchBot::default())),
        _ if let Some(level) = Trained::from_name(name) => {
            let brain = level.brain();
            Box::new(move |_| Box::new(SearchBot::new(level.name(), brain.clone())))
        }
        _ => {
            let path = model::path(dir, name);
            if !model::is_valid_name(name) || !path.exists() {
                return Err(format!("no bot named {name:?}: the bots are {}", all_names_in(dir).join(", ")));
            }
            let brain = Model::load(&path).map_err(|e| format!("{}: {e}", path.display()))?.brain;
            // Shared, so a network's weights are not copied for every game
            let brain = std::sync::Arc::new(brain);
            let name = name.to_string();
            Box::new(move |_| Box::new(SearchBot::new(&name, brain.clone())))
        }
    };
    Ok(make)
}
