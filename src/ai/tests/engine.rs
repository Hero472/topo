//! The simulator against the real engine: the same seed and actions must give the same game.

use rand::{RngExt, SeedableRng, rngs::StdRng};

use crate::ai::sim::{Game, Passed, Rules, SCALES, SIDE_STACKS, Step};
use crate::core::game::actions::{Action, MoveSuccess};
use crate::core::game::card::Card;
use crate::core::game::state::{GameState, Seconds, state_types::Seed};
use crate::core::game_id::GameId;
use crate::core::game_index::{HandIdx, ScaleIdx, StackIdx};
use crate::core::player::PlayerIdx;

const MAX_TURNS: u32 = 2_000;

/// What happened over many games, to be sure the comparison saw the rare cases too.
#[derive(Debug, Default)]
struct Seen {
    actions: u64,
    won: u32,
    no_moves_left: u32,
    unfinished: u32,
    skipped: u32,
    recycled: u32,
    scales_completed: u32,
    kings_to_side: u32,
}

impl Seen {
    fn assert_everything_happened(&self) {
        let rare =
            [self.won, self.no_moves_left, self.skipped, self.recycled, self.scales_completed, self.kings_to_side];
        assert!(rare.iter().all(|count| *count > 0), "some case never came up: {self:?}");
    }
}

/// Every action worth trying, legal or not: each index goes one past the last valid one.
fn all_actions(hand: usize) -> Vec<Action> {
    let hands = || (0..=hand).map(HandIdx);
    let scales = || (0..=SCALES).map(ScaleIdx);
    let stacks = || (0..=SIDE_STACKS).map(StackIdx);
    let mut all = vec![Action::Draw];
    all.extend(hands().map(|hand_idx| Action::OpenScale { hand_idx }));
    all.extend(hands().flat_map(|hand_idx| scales().map(move |scale_idx| Action::PlayHand { hand_idx, scale_idx })));
    all.extend(scales().map(|scale_idx| Action::PlayPersonal { scale_idx }));
    all.extend(stacks().flat_map(|stack_idx| scales().map(move |scale_idx| Action::PlaySide { stack_idx, scale_idx })));
    all.extend(hands().flat_map(|hand_idx| stacks().map(move |stack_idx| Action::MoveToSide { hand_idx, stack_idx })));
    all.extend(stacks().map(|stack_idx| Action::MovePersonalToSide { stack_idx }));
    all
}

fn assert_same(game: &Game, engine: &GameState, context: &str) {
    let values = |cards: &[Card]| cards.iter().map(|card| card.value).collect::<Vec<_>>();
    assert_eq!(game.turn(), engine.current_turn().as_usize(), "turn, {context}");
    for (seat, board) in game.boards.iter().enumerate() {
        let real = engine.player(PlayerIdx(seat)).unwrap();
        assert_eq!(board.hand, values(&real.hand), "hand {seat}, {context}");
        assert_eq!(board.personal, values(&real.personal), "personal pile {seat}, {context}");
        for (stack, real) in board.side.iter().zip(&real.side) {
            assert_eq!(*stack, values(real), "side stacks {seat}, {context}");
        }
    }
    for (scale, real) in game.scales.iter().zip(&engine.scale_manager().scales) {
        let real = real.as_ref().map_or(vec![], |scale| values(&scale.cards));
        assert_eq!(scale.cards().collect::<Vec<_>>(), real, "scales, {context}");
    }
    assert_eq!(game.dealer.pile, values(&engine.card_dealer().draw_pile.cards), "draw pile, {context}");
    assert_eq!(game.dealer.discard, values(&engine.card_dealer().discard_pile), "discard, {context}");
    assert_eq!(game.is_stuck(), engine.is_stuck(engine.current_turn()), "stuck, {context}");
}

/// The game with what makes no difference sorted away: the order of a hand, of the side
/// stacks and of the scales. Equal choices lead to equal games.
fn normalised(mut game: Game) -> Game {
    for board in &mut game.boards {
        board.hand.sort();
        board.side.sort();
    }
    game.scales.sort();
    game
}

fn after(game: &Game, action: &Action) -> Option<Game> {
    let mut game = game.clone();
    game.apply(action).ok().map(|_| normalised(game))
}

/// Tries every action in this position: the engine must refuse what the simulator refuses,
/// and the list of legal actions must be complete. Returns the ones the simulator accepts.
fn check_every_action(game: &Game, engine: &mut GameState, context: &str) -> Vec<Action> {
    let seat = game.turn();
    let listed = game.view(seat).legal_actions();
    let results: Vec<Game> = listed
        .iter()
        .map(|action| after(game, action).unwrap_or_else(|| panic!("{action:?} is listed but refused, {context}")))
        .collect();

    let mut accepted = vec![];
    for action in all_actions(game.boards[seat].hand.len()) {
        match after(game, &action) {
            Some(result) => {
                assert!(results.contains(&result), "{action:?} is missing from the list, {context}");
                accepted.push(action);
            }
            None => assert!(
                engine.apply_move(PlayerIdx(seat), action.clone()).is_err(),
                "only the engine accepts {action:?}, {context}"
            ),
        }
    }
    assert_same(game, engine, context);
    accepted
}

/// Plays one game on both at once. With `every_action`, it also tries everything else that
/// could be done in each position.
fn compare(seed: u64, rules: Rules, every_action: bool, seen: &mut Seen) {
    let mut rng = StdRng::seed_from_u64(seed);
    // Playing at random rarely finishes a scale, so most games prefer the scales
    let prefers_scales = rng.random_range(0..4) > 0;

    let mut game = Game::new(seed, rules);
    let mut engine = GameState::new(GameId("test".into()), Seed(seed), rules.personal, rules.hand, Seconds(60));
    engine.start_game();
    assert_same(&game, &engine, &format!("seed {seed}, dealt"));

    let mut turns = 1;
    let mut action = Action::Draw;
    loop {
        let context = format!("seed {seed}, turn {turns}, {action:?}");
        let seat = game.turn();
        let discard = game.dealer.discard.len();
        let step = game.apply(&action).unwrap_or_else(|_| panic!("only the simulator refuses, {context}"));
        let real = engine
            .apply_move(PlayerIdx(seat), action.clone())
            .unwrap_or_else(|e| panic!("only the engine refuses: {e:?}, {context}"));
        seen.actions += 1;
        seen.scales_completed += u32::from(matches!(real.success, MoveSuccess::ScalePlaced { completed: true, .. }));
        seen.recycled += u32::from(game.dealer.discard.len() < discard);
        seen.kings_to_side += u32::from(matches!(action, Action::MovePersonalToSide { .. }));

        let real_step = match real.success {
            MoveSuccess::GameWon { winner_idx } => {
                assert_eq!(winner_idx, PlayerIdx(seat), "{context}");
                Step::Won
            }
            MoveSuccess::TurnEnded => Step::TurnEnded,
            _ => Step::Continues,
        };
        assert_eq!(step, real_step, "{context}");
        assert_same(&game, &engine, &context);
        if step == Step::Won {
            seen.won += 1;
            return;
        }

        // What a room does after every action, in `phase/playing.rs`
        let passed = game.pass_if_stuck();
        let mut real_passed = Passed::No;
        if engine.is_stuck(engine.current_turn()) {
            engine.advance_turn();
            real_passed = if engine.is_stuck(engine.current_turn()) { Passed::NoMovesLeft } else { Passed::Skipped };
        }
        assert_eq!(passed, real_passed, "{context}");
        assert_same(&game, &engine, &context);
        if passed == Passed::NoMovesLeft {
            seen.no_moves_left += 1;
            return;
        }
        seen.skipped += u32::from(passed == Passed::Skipped);

        if step == Step::TurnEnded || passed == Passed::Skipped {
            turns += 1;
            if turns > MAX_TURNS {
                seen.unfinished += 1;
                return;
            }
            action = Action::Draw;
            continue;
        }

        let mut choices = game.view(game.turn()).legal_actions();
        assert!(!choices.is_empty(), "a player who is not stuck can do something, {context}");
        if every_action {
            // Includes the equal choices the list leaves out, so the engine sees those too
            choices = check_every_action(&game, &mut engine, &context);
        }
        if prefers_scales {
            let ends_turn = |action: &Action| matches!(action, Action::MoveToSide { .. });
            if choices.iter().any(|action| !ends_turn(action)) {
                choices.retain(|action| !ends_turn(action));
            }
        }
        action = choices.swap_remove(rng.random_range(0..choices.len()));
    }
}

/// Plays these seeds on several threads.
fn compare_all(seeds: std::ops::Range<u64>, rules: Rules, every_action: bool) -> Seen {
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get()).min(4) as u64;
    let parts: Vec<Seen> = std::thread::scope(|scope| {
        let running: Vec<_> = (0..threads)
            .map(|thread| {
                let seeds = seeds.clone().skip(thread as usize).step_by(threads as usize);
                scope.spawn(move || {
                    let mut seen = Seen::default();
                    seeds.for_each(|seed| compare(seed, rules, every_action, &mut seen));
                    seen
                })
            })
            .collect();
        running.into_iter().map(|thread| thread.join().unwrap()).collect()
    });
    parts.into_iter().fold(Seen::default(), |a, b| Seen {
        actions: a.actions + b.actions,
        won: a.won + b.won,
        no_moves_left: a.no_moves_left + b.no_moves_left,
        unfinished: a.unfinished + b.unfinished,
        skipped: a.skipped + b.skipped,
        recycled: a.recycled + b.recycled,
        scales_completed: a.scales_completed + b.scales_completed,
        kings_to_side: a.kings_to_side + b.kings_to_side,
    })
}

#[test]
fn plays_the_same_games_as_the_engine() {
    let seen = compare_all(0..2_000, Rules::default(), false);
    println!("{seen:?}");
    seen.assert_everything_happened();
}

#[test]
fn accepts_and_lists_the_same_actions_as_the_engine() {
    let seen = compare_all(0..60, Rules::default(), true);
    println!("{seen:?}");
    seen.assert_everything_happened();
}

/// Short piles, so games get to the end: wins, and players with nothing left to do.
#[test]
fn ends_games_like_the_engine() {
    let seen = compare_all(0..2_000, Rules { personal: 2, hand: 2 }, false);
    println!("{seen:?}");
    seen.assert_everything_happened();
}

/// The same with far more games: `cargo test --release -- --ignored --nocapture engine`.
#[test]
#[ignore = "takes over a minute, even in release"]
fn plays_the_same_games_as_the_engine_for_longer() {
    println!("{:?}", compare_all(1_000_000..1_100_000, Rules::default(), false));
    println!("{:?}", compare_all(2_000_000..2_002_000, Rules::default(), true));
    println!("{:?}", compare_all(3_000_000..3_100_000, Rules { personal: 2, hand: 2 }, false));
}
