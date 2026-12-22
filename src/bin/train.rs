//! `cargo train hopper --games 1000000`: a bot learns by playing itself, and is saved as
//! `src/ai/models/hopper_bot.bin`. Runs on a computer, never on the server.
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
use topo::ai::eval::{FEATURES, Formula};
use topo::ai::model::{self, Model, models_dir};
use topo::ai::sim::Rules;
use topo::ai::train::{Settings, TEST_DEALS, learn, play_game};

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
    /// Starts from the weights of this trained bot, instead of the hand-picked ones.
    #[arg(long, conflicts_with = "resume")]
    from: Option<String>,
    #[arg(long, default_value_t = 0, conflicts_with = "resume")]
    seed: u64,
    /// How far each batch moves the weights.
    #[arg(long, default_value_t = Settings::default().rate, conflicts_with = "resume")]
    rate: f32,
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
        let formula = match &args.from {
            Some(from) => {
                let from_path = model::path(&dir, from);
                Model::load(&from_path).map_err(|e| format!("can't start from {}: {e}", from_path.display()))?.formula
            }
            None => Formula::default(),
        };
        let settings = Settings {
            seed: args.seed,
            rate: args.rate,
            explore: args.explore.clamp(0.0, 1.0),
            limit: args.limit.max(1),
            batch: args.batch.max(1),
            ..Settings::default()
        };
        let model = Model { formula, settings, games: 0, target: args.games.unwrap_or(DEFAULT_GAMES) };
        model.save(&path).map_err(|e| format!("can't save {}: {e}", path.display()))?;
        fs::write(&csv, csv_header()).map_err(|e| format!("can't write {}: {e}", csv.display()))?;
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
        "{name}: games {} to {} on {threads} threads, saved to {}",
        thousands(model.games), thousands(model.target), path.display()
    ));

    let start = Instant::now();
    let check = |model: &Model, progress: &ProgressBar| -> Result<(), String> {
        let score = pool.install(|| against_rules(&model.formula, args.test_games));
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
        let (formula, settings) = (&model.formula, &model.settings);
        let changes: Vec<_> = pool.install(|| games.clone().into_par_iter().map(|game| play_game(formula, settings, game)).collect());
        learn(&mut model.formula, &model.settings, changes);
        model.games = games.end;
        progress.set_position(model.games);
        if !model.formula.weights.iter().chain([&model.formula.bias]).all(|w| w.is_finite()) {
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
    println!("weights {:?}, bias {}", model.formula.weights, model.formula.bias);
    println!("to play it: cargo play {name}   to compare it: cargo arena {name} search");
    Ok(())
}

/// How the bot does against `rules`, on the same deals every time, none used for training.
fn against_rules(formula: &Formula, games: u64) -> Option<Score> {
    if games == 0 {
        return None;
    }
    let formula = formula.clone();
    let arena = Arena {
        bots: [Box::new(move |_| Box::new(SearchBot::new("trained", formula.clone()))), Box::new(|_| Box::new(RulesBot))],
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

fn csv_header() -> String {
    let weights: Vec<String> = (0..FEATURES).map(|i| format!("w{i}")).collect();
    format!("games,seconds,share_vs_rules,margin,{},bias\n", weights.join(","))
}

/// One line of the progress CSV. `seconds` counts from the start of this run.
fn append(csv: &Path, model: &Model, took: Duration, score: Option<Score>) -> std::io::Result<()> {
    let (share, margin) = score.map_or((String::new(), String::new()), |s| (s.share.to_string(), s.margin.to_string()));
    let weights: Vec<String> = model.formula.weights.iter().map(f32::to_string).collect();
    let mut file = OpenOptions::new().create(true).append(true).open(csv)?;
    writeln!(file, "{},{:.0},{share},{margin},{},{}", model.games, took.as_secs_f64(), weights.join(","), model.formula.bias)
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
