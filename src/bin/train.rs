//! `cargo train hopper --games 1000000`: a bot learns by playing itself, and is saved as
//! `src/ai/models/hopper_bot.bin`. Runs on a computer, never on the server.
//!
//! Without `--layers` it learns the 15 weights of a formula; `cargo train net-64-32 --layers 64,32`
//! trains a neural network with those hidden layers instead.
//!
//! Ctrl+C stops it and saves; `cargo train hopper --resume` goes on from there, and ends with
//! the same bot as a run that never stopped. It also saves every minute, and writes how it is
//! doing to `src/ai/models/hopper_progress.csv`.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use clap::Parser;
use indicatif::{ProgressBar, ProgressStyle};
use rayon::prelude::*;
use topo::ai::arena::{Arena, Score, Tally, thousands};
use topo::ai::bots::{NAMES, RulesBot, SearchBot};
use topo::ai::eval::{Brain, FEATURES, Formula, Network};
use topo::ai::model::{self, Model, models_dir};
use topo::ai::sim::Rules;
use topo::ai::train::{Learner, NETWORK_RATE, Settings, TEST_DEALS, learn, play_game};

/// A bot learns by playing itself, and is saved in src/ai/models/.
///
/// The same options always train the same bot, on any number of threads.
#[derive(Parser)]
struct Args {
    /// The new bot's name: lowercase letters, digits, - and _.
    name: String,
    /// How many games it plays in all. With --resume, a bigger number trains it further.
    #[arg(long)]
    games: Option<u64>,
    /// Goes on with a bot that was stopped, with the settings it started with.
    #[arg(long)]
    resume: bool,
    /// A neural network with these hidden layer sizes, such as 64,32, instead of a formula.
    #[arg(long, value_delimiter = ',', num_args = 1.., conflicts_with = "resume")]
    layers: Option<Vec<usize>>,
    /// Starts from the weights of this trained bot, instead of the hand-picked (formula) or
    /// random (network) ones. With --layers, it must have the same layers.
    #[arg(long, conflicts_with = "resume")]
    from: Option<String>,
    /// Picks the training deals, and a network's starting weights.
    #[arg(long, default_value_t = 0, conflicts_with = "resume")]
    seed: u64,
    /// How far each batch moves the weights [default: 0.5 for a formula, 0.01 for a network]
    #[arg(long, conflicts_with = "resume")]
    rate: Option<f32>,
    /// How often it plays a random move, to try moves it doesn't like yet: 0 to 1.
    #[arg(long, default_value_t = Settings::default().explore, conflicts_with = "resume")]
    explore: f32,
    /// Positions each training move may look at. Played games always look at 4000.
    #[arg(long, default_value_t = Settings::default().limit, conflicts_with = "resume")]
    limit: u32,
    /// Games played before the weights change.
    #[arg(long, default_value_t = Settings::default().batch, conflicts_with = "resume")]
    batch: u64,
    /// Games against `rules` each check, on deals never used for training. 0 skips them.
    #[arg(long, default_value_t = 400)]
    test_games: u64,
    /// Threads to play on [default: all cores but one]
    #[arg(long)]
    threads: Option<usize>,
}

const DEFAULT_GAMES: u64 = 1_000_000;
const SAVE_EVERY: Duration = Duration::from_secs(60);

fn main() -> ExitCode {
    match run(Args::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: Args) -> Result<(), String> {
    let name = args.name.as_str();
    if !model::is_valid_name(name) {
        return Err(format!("{name:?} can't be a bot's name: use lowercase letters, digits, - and _"));
    }
    if NAMES.contains(&name) {
        return Err(format!("{name:?} is a bot written in code: pick another name"));
    }
    let dir = models_dir();
    let path = model::path(&dir, name);
    let csv = dir.join(format!("{name}_progress.csv"));
    let mut model = if args.resume {
        let mut model = Model::load(&path).map_err(|e| format!("can't resume {}: {e}", path.display()))?;
        model.target = args.games.unwrap_or(model.target);
        model
    } else {
        if path.exists() {
            return Err(format!("{} already exists: --resume goes on with it, or pick another name", path.display()));
        }
        let brain = starting_brain(&args, &dir)?;
        let default_rate = match brain {
            Brain::Formula(_) => Settings::default().rate,
            Brain::Network(_) => NETWORK_RATE,
        };
        let settings = Settings {
            seed: args.seed,
            rate: args.rate.unwrap_or(default_rate),
            explore: args.explore.clamp(0.0, 1.0),
            limit: args.limit.max(1),
            batch: args.batch.max(1),
            ..Settings::default()
        };
        let model = Model { brain, settings, games: 0, target: args.games.unwrap_or(DEFAULT_GAMES) };
        model.save(&path).map_err(|e| format!("can't save {}: {e}", path.display()))?;
        fs::write(&csv, csv_header(&model.brain)).map_err(|e| format!("can't write {}: {e}", csv.display()))?;
        model
    };
    if model.games >= model.target {
        println!("{name} has already played {} games: --games with a bigger number trains it further", thousands(model.games));
        return Ok(());
    }

    let threads = args.threads.unwrap_or_else(|| std::thread::available_parallelism().map_or(1, |n| n.get().saturating_sub(1).max(1)));
    let pool = rayon::ThreadPoolBuilder::new().num_threads(threads).build().expect("could not start the threads");
    let progress = progress_bar(model.games, model.target);
    let stop = Arc::new(AtomicBool::new(false));
    stop_on_ctrl_c(stop.clone(), progress.clone());
    say(&progress, &format!(
        "{name} ({}): games {} to {} on {threads} threads, saved to {}",
        model.brain.describe(), thousands(model.games), thousands(model.target), path.display()
    ));

    let start = Instant::now();
    let check = |model: &Model, progress: &ProgressBar| -> Result<(), String> {
        let score = pool.install(|| against_rules(&model.brain, args.test_games));
        if let Some(score) = score {
            progress.set_message(format!("{:.1}% ± {:.1}% vs rules", score.share * 100.0, score.margin * 100.0));
        }
        model.save(&path).map_err(|e| format!("can't save {}: {e}", path.display()))?;
        append(&csv, model, start.elapsed(), score).map_err(|e| format!("can't write {}: {e}", csv.display()))
    };
    if model.games == 0 {
        check(&model, &progress)?;
    }
    let mut saved = Instant::now();
    for games in topo::ai::train::batches(model.games, model.target, model.settings.batch) {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        match &mut model.brain {
            Brain::Formula(formula) => pool.install(|| train_batch(formula, &model.settings, games.clone())),
            Brain::Network(network) => pool.install(|| train_batch(network, &model.settings, games.clone())),
        }
        model.games = games.end;
        progress.set_position(model.games);
        if !model.brain.is_finite() {
            return Err(format!("the weights blew up after {} games: try a smaller --rate", thousands(model.games)));
        }
        if saved.elapsed() >= SAVE_EVERY {
            check(&model, &progress)?;
            saved = Instant::now();
        }
    }
    check(&model, &progress)?;
    progress.finish_and_clear();

    if model.games < model.target {
        println!("stopped and saved after {} of {} games: `cargo train {name} --resume` goes on", thousands(model.games), thousands(model.target));
    } else {
        println!("done: {} games, saved to {}", thousands(model.games), path.display());
    }
    if let Brain::Formula(formula) = &model.brain {
        println!("weights {:?}, bias {}", formula.weights, formula.bias);
    }
    println!("to play it: cargo play {name}   to compare it: cargo arena {name} search");
    Ok(())
}

/// What a new bot starts with: `--from`'s weights, else a new network for `--layers`, else
/// the hand-picked formula.
fn starting_brain(args: &Args, dir: &Path) -> Result<Brain, String> {
    let Some(from) = &args.from else {
        return Ok(match &args.layers {
            Some(layers) => {
                if layers.is_empty() || layers.iter().any(|&size| !(1..=4096).contains(&size)) || layers.len() > 16 {
                    return Err("--layers takes up to 16 sizes from 1 to 4096, such as 64,32".into());
                }
                Brain::Network(Network::new(layers, args.seed))
            }
            None => Brain::Formula(Formula::default()),
        });
    };
    let from_path = model::path(dir, from);
    let brain = Model::load(&from_path).map_err(|e| format!("can't start from {}: {e}", from_path.display()))?.brain;
    let fits = match (&args.layers, &brain) {
        (None, _) => true,
        (Some(layers), Brain::Network(network)) => network.hidden() == *layers,
        (Some(_), Brain::Formula(_)) => false,
    };
    if !fits {
        return Err(format!("{from} is a {}, not the layers --layers asks for", brain.describe()));
    }
    Ok(brain)
}

/// Plays one batch of games in parallel, then learns from them.
fn train_batch<L: Learner>(learner: &mut L, settings: &Settings, games: std::ops::Range<u64>) {
    let playing = &*learner;
    let changes: Vec<_> = games.into_par_iter().map(|game| play_game(playing, settings, game)).collect();
    learn(learner, settings, changes);
}

/// How the bot does against `rules`, on the same deals every time, none used for training.
fn against_rules(brain: &Brain, games: u64) -> Option<Score> {
    if games == 0 {
        return None;
    }
    let brain = Arc::new(brain.clone());
    let arena = Arena {
        bots: [Box::new(move |_| Box::new(SearchBot::new("trained", brain.clone()))), Box::new(|_| Box::new(RulesBot))],
        rules: Rules::default(),
        max_turns: 2000,
    };
    let tally = (TEST_DEALS..TEST_DEALS + games.div_ceil(2))
        .into_par_iter()
        .fold(Tally::default, |mut tally, seed| {
            arena.play_deal(seed, &mut tally).expect("both bots only answer with legal actions");
            tally
        })
        .reduce(Tally::default, |mut a, b| {
            a.merge(b);
            a
        });
    tally.score()
}

/// A formula's weights are written down too; a network has too many.
fn csv_header(brain: &Brain) -> String {
    match brain {
        Brain::Formula(_) => {
            let weights: Vec<String> = (0..FEATURES).map(|i| format!("w{i}")).collect();
            format!("games,seconds,share_vs_rules,margin,{},bias\n", weights.join(","))
        }
        Brain::Network(_) => "games,seconds,share_vs_rules,margin\n".into(),
    }
}

/// One line of the progress CSV. `seconds` counts from the start of this run.
fn append(csv: &Path, model: &Model, took: Duration, score: Option<Score>) -> std::io::Result<()> {
    let (share, margin) = score.map_or((String::new(), String::new()), |s| (s.share.to_string(), s.margin.to_string()));
    let mut file = OpenOptions::new().create(true).append(true).open(csv)?;
    write!(file, "{},{:.0},{share},{margin}", model.games, took.as_secs_f64())?;
    if let Brain::Formula(formula) = &model.brain {
        let weights: Vec<String> = formula.weights.iter().map(f32::to_string).collect();
        write!(file, ",{},{}", weights.join(","), formula.bias)?;
    }
    writeln!(file)
}

/// Drawn only in a terminal; elsewhere, such as in a log, it is hidden.
fn progress_bar(done: u64, target: u64) -> ProgressBar {
    let bar = ProgressBar::new(target);
    let style = ProgressStyle::with_template("[{bar:30}] {human_pos}/{human_len} games  {per_sec:.0}  {eta} left  {msg}")
        .expect("the template is valid")
        .progress_chars("█░ ");
    bar.set_style(style);
    bar.set_position(done);
    bar.reset_eta();
    bar.enable_steady_tick(Duration::from_millis(200));
    bar
}

/// Prints above the progress bar when there is one.
fn say(progress: &ProgressBar, text: &str) {
    if progress.is_hidden() { eprintln!("{text}") } else { progress.println(text) }
}

/// The first Ctrl+C finishes the batch in progress and saves; a second one quits at once,
/// keeping the last save.
fn stop_on_ctrl_c(stop: Arc<AtomicBool>, progress: ProgressBar) {
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("could not watch for Ctrl+C");
        runtime.block_on(async {
            if tokio::signal::ctrl_c().await.is_ok() {
                stop.store(true, Ordering::Relaxed);
                say(&progress, "stopping: finishing this batch, then saving (Ctrl+C again quits at once)");
            }
            if tokio::signal::ctrl_c().await.is_ok() {
                std::process::exit(130);
            }
        });
    });
}
