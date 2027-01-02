//! What the tools in `src/bin/` share: threads, a progress bar, Ctrl+C and naming bots. Only
//! built with the `lab` feature, so never into the server.

use std::ops::Range;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use clap::builder::PossibleValuesParser;
use indicatif::{ProgressBar, ProgressStyle};
use rayon::prelude::*;
use rayon::{ThreadPool, ThreadPoolBuilder};

use super::arena::Tally;
use super::bots::{MakeBot, all_names, by_name};

/// How a tool ends: an error is printed, and the tool fails.
pub fn exit(result: Result<(), String>) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

/// Takes the name of a built-in or trained bot from the command line, and lists them in `--help`.
pub fn bot_names() -> PossibleValuesParser {
    PossibleValuesParser::new(all_names().into_iter().map(|name| &*name.leak()))
}

/// The bot with a name from [`bot_names`]. Quits if it is a trained one whose file can't be read.
pub fn bot(name: &str) -> MakeBot {
    by_name(name).unwrap_or_else(|error| {
        eprintln!("{error}");
        std::process::exit(1)
    })
}

/// This many threads to play on, or one for each core but one.
pub fn thread_pool(threads: Option<usize>) -> ThreadPool {
    let all_but_one = || std::thread::available_parallelism().map_or(1, |n| n.get().saturating_sub(1).max(1));
    let threads = threads.unwrap_or_else(all_but_one);
    ThreadPoolBuilder::new().num_threads(threads).build().expect("could not start the threads")
}

/// Plays the deals with these seeds in parallel, each with `play`, and adds up the results.
pub fn play_deals(seeds: Range<u64>, play: impl Fn(u64, &mut Tally) + Sync) -> Tally {
    seeds
        .into_par_iter()
        .fold(Tally::default, |mut tally, seed| {
            play(seed, &mut tally);
            tally
        })
        .reduce(Tally::default, |mut a, b| {
            a.merge(b);
            a
        })
}

/// Counts games, from `done` to `target`. Drawn only in a terminal; elsewhere, such as in a
/// log, it is hidden.
pub fn progress_bar(done: u64, target: u64) -> ProgressBar {
    let bar = ProgressBar::new(target);
    let style =
        ProgressStyle::with_template("[{bar:30}] {human_pos}/{human_len} games  {per_sec:.0}  {eta} left  {msg}")
            .expect("the template is valid")
            .progress_chars("█░ ");
    bar.set_style(style);
    bar.set_position(done);
    bar.reset_eta();
    bar.enable_steady_tick(Duration::from_millis(200));
    bar
}

/// Prints above the progress bar when there is one.
pub fn say(progress: &ProgressBar, text: &str) {
    if progress.is_hidden() { eprintln!("{text}") } else { progress.println(text) }
}

/// Turns true at the first Ctrl+C, for the tool to end well: `ending` says how. A second one
/// quits at once.
pub fn stop_on_ctrl_c(progress: &ProgressBar, ending: &'static str) -> Arc<AtomicBool> {
    let stop = Arc::new(AtomicBool::new(false));
    let (stopping, progress) = (stop.clone(), progress.clone());
    std::thread::spawn(move || {
        let runtime =
            tokio::runtime::Builder::new_current_thread().enable_all().build().expect("could not watch for Ctrl+C");
        runtime.block_on(async {
            if tokio::signal::ctrl_c().await.is_ok() {
                stopping.store(true, Ordering::Relaxed);
                say(&progress, &format!("stopping: {ending} (Ctrl+C again quits at once)"));
            }
            if tokio::signal::ctrl_c().await.is_ok() {
                std::process::exit(130);
            }
        });
    });
    stop
}
