//! What every bot has to respect. A new bot gets one test here that calls [`check`].

use crate::ai::{
    Bot, BotView,
    bots::{RandomBot, RulesBot, ScalesFirstBot, SearchBot},
    play::{BadAnswer, Finished, play},
    sim::{Game, Rules},
};
use crate::core::game::actions::Action;

const GAMES: u64 = 100;
const MAX_TURNS: u32 = 500;

/// Plays the bot against the random one from both seats. `new` makes it from a seed.
fn check<B: Bot>(new: impl Fn(u64) -> B) {
    check_games(new, GAMES);
}

/// [`check`] with fewer games, for a slow bot.
fn check_games<B: Bot>(new: impl Fn(u64) -> B, games: u64) {
    assert!(!new(0).name().is_empty());
    for seed in 0..games {
        for seat in 0..2 {
            let game = || -> Result<(Finished, Game), BadAnswer> {
                let mut game = Game::new(seed, Rules::default());
                let (mut bot, mut random) = (new(seed), RandomBot::new(!seed));
                let bots: [&mut dyn Bot; 2] = if seat == 0 { [&mut bot, &mut random] } else { [&mut random, &mut bot] };
                Ok((play(&mut game, bots, MAX_TURNS)?, game))
            };
            let first = game().unwrap_or_else(|e| panic!("seed {seed}: {e}"));
            assert!(first == game().unwrap(), "seed {seed}, seat {seat}: the same seeds must play the same game");
        }
    }
}

#[test]
fn a_trained_bot_follows_the_contract() {
    let mut formula = crate::ai::eval::Formula::default();
    formula.weights[7..].copy_from_slice(&[0.3, -0.2, 0.1, -0.4, 0.5, 0.2, -0.1, 1.0]);
    check_games(|_| SearchBot { limit: 200, ..SearchBot::new("trained", formula.clone()) }, 20);
}

#[test]
fn a_network_bot_follows_the_contract() {
    let network = std::sync::Arc::new(crate::ai::eval::Network::new(&[8, 4], 1));
    check_games(|_| SearchBot { limit: 200, ..SearchBot::new("network", network.clone()) }, 20);
}

#[test]
fn random_bot_follows_the_contract() {
    check(RandomBot::new);
}

#[test]
fn scales_first_bot_follows_the_contract() {
    check(ScalesFirstBot::new);
}

#[test]
fn rules_bot_follows_the_contract() {
    check(|_| RulesBot);
}

#[test]
fn search_bot_follows_the_contract() {
    // Looking at fewer positions finds other moves, but plays by the same contract
    check_games(|_| SearchBot { limit: 200, ..SearchBot::default() }, 20);
}

/// Always answers with an action that is never on the list.
struct Cheater;

impl Bot for Cheater {
    fn name(&self) -> &str {
        "cheater"
    }

    fn choose(&mut self, _: &BotView, _: &[Action]) -> Action {
        Action::Draw
    }
}

#[test]
fn an_illegal_answer_stops_the_game_and_names_the_bot() {
    let error =
        play(&mut Game::new(0, Rules::default()), [&mut Cheater, &mut RandomBot::new(1)], MAX_TURNS).unwrap_err();
    assert_eq!(error, BadAnswer { bot: "cheater".into(), seat: 0, action: Action::Draw });
    assert!(error.to_string().contains("cheater"));
}
