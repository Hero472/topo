//! `cargo ladder net-128-64-v1 winston`: puts a trained bot on the site's ladder. Runs on a
//! computer, never on the server.
//!
//! It copies the bot from `src/ai/models/` into `src/ai/ladder/`, without what only training
//! needs (Adam's history), so the file the server carries is about a third as big. The site
//! plays it once the server is built again and deployed.

use std::process::ExitCode;

use clap::Parser;
use clap::builder::PossibleValuesParser;
use topo::ai::ladder::{self, BotChoice};
use topo::ai::model::{self, Model, models_dir};

/// Puts a trained bot on the site's ladder, in a level's place.
#[derive(Parser)]
struct Args {
    /// The trained bot, from src/ai/models/.
    bot: String,
    /// The level it plays as: joule is Level 3, winston Level 4.
    #[arg(value_parser = PossibleValuesParser::new(BotChoice::all_trained().map(BotChoice::name)))]
    level: String,
}

fn main() -> ExitCode {
    let args = Args::parse();
    let level = BotChoice::all_trained().find(|level| level.name() == args.level).expect("clap checks the level");
    if !model::is_valid_name(&args.bot) {
        eprintln!("{:?} can't name a trained bot: use lowercase letters, digits, - and _", args.bot);
        return ExitCode::FAILURE;
    }
    let from = model::path(&models_dir(), &args.bot);
    let mut bot = match Model::load(&from) {
        Ok(bot) => bot,
        Err(e) => {
            eprintln!("can't read {}: {e}", from.display());
            return ExitCode::FAILURE;
        }
    };
    bot.adam = None;
    let to = ladder::path(&ladder::dir(), level);
    if let Err(e) = bot.save(&to) {
        eprintln!("can't write {}: {e}", to.display());
        return ExitCode::FAILURE;
    }
    let size = std::fs::metadata(&to).map_or(0, |m| m.len());
    println!(
        "{} ({}, {} games) is now {} at Level {}: {} ({} KB). Build and deploy the server to play it on the site.",
        args.bot,
        bot.brain.describe(),
        bot.games,
        args.level,
        level.level(),
        to.display(),
        size / 1024,
    );
    ExitCode::SUCCESS
}
