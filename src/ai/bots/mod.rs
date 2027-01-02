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
use super::ladder::BotChoice;
use super::model::{self, Model, models_dir};

/// Makes a fresh bot from a seed. Each game gets its own bot, so results don't depend on which
/// games a bot played before, or on which thread.
pub type MakeBot = Box<dyn Fn(u64) -> Box<dyn Bot> + Send + Sync>;

type MakeCoded = fn(u64) -> Box<dyn Bot>;

/// The bots written in code, weakest first, each with how to make one from a seed.
const CODED: [(&str, MakeCoded); 4] = [
    ("random", |seed| Box::new(RandomBot::new(seed))),
    ("scales-first", |seed| Box::new(ScalesFirstBot::new(seed))),
    ("rules", |_| Box::new(RulesBot)),
    ("search", |_| Box::new(SearchBot::default())),
];

/// The bots built in, weakest first: the ones written in code, then the site's trained levels
/// (see [`ladder`](super::ladder)). Trained bots in `src/ai/models/` come on top.
pub fn built_in() -> impl Iterator<Item = &'static str> {
    CODED.into_iter().map(|(name, _)| name).chain(BotChoice::all_trained().map(BotChoice::name))
}

/// Every bot [`by_name`] can make: the [`built_in`] ones, then the trained ones.
pub fn all_names() -> Vec<String> {
    all_names_in(&models_dir())
}

/// [`all_names`], with the trained bots from `dir`.
pub fn all_names_in(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = built_in().map(String::from).collect();
    names.extend(model::saved(dir).into_iter().filter(|name| built_in().all(|built_in| built_in != name)));
    names
}

/// The bot with this name, as `arena` and other tools take it from the command line: one of
/// the [`built_in`] ones, or a trained bot loaded from `src/ai/models/<name>_bot.bin`.
pub fn by_name(name: &str) -> Result<MakeBot, String> {
    by_name_in(&models_dir(), name)
}

/// [`by_name`], with the trained bots from `dir`.
pub fn by_name_in(dir: &Path, name: &str) -> Result<MakeBot, String> {
    if let Some((_, make)) = CODED.into_iter().find(|(coded, _)| *coded == name) {
        return Ok(Box::new(make));
    }
    if let Some(level) = BotChoice::all_trained().find(|level| level.name() == name) {
        return Ok(Box::new(move |_| level.make()));
    }
    let path = model::path(dir, name);
    if !model::is_valid_name(name) || !path.exists() {
        return Err(format!("no bot named {name:?}: the bots are {}", all_names_in(dir).join(", ")));
    }
    let brain = Model::load(&path).map_err(|e| format!("{}: {e}", path.display()))?.brain;
    // Shared, so a network's weights are not copied for every game
    let brain = std::sync::Arc::new(brain);
    let name = name.to_string();
    Ok(Box::new(move |_| Box::new(SearchBot::new(&name, brain.clone()))))
}
