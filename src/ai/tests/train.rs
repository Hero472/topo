use std::path::PathBuf;

use crate::ai::arena::{Arena, Tally};
use crate::ai::bots::{RulesBot, SearchBot, all_names_in, built_in, by_name_in};
use crate::ai::eval::{Brain, FEATURES, Formula};
use crate::ai::model::{self, LoadError, Model, checksum};
use crate::ai::sim::Rules;
use crate::ai::train::{Change, Learner, Settings, TEST_DEALS, batches, deal_seed, learn, play_game};

/// Small and quick enough for an unoptimized test build.
pub(super) fn quick() -> Settings {
    Settings { limit: 20, max_turns: 200, batch: 4, ..Settings::default() }
}

/// Trains on these games, one at a time.
pub(super) fn train<L: Learner>(learner: &mut L, settings: &Settings, from: u64, to: u64) {
    for games in batches(from, to, settings.batch) {
        let changes: Vec<Change<L>> = games.map(|game| play_game(&*learner, settings, game)).collect();
        learn(learner, settings, changes);
    }
}

fn only(i: usize) -> [f32; FEATURES] {
    let mut features = [0.0; FEATURES];
    features[i] = 1.0;
    features
}

#[test]
fn it_learns_what_wins_and_what_loses() {
    // Positions with count 0 are always won, those with count 1 always lost
    let mut formula = Formula { weights: [0.0; FEATURES], bias: 0.0 };
    let settings = Settings { rate: 1.0, ..Settings::default() };
    for _ in 0..300 {
        let mut change = Change::new(&formula);
        change.learn(&formula, &[only(0)], Some(1.0));
        change.learn(&formula, &[only(1)], Some(0.0));
        learn(&mut formula, &settings, [change]);
    }
    assert!(formula.win_chance(&only(0)) > 0.9, "{formula:?}");
    assert!(formula.win_chance(&only(1)) < 0.1, "{formula:?}");
}

#[test]
fn a_position_learns_from_the_next_one() {
    // Only the last position meets the result; the first one is pulled toward the second
    let formula = Formula { weights: [0.0; FEATURES], bias: 0.0 };
    let mut change = Change::new(&formula);
    change.learn(&formula, &[only(0), only(1)], Some(1.0));
    assert_eq!(change.positions, 2);
    assert_eq!(change.sums[0], 0.0, "both are at ½, so the first has nothing to learn");
    assert_eq!(change.sums[1], 0.5);

    let mut unfinished = Change::new(&formula);
    unfinished.learn(&formula, &[only(0), only(1)], None);
    assert_eq!(unfinished.positions, 1, "an unfinished game teaches nothing at the end");
}

/// A formula that gives positions [`only`] 0, 1 and 2 different chances.
fn three_chances() -> Formula {
    let mut weights = [0.0; FEATURES];
    weights[..3].copy_from_slice(&[0.5, -0.5, 1.0]);
    Formula { weights, bias: 0.0 }
}

/// Three positions with different chances, and what `lambda` teaches each one.
fn sums_with(lambda: f32, result: Option<f32>) -> (Change<Formula>, [f32; 3]) {
    let formula = three_chances();
    let positions = [only(0), only(1), only(2)];
    let chances = positions.map(|position| formula.win_chance(&position));
    let mut change = Change::new(&formula);
    change.learn_with(&formula, &positions, result, lambda);
    (change, chances)
}

fn close(a: f32, b: f32) -> bool {
    (a - b).abs() < 1e-6
}

#[test]
fn lambda_mixes_every_later_position_into_the_targets() {
    // λ = 0: the next position only, as plain TD
    let (change, [v0, v1, v2]) = sums_with(0.0, Some(1.0));
    let formula = three_chances();
    let mut plain = Change::new(&formula);
    plain.learn(&formula, &[only(0), only(1), only(2)], Some(1.0));
    assert_eq!(change, plain, "learn is λ = 0");
    assert_eq!(change.sums[..3], [v1 - v0, v2 - v1, 1.0 - v2]);
    // λ = 1: the result for every position
    let (change, [v0, v1, v2]) = sums_with(1.0, Some(1.0));
    assert!(close(change.sums[0], 1.0 - v0) && close(change.sums[1], 1.0 - v1) && close(change.sums[2], 1.0 - v2));
    // λ = ½, worked by hand from the end
    let (change, [v0, v1, v2]) = sums_with(0.5, Some(1.0));
    let g2 = 1.0;
    let g1 = 0.5 * v2 + 0.5 * g2;
    let g0 = 0.5 * v1 + 0.5 * g1;
    assert!(close(change.sums[0], g0 - v0) && close(change.sums[1], g1 - v1) && close(change.sums[2], g2 - v2));
    assert_eq!(change.positions, 3);
}

#[test]
fn an_unfinished_game_with_lambda_learns_toward_its_last_chance() {
    let (change, [v0, v1, v2]) = sums_with(0.5, None);
    assert_eq!(change.positions, 2, "the last position has nothing to learn toward");
    assert!(close(change.sums[1], v2 - v1));
    assert!(close(change.sums[0], 0.5 * v1 + 0.5 * v2 - v0));
    assert_eq!(change.sums[2], 0.0);
}

#[test]
fn stopping_and_going_on_with_lambda_trains_the_same_bot() {
    let settings = Settings { lambda: 0.7, ..quick() };
    let mut straight = Formula::default();
    train(&mut straight, &settings, 0, 8);

    let mut stopped = Formula::default();
    train(&mut stopped, &settings, 0, 4);
    let saved = Model { brain: stopped.into(), settings, games: 4, target: 8, adam: None }.to_bytes();
    assert_eq!(saved[8..10], [4, 0], "format 4 holds λ");
    let mut resumed = Model::from_bytes(&saved).unwrap();
    assert_eq!(resumed.settings.lambda, 0.7);
    let Brain::Formula(formula) = &mut resumed.brain else { panic!("it was a formula") };
    train(formula, &resumed.settings, 4, 8);

    assert_eq!(*formula, straight);
    let mut plain = Formula::default();
    train(&mut plain, &quick(), 0, 8);
    assert_ne!(straight, plain, "λ must change what it learns");
}

#[test]
fn batches_start_at_multiples_of_the_batch_size() {
    let all = |from, to| batches(from, to, 4).collect::<Vec<_>>();
    assert_eq!(all(0, 10), [0..4, 4..8, 8..10]);
    assert_eq!(all(4, 10), [4..8, 8..10]);
    assert_eq!(all(10, 15), [10..12, 12..15]);
    assert!(all(5, 5).is_empty());
}

#[test]
fn stopping_and_going_on_trains_the_same_bot() {
    let settings = quick();
    let mut straight = Formula::default();
    train(&mut straight, &settings, 0, 8);

    let mut stopped = Formula::default();
    train(&mut stopped, &settings, 0, 4);
    let saved = Model { brain: stopped.into(), settings, games: 4, target: 8, adam: None }.to_bytes();
    let mut resumed = Model::from_bytes(&saved).unwrap();
    let Brain::Formula(formula) = &mut resumed.brain else { panic!("it was a formula") };
    train(formula, &resumed.settings, 4, 8);

    assert_eq!(*formula, straight);
    assert_ne!(straight, Formula::default(), "the weights must have moved");
}

#[test]
fn threads_dont_change_what_it_learns() {
    let settings = quick();
    let formula = Formula::default();
    let one: Vec<Change<Formula>> = (0..8).map(|game| play_game(&formula, &settings, game)).collect();
    let four: Vec<Change<Formula>> = std::thread::scope(|scope| {
        let threads: Vec<_> = [0..2, 2..4, 4..6, 6..8]
            .map(|games| scope.spawn(|| games.map(|game| play_game(&formula, &settings, game)).collect::<Vec<_>>()))
            .into_iter()
            .collect();
        threads.into_iter().flat_map(|thread| thread.join().unwrap()).collect()
    });
    assert_eq!(one, four);
}

#[test]
fn training_never_plays_the_test_deals() {
    // Measuring a bot on deals it trained on would flatter it
    for seed in [0, 1, u64::MAX] {
        let settings = Settings { seed, ..Settings::default() };
        assert!((0..10_000).all(|game| deal_seed(&settings, game) < TEST_DEALS));
    }
    let deals: std::collections::HashSet<u64> = (0..10_000).map(|game| deal_seed(&Settings::default(), game)).collect();
    assert_eq!(deals.len(), 10_000, "each game its own deal");
}

pub(super) fn sample() -> Model {
    let mut formula = Formula::default();
    formula.weights[14] = 0.25;
    formula.bias = -1.5;
    Model {
        brain: formula.into(),
        settings: Settings { seed: 7, ..quick() },
        games: 1234,
        target: 1_000_000,
        adam: None,
    }
}

#[test]
fn a_saved_bot_loads_the_same() {
    let model = sample();
    assert_eq!(Model::from_bytes(&model.to_bytes()).unwrap(), model);
}

#[test]
fn a_damaged_file_is_refused() {
    let bytes = sample().to_bytes();
    let mut changed = bytes.clone();
    changed[30] ^= 1;
    assert!(matches!(Model::from_bytes(&changed), Err(LoadError::Damaged)));
    assert!(matches!(Model::from_bytes(&bytes[..bytes.len() - 1]), Err(LoadError::Damaged)));
    assert!(matches!(Model::from_bytes(&bytes[..10]), Err(LoadError::Damaged)));
    assert!(matches!(Model::from_bytes(b"hello"), Err(LoadError::NotABot)));
    assert!(matches!(Model::from_bytes(&[]), Err(LoadError::NotABot)));
}

#[test]
fn a_file_with_other_counts_is_refused() {
    let mut bytes = sample().to_bytes();
    bytes.truncate(bytes.len() - 4);
    bytes[11] = bytes[11].wrapping_add(1); // the counts' version
    bytes.extend(checksum(&bytes).to_le_bytes());
    let error = Model::from_bytes(&bytes).unwrap_err();
    assert!(matches!(error, LoadError::Mismatch(_)), "{error}");
}

/// A folder of its own under the system's temporary one, emptied first.
pub(super) fn temporary(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("topo-test-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

#[test]
fn trained_bots_are_found_by_name() {
    let dir = temporary("models");
    sample().save(&model::path(&dir, "hopper")).unwrap();
    std::fs::write(model::path(&dir, "broken"), b"not a bot").unwrap();

    assert_eq!(all_names_in(&dir)[built_in().count()..], ["broken", "hopper"]);
    assert_eq!(by_name_in(&dir, "hopper").unwrap()(0).name(), "hopper");
    assert!(by_name_in(&dir, "broken").err().unwrap().contains("not a bot file"));
    assert!(by_name_in(&dir, "nobody").err().unwrap().contains("hopper"), "it lists the bots there are");
    assert!(by_name_in(&dir, "../hopper").is_err());
    assert!(!dir.join("hopper_bot.bin.tmp").exists(), "saving leaves no temporary file");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn names_are_checked() {
    for good in ["hopper", "bot-2", "a_b"] {
        assert!(model::is_valid_name(good), "{good}");
    }
    for bad in ["", "Hopper", "a b", "../x", "x.bin", &"x".repeat(41)] {
        assert!(!model::is_valid_name(bad), "{bad}");
    }
}

#[test]
fn a_network_has_a_few_layers_that_are_not_too_big() {
    for good in [vec![1], vec![64, 32], vec![4096; 16]] {
        assert!(model::are_valid_layers(&good), "{good:?}");
    }
    for bad in [vec![0], vec![64, 0], vec![4097], vec![1; 17]] {
        assert!(!model::are_valid_layers(&bad), "{bad:?}");
    }
}

/// `cargo test --release -- --ignored --nocapture training`: a short training run, then both
/// formulas against `rules` on the test deals.
#[test]
#[ignore = "takes about a minute, in release"]
fn training_does_not_make_it_worse() {
    let settings = Settings::default();
    let mut trained = Formula::default();
    train(&mut trained, &settings, 0, 1_000);
    let share = |formula: Formula| {
        let arena = Arena {
            bots: [
                Box::new(move |_| Box::new(SearchBot::new("trained", formula.clone()))),
                Box::new(|_| Box::new(RulesBot)),
            ],
            rules: Rules::default(),
            max_turns: 2000,
        };
        let mut tally = Tally::default();
        for seed in TEST_DEALS..TEST_DEALS + 200 {
            arena.play_deal(seed, &mut tally).unwrap();
        }
        tally.score().unwrap()
    };
    let (before, after) = (share(Formula::default()), share(trained.clone()));
    println!("before {before:?}, after {after:?}, weights {trained:?}");
    assert!(after.share > before.share - before.margin, "{before:?} then {after:?}");
}
