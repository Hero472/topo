use crate::ai::bots::built_in;
use crate::ai::eval::Brain;
use crate::ai::ladder::{self, BotChoice};
use crate::ai::model::Model;

#[test]
fn every_trained_level_is_a_network_without_its_training_history() {
    for level in BotChoice::all_trained() {
        let model =
            Model::from_bytes(level.trained().unwrap().bytes).unwrap_or_else(|e| panic!("{}: {e}", level.name()));
        assert!(matches!(model.brain, Brain::Network(_)), "{} is a network", level.name());
        assert!(
            model.adam.is_none(),
            "{}: put it there with `cargo ladder`, which leaves Adam's history out",
            level.name()
        );
    }
    ladder::load_all();
}

/// Stops stand-in or barely trained files from reaching the site.
#[test]
fn every_trained_level_is_really_trained() {
    for level in BotChoice::all_trained() {
        let model = Model::from_bytes(level.trained().unwrap().bytes).unwrap();
        assert!(
            model.games >= 10_000,
            "{} has played only {} training games: put a real bot there with `cargo ladder <bot> {}`",
            level.name(),
            model.games,
            level.name()
        );
    }
}

#[test]
fn levels_go_up_and_tools_know_the_trained_ones_by_name() {
    assert_eq!(BotChoice::ALL.map(BotChoice::level), [1, 2, 3, 4]);
    assert_eq!(BotChoice::all_trained().collect::<Vec<_>>(), [BotChoice::Joule, BotChoice::Winston]);
    assert_eq!(built_in().collect::<Vec<_>>(), ["random", "scales-first", "rules", "search", "joule", "winston"]);
}

#[test]
fn each_level_plays_as_the_bot_it_stands_for() {
    assert_eq!(BotChoice::ALL.map(|level| level.make().name().to_string()), ["rules", "search", "joule", "winston"]);
}
