//! `cargo arena scales-first random --games 10000`: plays two bots against each other and says
//! whether one is really better. Runs on a computer, never on the server.
//!
//! Ctrl+C stops it early: the games in progress finish and the results so far are shown.

use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use clap::Parser;
use clap::builder::PossibleValuesParser;
use indicatif::{ProgressBar, ProgressStyle};
use rayon::prelude::*;
use topo::ai::arena::{Arena, DealError, Tally, thousands};
use topo::ai::bots::{all_names, by_name};
use topo::ai::sim::Rules;

/// Plays two bots against each other and says whether one is really better.
///
/// Each deal is played twice, with the bots in swapped seats. The same options always play
/// the same games.
#[derive(Parser)]
struct Args {
    #[arg(value_parser = PossibleValuesParser::new(bot_names()))]
    first: String,
    #[arg(value_parser = PossibleValuesParser::new(bot_names()))]
    second: String,
    /// How many games, two per deal. An odd number is rounded up.
    #[arg(long, default_value_t = 10_000)]
    games: u64,
    /// The first deal's seed. The deals are seed, seed + 1, and so on.
    #[arg(long, default_value_t = 0)]
    seed: u64,
    /// Games still going after this many turns end as unfinished.
    #[arg(long, default_value_t = 2000)]
    max_turns: u32,
    /// Threads to play on [default: all cores but one]
    #[arg(long)]
    threads: Option<usize>,
}

fn main() -> ExitCode {
    let args = Args::parse();
    if args.games == 0 {
        eprintln!("--games must be at least 1");
        return ExitCode::FAILURE;
    }
    let deals = args.games.div_ceil(2);
    let names = [args.first.as_str(), args.second.as_str()];
    let arena = Arena {
        bots: names.map(|name| by_name(name).unwrap_or_else(|e| fail(&e))),
        rules: Rules::default(),
        max_turns: args.max_turns,
    };
    let threads = args
        .threads
        .unwrap_or_else(|| std::thread::available_parallelism().map_or(1, |n| n.get().saturating_sub(1).max(1)));
    let pool = rayon::ThreadPoolBuilder::new().num_threads(threads).build().expect("could not start the threads");

    let progress = progress_bar(deals * 2);
    let stop = Arc::new(AtomicBool::new(false));
    stop_on_ctrl_c(stop.clone(), progress.clone());
    let lines = progress.is_hidden().then(|| print_progress_every_10s(progress.clone()));
    let error: Mutex<Option<DealError>> = Mutex::new(None);

    say(&progress, &format!("{} vs {}: {} games on {threads} threads", names[0], names[1], thousands(deals * 2)));
    let start = Instant::now();
    let tally = pool.install(|| {
        (args.seed..args.seed + deals)
            .into_par_iter()
            .fold(Tally::default, |mut tally, seed| {
                if stop.load(Ordering::Relaxed) {
                    return tally;
                }
                match arena.play_deal(seed, &mut tally) {
                    Ok(()) => progress.inc(2),
                    Err(e) => {
                        stop.store(true, Ordering::Relaxed);
                        let mut first = error.lock().unwrap();
                        // The lowest seed, so the same bug always reports the same deal
                        if first.as_ref().is_none_or(|first| e.seed < first.seed) {
                            *first = Some(e);
                        }
                    }
                }
                tally
            })
            .reduce(Tally::default, |mut a, b| {
                a.merge(b);
                a
            })
    });
    let took = start.elapsed();
    progress.finish_and_clear();
    drop(lines);

    if let Some(error) = error.into_inner().unwrap() {
        eprintln!("stopped: {error}");
        eprintln!("to play that deal again: cargo arena {} {} --seed {} --games 2", names[0], names[1], error.seed);
        return ExitCode::FAILURE;
    }
    if tally.deals < deals {
        println!("stopped early: {} of {} games played", thousands(tally.games()), thousands(deals * 2));
    }
    println!(
        "{} games in {:.1} s ({} games/s)",
        thousands(tally.games()),
        took.as_secs_f64(),
        thousands((tally.games() as f64 / took.as_secs_f64().max(1e-9)) as u64)
    );
    print!("{}", tally.report(names));
    ExitCode::SUCCESS
}

/// Drawn only in a terminal; elsewhere, such as in a log, it is hidden.
fn progress_bar(games: u64) -> ProgressBar {
    let bar = ProgressBar::new(games);
    let style = ProgressStyle::with_template("[{bar:30}] {human_pos}/{human_len} games  {per_sec:.0}  {eta} left")
        .expect("the template is valid")
        .progress_chars("█░ ");
    bar.set_style(style);
    bar.enable_steady_tick(Duration::from_millis(200));
    bar
}

/// Prints above the progress bar when there is one.
fn say(progress: &ProgressBar, text: &str) {
    if progress.is_hidden() { eprintln!("{text}") } else { progress.println(text) }
}

/// Without a terminal there is no bar, so a line every 10 seconds says how far it got. It
/// stops when the returned sender is dropped.
fn print_progress_every_10s(progress: ProgressBar) -> mpsc::Sender<()> {
    let (done, wait) = mpsc::channel::<()>();
    std::thread::spawn(move || {
        while let Err(mpsc::RecvTimeoutError::Timeout) = wait.recv_timeout(Duration::from_secs(10)) {
            let total = progress.length().unwrap_or(0);
            eprintln!("{} / {} games", thousands(progress.position()), thousands(total));
        }
    });
    done
}

/// The first Ctrl+C lets the games in progress finish; a second one quits at once.
fn stop_on_ctrl_c(stop: Arc<AtomicBool>, progress: ProgressBar) {
    std::thread::spawn(move || {
        let runtime =
            tokio::runtime::Builder::new_current_thread().enable_all().build().expect("could not watch for Ctrl+C");
        runtime.block_on(async {
            if tokio::signal::ctrl_c().await.is_ok() {
                stop.store(true, Ordering::Relaxed);
                say(&progress, "stopping: finishing the games in progress (Ctrl+C again quits at once)");
            }
            if tokio::signal::ctrl_c().await.is_ok() {
                std::process::exit(130);
            }
        });
    });
}

/// The built-in bots and the trained ones, for clap to check and list.
fn bot_names() -> Vec<&'static str> {
    all_names().into_iter().map(|name| &*name.leak()).collect()
}

/// For a trained bot whose file can't be read.
fn fail(error: &str) -> ! {
    eprintln!("{error}");
    std::process::exit(1)
}
