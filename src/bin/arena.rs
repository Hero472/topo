//! `cargo arena scales-first random --games 10000`: plays two bots against each other and says
//! whether one is really better. Runs on a computer, never on the server.
//!
//! Ctrl+C stops it early: the games in progress finish and the results so far are shown.

use std::process::ExitCode;
use std::sync::atomic::Ordering;
use std::sync::{Mutex, mpsc};
use std::time::{Duration, Instant};

use clap::Parser;
use indicatif::ProgressBar;
use topo::ai::arena::{Arena, DealError, thousands};
use topo::ai::lab;
use topo::ai::sim::Rules;

/// Plays two bots against each other and says whether one is really better.
///
/// Each deal is played twice, with the bots in swapped seats. The same options always play
/// the same games.
#[derive(Parser)]
struct Args {
    #[arg(value_parser = lab::bot_names())]
    first: String,
    #[arg(value_parser = lab::bot_names())]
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
    let arena = Arena { bots: names.map(lab::bot), rules: Rules::default(), max_turns: args.max_turns };
    let pool = lab::thread_pool(args.threads);
    let threads = pool.current_num_threads();

    let progress = lab::progress_bar(0, deals * 2);
    let stop = lab::stop_on_ctrl_c(&progress, "finishing the games in progress");
    let lines = progress.is_hidden().then(|| print_progress_every_10s(progress.clone()));
    let error: Mutex<Option<DealError>> = Mutex::new(None);

    lab::say(&progress, &format!("{} vs {}: {} games on {threads} threads", names[0], names[1], thousands(deals * 2)));
    let start = Instant::now();
    let tally = pool.install(|| {
        lab::play_deals(args.seed..args.seed + deals, |seed, tally| {
            if stop.load(Ordering::Relaxed) {
                return;
            }
            match arena.play_deal(seed, tally) {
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
