//! The bots' copy of a room's game: it must show a bot exactly what the simulator shows it,
//! and the engine must accept every action a bot picks from it.

use rand::{RngExt, SeedableRng, rngs::StdRng};

use crate::ai::{
    Bot,
    bots::{RulesBot, SearchBot},
    live,
    sim::{Game, Passed, Rules, Step},
};
use crate::core::game::actions::{Action, MoveSuccess};
use crate::core::game::state::{GameState, Seconds, state_types::Seed};
use crate::core::game_id::GameId;
use crate::core::player::PlayerIdx;

const MAX_ACTIONS: usize = 3_000;

/// Both seats see the same in the copy as in the simulator, and get the same choices.
fn assert_same_view(copy: &Game, game: &Game, context: &str) {
    assert_eq!(copy.turn(), game.turn(), "turn, {context}");
    assert_eq!(copy.is_stuck(), game.is_stuck(), "stuck, {context}");
    for seat in 0..2 {
        assert_eq!(copy.view(seat), game.view(seat), "seat {seat} view, {context}");
        assert_eq!(copy.view(seat).legal_actions(), game.view(seat).legal_actions(), "seat {seat} choices, {context}");
    }
}

/// Plays one game on the engine and the simulator together, every action picked from the
/// copy: by `bots` if given, at random otherwise. Returns how many actions were played.
fn compare(seed: u64, mut bots: Option<[&mut dyn Bot; 2]>) -> usize {
    let mut rng = StdRng::seed_from_u64(seed);
    let mut engine = GameState::new(GameId("test".into()), Seed(seed), 13, 5, Seconds(60));
    engine.start_game();
    let mut game = Game::new(seed, Rules::default());
    let mut action = Action::Draw;
    for played in 0..MAX_ACTIONS {
        let context = format!("seed {seed}, action {played}, {action:?}");
        let seat = game.turn();
        let step = game.apply(&action).unwrap_or_else(|_| panic!("the simulator refuses, {context}"));
        let real = engine
            .apply_move(PlayerIdx(seat), action.clone())
            .unwrap_or_else(|e| panic!("the engine refuses: {e:?}, {context}"));
        if matches!(real.success, MoveSuccess::GameWon { .. }) {
            assert_eq!(step, Step::Won, "{context}");
            return played;
        }
        // What a room does after every action
        let passed = game.pass_if_stuck();
        if engine.is_stuck(engine.current_turn()) {
            engine.advance_turn();
        }
        if passed == Passed::NoMovesLeft {
            return played;
        }
        let copy = live::game(&engine);
        assert_same_view(&copy, &game, &context);

        let seat = game.turn();
        action = if step == Step::TurnEnded || passed == Passed::Skipped {
            Action::Draw
        } else {
            let view = copy.view(seat);
            let legal = view.legal_actions();
            match bots.as_mut() {
                Some(bots) => bots[seat].choose(&view, &legal),
                None => legal[rng.random_range(0..legal.len())].clone(),
            }
        };
        // The copy takes the action as the engine will.
        assert!(copy.clone().apply(&action).is_ok(), "the copy refuses, {context}");
    }
    MAX_ACTIONS
}

#[test]
fn the_copy_shows_what_the_simulator_shows() {
    let played: usize = (0..300).map(|seed| compare(seed, None)).sum();
    assert!(played > 10_000, "only {played} actions were compared");
}

#[test]
fn the_engine_accepts_every_bot_choice_from_the_copy() {
    for seed in 1_000..1_020 {
        let (mut rules, mut search) = (RulesBot, SearchBot::default());
        compare(seed, Some([&mut rules, &mut search]));
        compare(seed + 50, Some([&mut search, &mut rules]));
    }
}

#[test]
fn the_copy_knows_whether_the_player_has_drawn() {
    let mut engine = GameState::new(GameId("test".into()), Seed(4), 13, 5, Seconds(60));
    engine.start_game();
    assert!(live::game(&engine).clone().apply(&Action::Draw).is_ok());
    engine.apply_move(engine.current_turn(), Action::Draw).unwrap();
    assert!(live::game(&engine).clone().apply(&Action::Draw).is_err(), "drawn already");
}
