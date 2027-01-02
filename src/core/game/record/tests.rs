use rand::{RngExt, SeedableRng, rngs::StdRng, seq::IndexedRandom};

use super::*;
use crate::core::game::{card::Card, state::Passed};

/// Everything about a game, each card in its place.
fn everything(game: &GameState) -> String {
    format!("{game:?}")
}

/// What the player can do after drawing: cards they can put on a scale, or else on a side stack.
fn choices(game: &GameState, on_scales: bool) -> Vec<Action> {
    let board = game.player(game.current_turn()).expect("two players");
    let hand = || board.hand.iter().enumerate().map(|(i, card)| (HandIdx(i), card));
    let stacks = || (0..4).map(StackIdx);
    let mut actions = vec![];
    if on_scales {
        for scale_idx in (0..8).map(ScaleIdx) {
            let fits = |card: &Card| game.scale_manager().can_place_on_scale(scale_idx, card);
            let from_hand = hand().filter(|(_, card)| fits(card));
            actions.extend(from_hand.map(|(hand_idx, _)| Action::PlayHand { hand_idx, scale_idx }));
            let from_side = stacks().filter(|stack| board.side_top(*stack).is_some_and(|card| fits(&card)));
            actions.extend(from_side.map(|stack_idx| Action::PlaySide { stack_idx, scale_idx }));
            if board.personal_top().is_some_and(fits) {
                actions.push(Action::PlayPersonal { scale_idx });
            }
        }
        let aces = hand().filter(|(_, card)| game.scale_manager().fits_anywhere(card) && card.is_ace());
        actions.extend(aces.map(|(hand_idx, _)| Action::OpenScale { hand_idx }));
    } else {
        for stack_idx in stacks() {
            actions.extend(hand().map(|(hand_idx, _)| Action::MoveToSide { hand_idx, stack_idx }));
            if board.personal_top().is_some_and(|card| card.is_king()) {
                actions.push(Action::MovePersonalToSide { stack_idx });
            }
        }
    }
    actions
}

/// What happened in the random games, so the tests know they saw it all.
#[derive(Debug, Default)]
struct Seen {
    won: u32,
    no_moves_left: u32,
    skipped: u32,
    left_after_drawing: u32,
    timeouts_before_drawing: u32,
    timeouts_after_drawing: u32,
    recycled: u32,
    far_in_hand: u32,
}

/// Plays a random game and records it, doing what a room does.
fn random_game(seed: u64, seen: &mut Seen) -> (GameState, GameRecord) {
    let mut rng = StdRng::seed_from_u64(seed);
    let mut game = GameState::new(Seed(rng.random()), PERSONAL_CARDS, HAND_CARDS);
    // In a rematch the seed doesn't decide who starts.
    game.set_first_turn(PlayerIdx(rng.random_range(0..2)));
    let mut record = GameRecord::start(&game).expect("the usual deal");
    // Some players let many turns go, and their hands grow.
    let times_out = if seed.is_multiple_of(10) { 0.4 } else { 0.03 };
    let leaves_after = rng.random_range(0..1_500);

    for _ in 0..leaves_after {
        let turn_time = Duration::from_secs(rng.random_range(0..300));
        if rng.random_bool(times_out) {
            match game.turn_phase() {
                TurnPhase::Draw => seen.timeouts_before_drawing += 1,
                TurnPhase::Play => seen.timeouts_after_drawing += 1,
            }
            record.timed_out(&game, turn_time);
            game.advance_turn();
        } else {
            let seat = game.current_turn();
            let action = if game.turn_phase() == TurnPhase::Draw {
                Action::Draw
            } else {
                // Mostly on the scales, or a game would never end.
                let on_scales = rng.random_bool(0.9);
                let mut actions = choices(&game, on_scales);
                if actions.is_empty() {
                    actions = choices(&game, !on_scales);
                }
                actions.choose(&mut rng).expect("a player who is not stuck can do something").clone()
            };
            let result = game.apply_move(seat, action.clone()).expect("a legal action");
            seen.recycled += u32::from(result.discarded_cards.is_some());
            record.played(&action, &result, turn_time);
            let played = record.entries().last();
            seen.far_in_hand += u32::from(matches!(played, Some(Entry::Move { from: From::Hand(HandIdx(9..)), .. })));
        }
        if game.is_over() {
            seen.won += 1;
            return (game, record);
        }
        match game.pass_if_stuck() {
            Passed::No => {}
            Passed::Skipped => seen.skipped += 1,
            Passed::NoMovesLeft => {
                seen.no_moves_left += 1;
                return (game, record);
            }
        }
    }
    seen.left_after_drawing += u32::from(record.entries().last() == Some(&Entry::Drew));
    (game, record)
}

#[test]
fn a_recorded_game_replays_to_the_same_board() {
    let mut seen = Seen::default();
    for seed in 0..2_000 {
        let (game, record) = random_game(seed, &mut seen);
        let bytes = record.to_bytes();
        let read = GameRecord::from_bytes(&bytes).unwrap_or_else(|e| panic!("game {seed}: {e}"));
        assert_eq!(read, record, "game {seed}");
        let replayed = read.replay().unwrap_or_else(|e| panic!("game {seed}: {e}"));
        assert_eq!(everything(&replayed), everything(&game), "game {seed}");
        let text = record.to_text().unwrap_or_else(|e| panic!("game {seed}: {e}"));
        assert_eq!(GameRecord::from_text(&text).as_ref(), Ok(&record), "game {seed}:\n{text}");
    }
    assert!(seen.won > 0 && seen.skipped > 0 && seen.no_moves_left > 0, "{seen:?}");
    assert!(seen.left_after_drawing > 0 && seen.recycled > 0 && seen.far_in_hand > 0, "{seen:?}");
    assert!(seen.timeouts_before_drawing > 0 && seen.timeouts_after_drawing > 0, "{seen:?}");
}

#[test]
fn damaged_bytes_never_crash() {
    let mut rng = StdRng::seed_from_u64(1);
    for seed in 0..300 {
        let bytes = random_game(seed, &mut Seen::default()).1.to_bytes();
        for _ in 0..20 {
            let mut damaged = bytes.clone();
            let at = rng.random_range(0..damaged.len());
            match rng.random_range(0..3) {
                0 => damaged[at] = rng.random(),
                1 => damaged.truncate(at),
                _ => damaged.insert(at, rng.random()),
            }
            if let Ok(record) = GameRecord::from_bytes(&damaged) {
                let _ = record.replay();
            }
        }
    }
}

/// Player 1 starts, seed 0, then these moves.
fn bytes(moves: &[u8]) -> Vec<u8> {
    [&[1, 1, 0, 0, 0, 0, 0, 0, 0, 0], moves].concat()
}

#[test]
fn bytes_that_mean_nothing_are_refused() {
    let read = |bytes: &[u8]| GameRecord::from_bytes(bytes).map(|record| record.entries.len());
    assert_eq!(read(&bytes(&[])), Ok(0));
    assert_eq!(read(&[]), Err(ReadError::BadHeader));
    assert_eq!(read(&[2]), Err(ReadError::UnknownVersion(2)));
    assert_eq!(read(&bytes(&[])[..9]), Err(ReadError::BadHeader));
    assert_eq!(read(&[1, 3, 0, 0, 0, 0, 0, 0, 0, 0]), Err(ReadError::BadHeader), "there is no player 3");
    assert_eq!(read(&bytes(&[0x1B])), Err(ReadError::CutShort), "a turn without its time");
    assert_eq!(read(&bytes(&[0xF0])), Err(ReadError::CutShort));
    assert_eq!(read(&bytes(&[0x01])), Err(ReadError::CutShort), "a hand card without its position");
    assert_eq!(read(&bytes(&[0x01, 9])), Err(ReadError::BadByte(11)), "the 9th card is written 91");
    for byte in [0x00, 0x10, 0x19, 0x1A, 0x1F, 0xBB, 0xF3] {
        assert_eq!(read(&bytes(&[byte])), Err(ReadError::BadByte(10)), "{byte:02X}");
    }
    assert_eq!(read(&bytes(&[0xF2])), Ok(1));
    assert_eq!(read(&bytes(&[0xF2, 0x1B, 9])), Err(ReadError::BadByte(10)), "drawing is only said at the end");
}

#[test]
fn moves_against_the_rules_are_refused() {
    let replay = |moves: &[u8]| GameRecord::from_bytes(&bytes(moves)).unwrap().replay().map(|_| ());
    assert_eq!(replay(&[0x1B, 9, 0xF0, 60]), Ok(()));
    assert_eq!(replay(&[0x1B, 9, 0x9B, 9]), Err(ReplayError(1)), "nobody holds 9 cards");
    assert_eq!(replay(&[0xB1]), Err(ReplayError(0)), "the side stack is empty");
}

#[test]
fn each_move_is_one_byte_and_each_turn_adds_its_seconds() {
    let record = GameRecord {
        seed: 839_201,
        starter: PlayerIdx(0),
        entries: vec![
            Entry::Move { from: From::Hand(HandIdx(1)), to: To::Scale(ScaleIdx(1)), seconds: None },
            Entry::Move { from: From::Personal, to: To::Scale(ScaleIdx(1)), seconds: None },
            Entry::Move { from: From::Hand(HandIdx(0)), to: To::Side(StackIdx(0)), seconds: Some(12) },
            Entry::Move { from: From::Side(StackIdx(3)), to: To::Scale(ScaleIdx(7)), seconds: None },
            Entry::Move { from: From::Personal, to: To::Side(StackIdx(2)), seconds: None },
            Entry::Timeout { drawn: true, seconds: 60 },
            Entry::Timeout { drawn: false, seconds: 255 },
            Entry::Drew,
        ],
    };
    let expected =
        [&[1, 1, 0, 0, 0, 0, 0, 0x0C, 0xCE, 0x21][..], &[0x22, 0xA2, 0x1B, 12, 0xE8, 0xAD, 0xF1, 60, 0xF0, 255, 0xF2]];
    assert_eq!(record.to_bytes(), expected.concat());
    assert_eq!(GameRecord::from_bytes(&expected.concat()), Ok(record));
}

/// Each turn lost after drawing leaves one more card in the hand, with no limit.
#[test]
fn a_hand_can_have_more_than_nine_cards() {
    let mut game = GameState::new(Seed(0), PERSONAL_CARDS, HAND_CARDS);
    let mut record = GameRecord::start(&game).expect("the usual deal");
    let second = Duration::from_secs(1);
    let act = |game: &mut GameState, record: &mut GameRecord, action: Action| {
        let result = game.apply_move(game.current_turn(), action.clone()).expect("a legal action");
        record.played(&action, &result, second);
    };
    for _ in 0..2 * 7 {
        act(&mut game, &mut record, Action::Draw);
        record.timed_out(&game, second);
        game.advance_turn();
    }
    act(&mut game, &mut record, Action::Draw);
    act(&mut game, &mut record, Action::MoveToSide { hand_idx: HandIdx(8), stack_idx: StackIdx(0) });
    act(&mut game, &mut record, Action::Draw);
    act(&mut game, &mut record, Action::MoveToSide { hand_idx: HandIdx(11), stack_idx: StackIdx(3) });

    let bytes = record.to_bytes();
    assert_eq!(bytes[bytes.len() - 5..], [0x9B, 1, 0x0E, 12, 1]);
    let read = GameRecord::from_bytes(&bytes).expect("a record");
    assert_eq!(read, record);
    assert_eq!(everything(&read.replay().expect("a game by the rules")), everything(&game));
}

#[test]
fn a_turn_longer_than_a_byte_counts_as_255_seconds() {
    assert_eq!(whole_seconds(Duration::from_millis(12_900)), 12);
    assert_eq!(whole_seconds(Duration::from_secs(300)), 255);
}

#[test]
fn another_deal_is_not_recorded() {
    assert!(GameRecord::start(&GameState::new(Seed(0), 10, 5)).is_none());
    assert!(GameRecord::start(&GameState::new(Seed(0), 13, 4)).is_none());
}

/// A whole game, saved by version 1: player 2 starts and wins, after a reshuffle and turns lost
/// to the clock.
const SAVED_GAME: &str = "\
    010257F595BB98643BB6A152A1A341211C333525152EFF32C1113125A5A51513313EFF15222DE626A1A6A1212DC611333D00\
    2DFF35A5453D805EB3424CACA212D232E2A2A3221CFFA34D0326C322331DEE532B4D25D3262CBBC31D8B5E93B626461CC826\
    C63C155326362BCB3BDFF14F532E2F36213DA4B111C11131A1A1111D2B";

/// Where [`SAVED_GAME`] left each card: value, suit and deck.
const SAVED_GAME_END: &str = "\
P1 pile: 11hb 9sb 1cb 12sr 12cr 7hb 13hb 4hr 1hb 10cb 2sb
P1 E1: 10dr
P1 E2: 9cr
P1 E3: 8dr 11sr 11sb 10hb 2hb 3sr
P1 E4: 6hr
P1 hand: 4dr 12hr 11cr
P2 pile:
P2 E1:
P2 E2:
P2 E3: 6db 7sb
P2 E4: 2db 6hb 3sb
P2 hand:
S1: 1hr 2sr 3db 4cr 5sb 6sb 7dr 8sb 9sr
draw: 5sr 10sr 3cr 1db 2cb 13sb 7hr 4hb 13hr 7db 9hb 1sr 10hr 12db 8db 7sr 10cr 8cb 13cr 2cr 9hr 12cb 11cb 3dr 4sr 3hr 4sb 11dr 4db 13sr 6sr 5hr 11hr 9dr 5cb 1sb 5db 10db 6dr 13db 8sr 12hb 8hb 2dr 7cb 1cr 3hb 6cr 5hb 12sb 5dr 13dr 8hr 11db 9cb
discard: 1dr 2hr 3cb 4cb 5cr 6cb 7cr 8cr 9db 10sb 13cb 12dr";

/// The games in the database are like this one. If this fails, they can't be replayed any more:
/// the shuffle changed (a new `rand`?), or the rules, or the bytes. Don't update the expected
/// text: give the change its own version, and keep replaying version 1 as before.
#[test]
fn a_game_saved_long_ago_still_replays_the_same() {
    let bytes: Vec<u8> =
        (0..SAVED_GAME.len()).step_by(2).map(|i| u8::from_str_radix(&SAVED_GAME[i..i + 2], 16).expect("hex")).collect();
    let record = GameRecord::from_bytes(&bytes).expect("a record");
    assert_eq!(record.to_bytes(), bytes);
    let game = record.replay().expect("a game by the rules");
    assert!(game.is_over());
    assert_eq!(game.current_turn(), PlayerIdx(1), "player 2 won");

    let list = |cards: &[Card]| {
        let card = |card: &Card| {
            let (suit, deck) = (format!("{:?}", card.suit), format!("{:?}", card.deck));
            format!(" {}{}{}", card.value, suit[..1].to_lowercase(), deck[..1].to_lowercase())
        };
        cards.iter().map(card).collect::<String>()
    };
    let mut end = vec![];
    for (n, board) in (1..).zip(game.players()) {
        end.push(format!("P{n} pile:{}", list(&board.personal)));
        end.extend((1..).zip(&board.side).map(|(i, stack)| format!("P{n} E{i}:{}", list(stack))));
        end.push(format!("P{n} hand:{}", list(&board.hand)));
    }
    for (i, scale) in (1..).zip(&game.scale_manager().scales) {
        end.extend(scale.iter().map(|scale| format!("S{i}:{}", list(&scale.cards))));
    }
    end.push(format!("draw:{}", list(&game.card_dealer().draw_pile.cards)));
    end.push(format!("discard:{}", list(&game.card_dealer().discard_pile)));
    assert_eq!(end.join("\n"), SAVED_GAME_END);
}

/// Player 1 starts, seed 0, then these lines.
fn text(moves: &str) -> String {
    format!("GAME\nVERSION: 1\nSTARTS: P1\nSEED: 0\nMOVES\n{moves}")
}

#[test]
fn text_that_is_not_a_game_is_refused() {
    let read = |moves: &str| GameRecord::from_text(&text(moves)).map(|record| record.entries.len());
    assert_eq!(read(""), Ok(0));
    assert_eq!(read("P1:\nH1 -> E1 (9s)\nP2:\nTIMEOUT (60s)\nP1:\nDREW"), Ok(3));
    assert_eq!(read("P1:\nH1 -> E1 (9s)\n\nFINAL\n  WINNER: P1"), Ok(1));

    assert_eq!(read("P1:\nH1 -> E1"), Err(TextError::BadLine(7)), "a turn without its time");
    assert_eq!(read("P1:\nP -> S1 (9s)"), Err(TextError::BadLine(7)), "the turn goes on");
    assert_eq!(read("P1:\nDREW\nH1 -> E1 (9s)"), Err(TextError::BadLine(7)), "drawing is only said at the end");
    for wrong in ["H0 -> S1", "H1 -> S9", "H1 -> E5 (9s)", "E1 -> E2", "S1 -> E1", "H1", "H1 -> E1 (9)", "hello"] {
        assert_eq!(read(&format!("P1:\n{wrong}")), Err(TextError::BadLine(7)), "{wrong}");
    }
    assert_eq!(read("P2:\nH1 -> E1 (9s)"), Err(TextError::BadLine(6)), "it is the turn of P1");
    assert_eq!(read("P1:\nH1 -> E1 (9s)\nP2:\nSTUCK"), Err(TextError::BadLine(8)), "P2 can play");
    assert_eq!(read("P1:\nE1 -> S1"), Err(TextError::Replay(ReplayError(0))), "the side stack is empty");

    assert_eq!(GameRecord::from_text("GAME\nVERSION: 1"), Err(TextError::CutShort));
    assert_eq!(GameRecord::from_text("GAME\nVERSION: 2\nSTARTS: P1"), Err(TextError::BadLine(2)));
    assert_eq!(GameRecord::from_text("GAME\nVERSION: 1\nSTARTS: P3"), Err(TextError::BadLine(3)));
}

#[test]
fn the_example_in_the_docs_is_right() {
    let docs = include_str!("../../../../docs/NOTATION.md").replace('\r', "");
    let block = |start: &str| {
        let found = docs.split("```").skip(1).step_by(2).map(str::trim).find(|block| block.starts_with(start));
        found.unwrap_or_else(|| panic!("no example starts with {start}"))
    };
    let record = GameRecord::from_text(block("GAME")).expect("the text");
    let hex = record.to_bytes().iter().map(|byte| format!("{byte:02X}")).collect::<Vec<_>>();
    assert_eq!(block("01 01").split_whitespace().collect::<Vec<_>>(), hex);
}
