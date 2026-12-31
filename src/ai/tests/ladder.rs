use crate::ai::bots::by_name;
use crate::ai::eval::Brain;
use crate::ai::ladder::{self, Trained};
use crate::ai::model::Model;

#[test]
fn every_trained_level_is_a_network_without_its_training_history() {
    for level in Trained::ALL {
        let model = Model::from_bytes(level.bytes()).unwrap_or_else(|e| panic!("{}: {e}", level.name()));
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
    for level in Trained::ALL {
        let model = Model::from_bytes(level.bytes()).unwrap();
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
fn levels_go_up_and_tools_know_them_by_name() {
    assert_eq!(Trained::ALL.map(Trained::level), [3, 4]);
    for level in Trained::ALL {
        assert_eq!(Trained::from_name(level.name()), Some(level));
        assert!(by_name(level.name()).is_ok(), "{}", level.name());
    }
    assert_eq!(Trained::from_name("rules"), None);
}
