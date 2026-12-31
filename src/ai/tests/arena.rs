use crate::ai::arena::{Arena, DealError, Score, Tally, thousands};
use crate::ai::bots::{MakeBot, by_name};
use crate::ai::play::BadAnswer;
use crate::ai::sim::Rules;
use crate::ai::{Bot, BotView};
use crate::core::game::actions::Action;

fn arena(first: &str, second: &str) -> Arena {
    Arena { bots: [by_name(first).unwrap(), by_name(second).unwrap()], rules: Rules::default(), max_turns: 2000 }
}

fn tally(arena: &Arena, seeds: impl IntoIterator<Item = u64>) -> Tally {
    let mut tally = Tally::default();
    for seed in seeds {
        arena.play_deal(seed, &mut tally).unwrap();
    }
    tally
}

/// What must not depend on threads or timing.
fn results(t: &Tally) -> (u64, [u64; 2], u64, u64, u64, u64, u64, u64, [u64; 2]) {
    (t.deals, t.wins, t.draws, t.unfinished, t.turns, t.scored, t.points, t.points_squared, t.moves.map(|m| m.count))
}

/// Always plays its first option, so two of them play the same game whatever the seats.
struct FirstOption;

impl Bot for FirstOption {
    fn name(&self) -> &str {
        "first-option"
    }

    fn choose(&mut self, _: &BotView, legal: &[Action]) -> Action {
        legal[0].clone()
    }
}

fn first_option() -> MakeBot {
    Box::new(|_| Box::new(FirstOption))
}

#[test]
fn each_deal_is_played_from_both_seats() {
    // The two games of a deal are the same game with the bots swapped, so whoever wins one
    // loses the other. Without the swap, one bot would win both.
    let arena = Arena { bots: [first_option(), first_option()], rules: Rules::default(), max_turns: 2000 };
    let tally = tally(&arena, 0..100);
    assert_eq!(tally.scored, 100);
    assert_eq!(tally.score(), Some(Score { share: 0.5, margin: 0.0 }));
    assert_eq!(tally.wins[0], tally.wins[1]);
    assert!(tally.wins[0] > 0 && tally.draws > 0, "both endings should happen: {tally:?}");
    assert!(tally.report(["a", "b"]).contains("too close to tell apart"));
}

#[test]
fn the_same_deals_give_the_same_result_in_any_order() {
    let arena = arena("scales-first", "random");
    let once = tally(&arena, 0..60);
    assert_eq!(results(&once), results(&tally(&arena, 0..60)));
    // As threads would: in pieces, merged in another order
    let mut pieces = tally(&arena, (30..60).rev());
    pieces.merge(tally(&arena, 0..30));
    assert_eq!(results(&once), results(&pieces));
}

#[test]
fn scales_first_clearly_beats_random() {
    let tally = tally(&arena("scales-first", "random"), 0..100);
    let score = tally.score().unwrap();
    assert!(score.share > 0.7 && score.is_clear(), "{score:?}");
    assert_eq!(tally.games(), 200);
    assert_eq!(tally.wins[0] + tally.wins[1] + tally.draws + tally.unfinished, 200);
    let report = tally.report(["scales-first", "random"]);
    assert!(report.contains("scales-first is better") && report.contains("± "), "{report}");
}

#[test]
fn the_rules_bot_clearly_beats_scales_first() {
    let score = tally(&arena("rules", "scales-first"), 0..100).score().unwrap();
    assert!(score.share > 0.7 && score.is_clear(), "{score:?}");
}

#[test]
fn the_search_bot_clearly_beats_scales_first() {
    let score = tally(&arena("search", "scales-first"), 0..30).score().unwrap();
    assert!(score.share > 0.7 && score.is_clear(), "{score:?}");
}

#[test]
fn the_margin_shrinks_with_more_deals() {
    let half_points = |deals: &[u64]| Tally {
        deals: deals.len() as u64,
        scored: deals.len() as u64,
        points: deals.iter().sum(),
        points_squared: deals.iter().map(|p| p * p).sum(),
        ..Tally::default()
    };
    assert_eq!(half_points(&[4, 4, 4]).score(), Some(Score { share: 1.0, margin: 0.0 }));
    // Deals won and lost by bot 0 in turn: scores of 1 and 0, a variance of 0.25 * n / (n - 1)
    let even = |n: usize| half_points(&[4, 0].repeat(n / 2)).score().unwrap();
    let (small, big) = (even(100), even(10_000));
    assert_eq!(small.share, 0.5);
    assert!((small.margin - 1.96 * (0.25 * 100.0 / 99.0 / 100.0_f64).sqrt()).abs() < 1e-12);
    assert!((small.margin / big.margin - 10.0).abs() < 0.1, "100 times the deals, a tenth of the margin");
    assert_eq!(Tally::default().score(), None);
}

#[test]
fn unfinished_deals_are_left_out_of_the_score() {
    let arena = Arena { max_turns: 1, ..arena("random", "random") };
    let tally = tally(&arena, 0..10);
    assert_eq!((tally.unfinished, tally.scored, tally.score()), (20, 0, None));
    assert!(tally.report(["random", "random"]).contains("no deal finished"));
}

/// Answers with something that is never on the list.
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
fn a_broken_contract_names_the_bot_and_the_deal() {
    let arena = Arena {
        bots: [by_name("random").unwrap(), Box::new(|_| Box::new(Cheater))],
        rules: Rules::default(),
        max_turns: 2000,
    };
    let mut tally = Tally::default();
    let error = arena.play_deal(7, &mut tally).unwrap_err();
    assert!(matches!(&error, DealError { seed: 7, error: BadAnswer { bot, .. } } if bot == "cheater"), "{error:?}");
    assert!(error.to_string().starts_with("deal 7: bot \"cheater\""));
    assert_eq!(tally.deals, 0, "nothing from that deal is counted");
}

#[test]
fn every_named_bot_can_be_made() {
    for name in crate::ai::bots::built_in() {
        assert_eq!(by_name(name).unwrap()(0).name(), name);
    }
    assert!(by_name("nobody").is_err());
}

#[test]
fn numbers_get_thousands_separators() {
    assert_eq!(thousands(0), "0");
    assert_eq!(thousands(999), "999");
    assert_eq!(thousands(1000), "1,000");
    assert_eq!(thousands(1_234_567), "1,234,567");
}
