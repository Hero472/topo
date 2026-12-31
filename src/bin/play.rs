//! `cargo play random`: you against a bot, in the terminal.
//! `cargo play scales-first random`: watch two bots play, one turn at a time.
//!
//! Runs on a computer, never on the server.

use std::io::{BufRead, Write};
use std::process::ExitCode;
use std::time::Duration;

use clap::Parser;
use clap::builder::PossibleValuesParser;
use topo::ai::bots::{all_names, by_name};
use topo::ai::play::{Outcome, play};
use topo::ai::sim::{Game, Rules};
use topo::ai::terminal::{Human, Pause, ReadLine, Shown, Table};
use topo::ai::{Bot, show};

/// Play against a bot, or watch two bots play.
///
/// With one bot you play against it; with two you watch them. Who starts depends on the deal,
/// as in a room. The seed is shown at the start and at the end: `--seed` plays that deal again.
#[derive(Parser)]
struct Args {
    /// One bot to play against, or two to watch
    #[arg(required = true, num_args = 1..=2, value_parser = PossibleValuesParser::new(bot_names()))]
    bots: Vec<String>,
    /// The deal [default: a new one each time]
    #[arg(long)]
    seed: Option<u64>,
    /// Your seat against a bot, 0 or 1
    #[arg(long, default_value_t = 0, value_parser = clap::value_parser!(u8).range(0..=1))]
    seat: u8,
    /// When watching, play on by itself, one turn every this many milliseconds, instead of
    /// waiting for Enter
    #[arg(long)]
    delay: Option<u64>,
    /// Games still going after this many turns end as unfinished
    #[arg(long, default_value_t = 2000)]
    max_turns: u32,
}

fn stdin_lines() -> ReadLine {
    Box::new(|| {
        let mut line = String::new();
        match std::io::stdin().lock().read_line(&mut line) {
            Ok(0) | Err(_) => None,
            Ok(_) => Some(line.trim_end().to_string()),
        }
    })
}

fn main() -> ExitCode {
    let args = Args::parse();
    let seed = args.seed.unwrap_or_else(|| u64::from(rand::random::<u32>()));
    let make =
        |name: &str, bot: u64| by_name(name).unwrap_or_else(|e| fail(&e))(seed.wrapping_mul(2).wrapping_add(bot));
    let table = Table::default();
    let mut game = Game::new(seed, Rules::default());
    let replay = format!("cargo play {} --seed {seed}", args.bots.join(" "));

    let (mut seats, names): ([Box<dyn Bot>; 2], [String; 2]) = match args.bots.as_slice() {
        [name] => {
            let you = usize::from(args.seat);
            println!("You against {name}, deal {seed}. Cards: A, 2 … 10, J, Q, K.");
            let human = Human {
                seat: you,
                table: table.clone(),
                read_line: stdin_lines(),
                out: Box::new(std::io::stdout()),
                opponent: name.clone(),
            };
            let bot = Shown {
                bot: make(name, 1),
                seat: 1 - you,
                table: table.clone(),
                out: Box::new(std::io::stdout()),
                show_table: false,
                pause: Pause::No,
                opponent: "you".into(),
            };
            let mut seats: [Box<dyn Bot>; 2] = [Box::new(human), Box::new(bot)];
            let mut names = ["you".to_string(), name.clone()];
            if you == 1 {
                seats.swap(0, 1);
                names.swap(0, 1);
            }
            (seats, names)
        }
        [first, second] => {
            println!("{first} (seat 0) against {second} (seat 1), deal {seed}.");
            let names = [first.clone(), second.clone()];
            let seats = [0, 1].map(|seat| -> Box<dyn Bot> {
                Box::new(Shown {
                    bot: make(&names[seat], seat as u64),
                    seat,
                    table: table.clone(),
                    out: Box::new(std::io::stdout()),
                    show_table: true,
                    pause: match args.delay {
                        Some(ms) => Pause::Every(Duration::from_millis(ms)),
                        None => Pause::Enter(stdin_lines()),
                    },
                    opponent: names[1 - seat].clone(),
                })
            });
            (seats, names)
        }
        _ => unreachable!("clap takes one or two bots"),
    };

    let [first, second] = &mut seats;
    let result = play(&mut game, [first.as_mut(), second.as_mut()], args.max_turns);
    let _ = std::io::stdout().flush();
    let finished = match result {
        Ok(finished) => finished,
        Err(_) if table.quit() => {
            println!("\nStopped. To play this deal again: {replay}");
            return ExitCode::SUCCESS;
        }
        Err(error) => {
            eprintln!("\n{error}");
            return ExitCode::FAILURE;
        }
    };

    // The end, from the person's seat, or seat 0 when watching
    let seat = if args.bots.len() == 1 { usize::from(args.seat) } else { 0 };
    println!("\n── the end ──\n{}", show::position(&game.view(seat), [&names[seat], &names[1 - seat]]));
    match finished.outcome {
        Outcome::Won(winner) if names[winner] == "you" => println!("You won!"),
        Outcome::Won(winner) => println!("{} won.", names[winner]),
        Outcome::NoMovesLeft => println!("A draw: neither player can move any more."),
        Outcome::Unfinished => println!("Stopped after {} turns, unfinished.", args.max_turns),
    }
    println!("{} turns. To play this deal again: {replay}", finished.turns);
    ExitCode::SUCCESS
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
