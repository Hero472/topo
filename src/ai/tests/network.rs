use std::sync::Arc;
use std::time::Instant;

use super::train::{quick, sample, temporary, train};
use super::*;
use crate::ai::Bot;
use crate::ai::arena::{Arena, Tally};
use crate::ai::bots::{RulesBot, SearchBot, by_name_in};
use crate::ai::eval::{Active, Brain, Evaluator, INPUTS, Network, inputs};
use crate::ai::model::{self, LoadError, Model, checksum};
use crate::ai::sim::{SCALES, Scale};
use crate::ai::train::{Adam, Change, Settings, TEST_DEALS, add_up, batches, learn, play_game};

/// Where each part starts, from the layout in [`inputs`].
const MY_HAND: usize = 0;
const MY_UNKNOWN: usize = 13;
const MY_TOP: usize = 14;
const MY_PILE: usize = 29;
const MY_STACKS: usize = 30;
const MY_DEEPER: usize = 426;
const THEIR_HAND: usize = 439;
const THEIR_TOP: usize = 440;
const THEIR_STACKS: usize = 455;
const SCALES_AT: usize = 864;
const UNSEEN: usize = 888;
const STILL_MINE: usize = 902;
/// One side stack: 7 cards of 14, then its size.
const STACK: usize = 99;

fn value_at(active: &Active, index: usize) -> f32 {
    active.iter().find(|(i, _)| usize::from(*i) == index).map_or(0.0, |(_, x)| *x)
}

fn positions() -> impl Iterator<Item = Game> {
    (0..60).filter_map(|seed| game_in_progress(seed, seed as usize % 70))
}

#[test]
fn every_position_reads_as_903_numbers_around_0_to_1() {
    for game in positions() {
        for still_mine in [true, false] {
            let active = inputs(&game.view(game.turn()), still_mine);
            assert!(active.windows(2).all(|pair| pair[0].0 < pair[1].0), "by index, each once");
            assert!(active.iter().all(|&(i, x)| usize::from(i) < INPUTS && x > 0.0 && x <= 4.0), "{active:?}");
            assert_eq!(value_at(&active, STILL_MINE), f32::from(u8::from(still_mine)));
        }
    }
}

#[test]
fn the_right_inputs_switch_on() {
    let mut game = game_with([board(&[1, 1, 13], &[4, 9]), board(&[2, 3], &[])]);
    // Ten cards in my third stack, bottom first: 5 and 6 are deeper than 7
    game.boards[0].side[2] = vec![5, 6, 7, 7, 7, 7, 7, 8, 9, 10];
    game.boards[1].side[0] = vec![12];
    let active = inputs(&game.view(0), true);

    assert_eq!(value_at(&active, MY_HAND), 1.0, "two Aces, halved");
    assert_eq!(value_at(&active, MY_HAND + 12), 0.5, "one King");
    assert_eq!(value_at(&active, MY_UNKNOWN), 0.0);
    assert_eq!(value_at(&active, MY_TOP + 8), 1.0, "a 9 on my pile");
    assert_eq!(value_at(&active, MY_PILE), 2.0 / 13.0);
    // The full stack sorts last, after the three empty ones
    for empty in 0..3 {
        assert_eq!(value_at(&active, MY_STACKS + empty * STACK + 13), 1.0, "an empty stack's top is none");
    }
    let full = MY_STACKS + 3 * STACK;
    assert_eq!(value_at(&active, full + 9), 1.0, "the top, a 10");
    assert_eq!(value_at(&active, full + 14 + 8), 1.0, "under it, a 9");
    assert_eq!(value_at(&active, full + 6 * 14 + 6), 1.0, "seventh from the top, a 7");
    assert_eq!(value_at(&active, full + 98), 1.0, "ten cards");
    assert_eq!(value_at(&active, MY_DEEPER + 4), 0.25, "one 5 deeper down");
    assert_eq!(value_at(&active, MY_DEEPER + 5), 0.25, "one 6 deeper down");

    assert_eq!(value_at(&active, THEIR_HAND), 2.0 / 5.0);
    assert_eq!(value_at(&active, THEIR_TOP + 13), 1.0, "their pile is empty");
    assert_eq!(value_at(&active, THEIR_STACKS + 3 * STACK + 11), 1.0, "their Queen");
    assert_eq!(value_at(&active, SCALES_AT), 1.0 / 12.0, "a free scale wants an Ace");
    assert_eq!(value_at(&active, SCALES_AT + 1), 1.0, "and is free");
    assert_eq!(value_at(&active, UNSEEN), 6.0 / 8.0, "two of the eight Aces are in my hand");
    assert_eq!(value_at(&active, STILL_MINE), 1.0);
}

#[test]
fn a_pile_top_not_known_has_its_own_input() {
    let game = game_with([board(&[], &[3, crate::ai::sim::UNKNOWN]), board(&[], &[])]);
    let active = inputs(&game.view(0), false);
    assert_eq!(value_at(&active, MY_TOP + 14), 1.0);
    assert_eq!(value_at(&active, MY_TOP + 13), 0.0, "known to be there, so not none");
}

#[test]
fn the_order_of_stacks_and_scales_does_not_matter() {
    for (n, game) in positions().enumerate() {
        let seat = game.turn();
        let mut other = game.clone();
        for board in &mut other.boards {
            board.side.rotate_left(1 + n % 3);
        }
        other.scales.reverse();
        assert_eq!(inputs(&game.view(seat), true), inputs(&other.view(seat), true));
    }
}

#[test]
fn a_new_network_is_the_same_for_the_same_seed() {
    assert_eq!(Network::new(&[8, 4], 1), Network::new(&[8, 4], 1));
    assert_ne!(Network::new(&[8, 4], 1), Network::new(&[8, 4], 2));
    let network = Network::new(&[64, 32], 0);
    assert_eq!(network.hidden(), [64, 32]);
    let sizes: Vec<(usize, usize)> = network.layers.iter().map(|layer| (layer.inputs, layer.outputs)).collect();
    assert_eq!(sizes, [(INPUTS, 64), (64, 32), (32, 1)]);
}

fn log_loss(network: &Network, active: &[(u16, f32)], target: f32) -> f64 {
    let p = f64::from(network.win_chance(active));
    -(f64::from(target) * p.ln() + (1.0 - f64::from(target)) * (1.0 - p).ln())
}

/// Backpropagation against nudging each weight a little and watching the loss: they must agree.
#[test]
fn backpropagation_matches_the_slope_of_the_loss() {
    let game = positions().nth(5).unwrap();
    let active = inputs(&game.view(game.turn()), true);
    let mut network = Network::new(&[6, 4], 3);
    // Biases away from 0, so few ReLUs sit right at their corner
    for layer in &mut network.layers {
        layer.bias.iter_mut().enumerate().for_each(|(i, b)| *b = 0.3 - 0.1 * i as f32);
    }
    let target = 1.0;
    let mut sums = network.zero_like();
    network.add_gradient(&mut sums, &active, target - network.win_chance(&active));

    let mut checked = 0;
    let step = 1e-2;
    for index in 0..network.layers.len() {
        let layer = &network.layers[index];
        let first_layer_inputs: Vec<usize> = active.iter().map(|(i, _)| usize::from(*i)).take(5).collect();
        let weights: Vec<usize> = if index == 0 {
            first_layer_inputs
                .iter()
                .flat_map(|input| (0..layer.outputs).map(move |o| input * layer.outputs + o))
                .collect()
        } else {
            (0..layer.weights.len()).collect()
        };
        for (is_bias, slot) in weights.into_iter().map(|w| (false, w)).chain((0..layer.outputs).map(|b| (true, b))) {
            let nudged = |by: f32| {
                let mut copy = network.clone();
                let layer = &mut copy.layers[index];
                if is_bias {
                    layer.bias[slot] += by
                } else {
                    layer.weights[slot] += by
                }
                log_loss(&copy, &active, target)
            };
            let slope = (nudged(step) - nudged(-step)) / (2.0 * f64::from(step));
            let sum = &sums.layers[index];
            let back = -f64::from(if is_bias { sum.bias[slot] } else { sum.weights[slot] });
            assert!(
                (slope - back).abs() < 1e-3 + 0.02 * slope.abs(),
                "layer {index}, bias {is_bias}, slot {slot}: {slope} vs {back}"
            );
            checked += 1;
        }
    }
    assert!(checked > 40, "{checked}");
}

#[test]
fn a_network_learns_what_wins_and_what_loses() {
    let won: Active = vec![(3, 1.0), (700, 1.0)];
    let lost: Active = vec![(4, 1.0), (700, 1.0)];
    let mut network = Network::new(&[8], 0);
    let settings = Settings { rate: 1.0, ..Settings::default() };
    for _ in 0..300 {
        let mut change = Change::new(&network);
        change.learn(&network, std::slice::from_ref(&won), Some(1.0));
        change.learn(&network, std::slice::from_ref(&lost), Some(0.0));
        learn(&mut network, &settings, [change]);
    }
    assert!(network.win_chance(&won) > 0.9);
    assert!(network.win_chance(&lost) < 0.1);
}

#[test]
fn stopping_and_going_on_trains_the_same_network() {
    let settings = Settings { rate: 0.01, ..quick() };
    let start = Network::new(&[8, 4], 0);
    let mut straight = start.clone();
    train(&mut straight, &settings, 0, 8);

    let mut stopped = start.clone();
    train(&mut stopped, &settings, 0, 4);
    let saved = Model { brain: stopped.into(), settings, games: 4, target: 8, adam: None }.to_bytes();
    let mut resumed = Model::from_bytes(&saved).unwrap();
    let Brain::Network(network) = &mut resumed.brain else { panic!("it was a network") };
    train(network, &resumed.settings, 4, 8);

    assert_eq!(*network, straight);
    assert_ne!(straight, start, "the weights must have moved");
}

/// Trains with Adam on these games, one at a time.
fn train_adam(network: &mut Network, adam: &mut Adam, settings: &Settings, from: u64, to: u64) {
    for games in batches(from, to, settings.batch) {
        let changes: Vec<Change<Network>> = games.map(|game| play_game(&*network, settings, game)).collect();
        let total = add_up(&*network, changes);
        adam.apply(network, &total, settings.rate);
    }
}

/// A change that asks every weight to move by `g`.
fn every_weight(network: &Network, g: f32) -> Change<Network> {
    let mut sums = network.zero_like();
    sums.numbers_mut().for_each(|x| *x = g);
    Change { sums, positions: 1 }
}

#[test]
fn adam_steps_match_the_hand_worked_ones() {
    let start = Network::new(&[2], 3);
    let mut network = start.clone();
    let mut adam = Adam::new(&network);
    // First step: both averages are exactly g and g², so every weight moves by the rate
    adam.apply(&mut network, &every_weight(&start, 1.0), 0.01);
    for (after, before) in network.numbers().zip(start.numbers()) {
        assert!((after - before - 0.01).abs() < 1e-6, "{after} {before}");
    }
    // Then the other way: first = 0.9·0.1 − 0.1 = −0.01, over 1 − 0.9² = 0.19; second stays 1
    let middle = network.clone();
    adam.apply(&mut network, &every_weight(&start, -1.0), 0.01);
    for (after, before) in network.numbers().zip(middle.numbers()) {
        assert!((after - before + 0.01 * 0.01 / 0.19).abs() < 1e-6, "{after} {before}");
    }
    assert_eq!(adam.updates, 2);
    // A batch with no positions changes nothing
    let unchanged = network.clone();
    adam.apply(&mut network, &Change::new(&unchanged), 0.01);
    assert_eq!((network, adam.updates), (unchanged, 2));
}

#[test]
fn a_network_learns_what_wins_and_what_loses_with_adam() {
    let won: Active = vec![(3, 1.0), (700, 1.0)];
    let lost: Active = vec![(4, 1.0), (700, 1.0)];
    let mut network = Network::new(&[8], 0);
    let mut adam = Adam::new(&network);
    for _ in 0..300 {
        let mut change = Change::new(&network);
        change.learn(&network, std::slice::from_ref(&won), Some(1.0));
        change.learn(&network, std::slice::from_ref(&lost), Some(0.0));
        adam.apply(&mut network, &change, 0.05);
    }
    assert!(network.win_chance(&won) > 0.9);
    assert!(network.win_chance(&lost) < 0.1);
}

#[test]
fn stopping_and_going_on_with_adam_trains_the_same_network() {
    let settings = Settings { rate: 0.001, ..quick() };
    let start = Network::new(&[8, 4], 0);
    let (mut straight, mut straight_adam) = (start.clone(), Adam::new(&start));
    train_adam(&mut straight, &mut straight_adam, &settings, 0, 8);

    let (mut stopped, mut stopped_adam) = (start.clone(), Adam::new(&start));
    train_adam(&mut stopped, &mut stopped_adam, &settings, 0, 4);
    let saved = Model { brain: stopped.into(), settings, games: 4, target: 8, adam: Some(stopped_adam) }.to_bytes();
    let mut resumed = Model::from_bytes(&saved).unwrap();
    let (Brain::Network(network), Some(adam)) = (&mut resumed.brain, &mut resumed.adam) else {
        panic!("it was a network with Adam")
    };
    train_adam(network, adam, &resumed.settings, 4, 8);

    assert_eq!((&*network, &*adam), (&straight, &straight_adam));
    assert_ne!(straight, start, "the weights must have moved");
}

fn adam_sample() -> Model {
    let mut model = network_sample();
    let Brain::Network(network) = &model.brain else { unreachable!() };
    let mut adam = Adam::new(network);
    adam.updates = 77;
    adam.first.numbers_mut().enumerate().for_each(|(i, x)| *x = i as f32 * 0.5);
    adam.second.numbers_mut().enumerate().for_each(|(i, x)| *x = i as f32 * 0.25);
    model.adam = Some(adam);
    model
}

#[test]
fn a_network_with_adam_saves_its_history() {
    let model = adam_sample();
    let bytes = model.to_bytes();
    assert_eq!(bytes[8..11], [3, 0, 2], "format 3, a network");
    assert_eq!(Model::from_bytes(&bytes).unwrap(), model);
    let weights = INPUTS * 16 + 16 + 16 * 8 + 8 + 8 + 1;
    assert!(bytes.len() > 3 * weights * 4 && bytes.len() < 3 * weights * 4 + 100, "{} bytes", bytes.len());
    // Played, it is the same bot as without its history
    let without = Model { adam: None, ..model.clone() };
    assert_eq!(Model::from_bytes(&without.to_bytes()).unwrap().brain, model.brain);
}

#[test]
fn wrong_adam_files_are_refused() {
    let bytes = adam_sample().to_bytes();
    // After the magic, format, kind, inputs, 2 layer sizes, 4 u64, 2 u32 and 2 f32
    let optimizer = 8 + 2 + 1 + 2 + 2 + 1 + 2 * 2 + 4 * 8 + 2 * 4 + 2 * 4;
    assert_eq!(bytes[optimizer], 1);
    let unknown = changed(bytes.clone(), |b| b[optimizer] = 2);
    assert!(matches!(Model::from_bytes(&unknown), Err(LoadError::Mismatch(_))));
    let cut_off = changed(bytes.clone(), |b| b.truncate(b.len() - 4));
    assert!(matches!(Model::from_bytes(&cut_off), Err(LoadError::Damaged)));
    let formula_with_adam = changed(sample().to_bytes(), |b| b[8] = 3);
    assert!(matches!(Model::from_bytes(&formula_with_adam), Err(LoadError::Mismatch(_))));
}

#[test]
fn networks_with_lambda_save_it_with_how_they_learn() {
    for model in [network_sample(), adam_sample()] {
        let model = Model { settings: Settings { lambda: 0.7, ..model.settings }, ..model };
        let bytes = model.to_bytes();
        assert_eq!(bytes[8..11], [4, 0, 2], "format 4, a network");
        assert_eq!(Model::from_bytes(&bytes).unwrap(), model);
    }
    // λ = 0 keeps the older formats, so older code reads them
    assert_eq!(network_sample().to_bytes()[8..10], [2, 0]);
    assert_eq!(adam_sample().to_bytes()[8..10], [3, 0]);
}

#[test]
fn wrong_lambda_files_are_refused() {
    let model = Model { settings: Settings { lambda: 0.7, ..network_sample().settings }, ..network_sample() };
    let bytes = model.to_bytes();
    // After the magic, format, kind, inputs, 2 layer sizes, 4 u64, 2 u32 and 2 f32
    let lambda = 8 + 2 + 1 + 2 + 2 + 1 + 2 * 2 + 4 * 8 + 2 * 4 + 2 * 4;
    assert_eq!(bytes[lambda..lambda + 4], 0.7f32.to_le_bytes());
    assert_eq!(bytes[lambda + 4], 0, "learns with plain steps");
    let too_big = changed(bytes.clone(), |b| b[lambda..lambda + 4].copy_from_slice(&1.5f32.to_le_bytes()));
    assert!(matches!(Model::from_bytes(&too_big), Err(LoadError::Damaged)));
    let unknown = changed(bytes.clone(), |b| b[lambda + 4] = 7);
    assert!(matches!(Model::from_bytes(&unknown), Err(LoadError::Mismatch(_))));
    let future = changed(bytes, |b| b[8] = 5);
    assert!(matches!(Model::from_bytes(&future), Err(LoadError::Mismatch(_))));
}

/// A small network with every weight and bias set, so growing must keep all of them.
fn trained_looking() -> Network {
    let mut network = Network::new(&[8, 4], 1);
    for layer in &mut network.layers {
        layer.bias.iter_mut().enumerate().for_each(|(i, b)| *b = 0.1 * i as f32 - 0.2);
    }
    network
}

#[test]
fn a_grown_network_gives_the_same_chances() {
    let small = trained_looking();
    for layers in [vec![16, 8], vec![8, 4, 4], vec![12, 6, 10, 10], vec![8, 4]] {
        let grown = small.grown(&layers, 2).unwrap();
        assert_eq!(grown.hidden(), layers);
        for game in positions().take(20) {
            let active = inputs(&game.view(game.turn()), true);
            let (was, now) = (small.win_chance(&active), grown.win_chance(&active));
            assert!((was - now).abs() < 1e-6, "{layers:?}: {was} became {now}");
        }
    }
}

#[test]
fn a_grown_network_still_learns() {
    let won: Active = vec![(3, 1.0), (700, 1.0)];
    let lost: Active = vec![(4, 1.0), (700, 1.0)];
    let mut network = trained_looking().grown(&[16, 8, 8], 3).unwrap();
    let start = network.clone();
    let mut adam = Adam::new(&network);
    for _ in 0..300 {
        let mut change = Change::new(&network);
        change.learn(&network, std::slice::from_ref(&won), Some(1.0));
        change.learn(&network, std::slice::from_ref(&lost), Some(0.0));
        adam.apply(&mut network, &change, 0.05);
    }
    assert!(network.win_chance(&won) > 0.9);
    assert!(network.win_chance(&lost) < 0.1);
    // The first layer's new neurons (8 to 15) start with weights of 0 into the old ones (0 to 3)
    let into_old = |network: &Network| -> Vec<f32> {
        (8..16)
            .flat_map(|input| (0..4).map(move |output| (input, output)))
            .map(|(i, o)| network.layers[1].weights[i * 8 + o])
            .collect()
    };
    assert!(into_old(&start).iter().all(|&w| w == 0.0));
    assert!(into_old(&network).iter().any(|&w| w != 0.0), "then they found a use");
}

#[test]
fn a_network_never_shrinks() {
    let small = trained_looking();
    for layers in [vec![4, 4], vec![8, 2], vec![8], vec![8, 4, 2], vec![16, 8, 4]] {
        assert!(small.grown(&layers, 0).is_err(), "{layers:?}");
    }
}

fn network_sample() -> Model {
    Model { brain: Network::new(&[16, 8], 5).into(), ..sample() }
}

#[test]
fn a_saved_network_loads_the_same() {
    let model = network_sample();
    let bytes = model.to_bytes();
    assert_eq!(Model::from_bytes(&bytes).unwrap(), model);
    let weights = INPUTS * 16 + 16 + 16 * 8 + 8 + 8 + 1;
    assert!(bytes.len() > weights * 4 && bytes.len() < weights * 4 + 100, "{} bytes", bytes.len());
}

#[test]
fn formula_files_keep_the_old_format() {
    // Format 1, so older code still reads them, and they read as before
    let bytes = sample().to_bytes();
    assert_eq!(bytes[8..10], [1, 0]);
    assert_eq!(bytes[10], 1, "a formula");
    assert_eq!(network_sample().to_bytes()[8..11], [2, 0, 2]);
    assert_eq!(Model::from_bytes(&bytes).unwrap(), sample());
}

/// Changes `bytes` with `change` and fixes the checksum, so only the change is wrong.
fn changed(mut bytes: Vec<u8>, change: impl FnOnce(&mut Vec<u8>)) -> Vec<u8> {
    bytes.truncate(bytes.len() - 4);
    change(&mut bytes);
    bytes.extend(checksum(&bytes).to_le_bytes());
    bytes
}

#[test]
fn wrong_network_files_are_refused() {
    let bytes = network_sample().to_bytes();
    let other_inputs = changed(bytes.clone(), |b| b[13] = b[13].wrapping_add(1));
    assert!(matches!(Model::from_bytes(&other_inputs), Err(LoadError::Mismatch(_))));
    let in_format_1 = changed(bytes.clone(), |b| b[8] = 1);
    assert!(matches!(Model::from_bytes(&in_format_1), Err(LoadError::Mismatch(_))));
    let empty_layer = changed(bytes.clone(), |b| b[16..18].copy_from_slice(&[0, 0]));
    assert!(matches!(Model::from_bytes(&empty_layer), Err(LoadError::Damaged)));
    let bigger_layer = changed(bytes.clone(), |b| b[16] += 1);
    assert!(matches!(Model::from_bytes(&bigger_layer), Err(LoadError::Damaged)), "then the weights don't fit");
    let future = changed(bytes, |b| b[8] = 5);
    assert!(matches!(Model::from_bytes(&future), Err(LoadError::Mismatch(_))));
}

#[test]
fn trained_networks_are_found_by_name() {
    let dir = temporary("network-models");
    network_sample().save(&model::path(&dir, "netty")).unwrap();
    let make = by_name_in(&dir, "netty").unwrap();
    let mut bot = make(0);
    assert_eq!(bot.name(), "netty");
    let game = positions().next().unwrap();
    let view = game.view(game.turn());
    let legal = view.legal_actions();
    assert!(legal.contains(&bot.choose(&view, &legal)));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_network_and_its_shared_copy_score_the_same() {
    let network = Network::new(&[8], 9);
    let shared = Arc::new(Brain::from(network.clone()));
    for game in positions().take(10) {
        let view = game.view(game.turn());
        assert_eq!(network.score(&view, true), shared.score(&view, true));
    }
}

/// `cargo test --release -- --ignored --nocapture network_moves`: a 64,32 network must choose
/// a move in under 50 ms, looking at as many positions as the site's bot does.
#[test]
#[ignore = "only means something in release"]
fn network_moves_are_quick() {
    let mut bot = SearchBot::new("timed", Network::new(&[64, 32], 0));
    let games: Vec<Game> =
        (0..400).filter_map(|seed| game_in_progress(seed, 10 + seed as usize % 60)).take(100).collect();
    let start = Instant::now();
    for game in &games {
        let view = game.view(game.turn());
        bot.choose(&view, &view.legal_actions());
    }
    let each = start.elapsed() / games.len() as u32;
    println!("{} moves, {each:?} each", games.len());
    assert!(each.as_millis() < 50, "{each:?} a move");
}

/// `cargo test --release -- --ignored --nocapture network_training`: a short run of a small
/// network, then it against `rules` before and after.
#[test]
#[ignore = "takes a few minutes, in release"]
fn network_training_makes_it_better() {
    let settings = Settings { rate: 0.01, limit: 50, ..Settings::default() };
    let start = Network::new(&[16], 0);
    let mut trained = start.clone();
    train(&mut trained, &settings, 0, 500);
    let share = |network: Network| {
        let network = Arc::new(network);
        let arena = Arena {
            bots: [
                Box::new(move |_| Box::new(SearchBot { limit: 200, ..SearchBot::new("net", network.clone()) })),
                Box::new(|_| Box::new(RulesBot)),
            ],
            rules: crate::ai::sim::Rules::default(),
            max_turns: 2000,
        };
        let mut tally = Tally::default();
        for seed in TEST_DEALS..TEST_DEALS + 200 {
            arena.play_deal(seed, &mut tally).unwrap();
        }
        tally.score().unwrap()
    };
    let (before, after) = (share(start), share(trained));
    println!("before {before:?}, after {after:?}");
    assert!(after.share > before.share, "{before:?} then {after:?}");
}

#[test]
fn scales_sort_by_what_they_need() {
    // A sanity check for the sorting the inputs lean on
    let mut scales = [Scale::default(); SCALES];
    scales[0] = Scale::needing(5);
    scales.sort();
    assert_eq!(scales.iter().filter(|scale| scale.is_free()).count(), SCALES - 1);
}
