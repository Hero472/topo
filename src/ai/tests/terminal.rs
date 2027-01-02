use std::cell::RefCell;
use std::collections::{HashSet, VecDeque};
use std::io::Write;
use std::rc::Rc;

use super::{board, game_in_progress, game_with};
use crate::ai::Bot;
use crate::ai::bots::{RandomBot, ScalesFirstBot};
use crate::ai::play::{Outcome, play};
use crate::ai::show;
use crate::ai::sim::{Game, Rules};
use crate::ai::terminal::{Human, Pause, ReadLine, Shown, Table};
use crate::core::game::actions::Action;

/// What was printed, readable after the game.
#[derive(Clone, Default)]
struct Out(Rc<RefCell<Vec<u8>>>);

impl Write for Out {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.borrow_mut().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Out {
    fn text(&self) -> String {
        String::from_utf8(self.0.borrow().clone()).unwrap()
    }
}

/// Types these lines, then nothing more.
fn typed(lines: &[&str]) -> ReadLine {
    let mut lines: VecDeque<String> = lines.iter().map(|line| line.to_string()).collect();
    Box::new(move || lines.pop_front())
}

fn always(line: &'static str) -> ReadLine {
    Box::new(move || Some(line.into()))
}

fn human(table: &Table, out: &Out, read_line: ReadLine) -> Human {
    Human { seat: 0, table: table.clone(), read_line, out: Box::new(out.clone()), opponent: "random".into() }
}

fn shown(bot: Box<dyn Bot>, seat: usize, table: &Table, out: &Out, show_table: bool, pause: Pause) -> Shown {
    Shown {
        bot,
        seat,
        table: table.clone(),
        out: Box::new(out.clone()),
        show_table,
        pause,
        opponent: "the other".into(),
    }
}

/// Positions in the middle of games, many of them.
fn positions() -> impl Iterator<Item = Game> {
    (0..1500).filter_map(|seed| game_in_progress(seed, (seed % 90) as usize))
}

#[test]
fn a_position_as_text() {
    let game = game_in_progress(11, 60).unwrap();
    let seat = game.turn();
    insta::assert_snapshot!(show::position(&game.view(seat), ["you", "random"]));
}

#[test]
fn the_opponents_hand_never_shows() {
    for mut game in positions() {
        let seat = game.turn();
        let before = show::position(&game.view(seat), ["me", "them"]);
        let hand = &mut game.boards[1 - seat].hand;
        for card in hand.iter_mut() {
            *card = *card % 13 + 1;
        }
        assert_eq!(before, show::position(&game.view(seat), ["me", "them"]));
    }
}

#[test]
fn every_legal_action_gets_its_own_words() {
    let mut kinds = HashSet::new();
    let mut king_stands_in = false;
    for game in positions() {
        let view = game.view(game.turn());
        let legal = view.legal_actions();
        let texts: HashSet<String> = legal.iter().map(|action| show::action(&view, action)).collect();
        assert_eq!(texts.len(), legal.len(), "two actions have the same words: {texts:?}");
        assert!(texts.iter().all(|text| !text.contains('?')), "{texts:?}");
        king_stands_in |= texts.iter().any(|text| text.contains("(as "));
        kinds.extend(legal.iter().map(std::mem::discriminant));
    }
    assert_eq!(kinds.len(), 6, "every kind of action except drawing should come up");
    assert!(king_stands_in, "a King on a scale should say which card it stands in for");
    assert_eq!(show::action(&Game::new(0, Rules::default()).view(0), &Action::Draw), "draw");
}

#[test]
fn the_winning_move_says_so() {
    let mut game = game_with([board(&[7], &[]), board(&[3], &[5])]);
    game.apply(&Action::Draw).unwrap();
    let view = game.view(0);
    let texts: Vec<String> = view.legal_actions().iter().map(|action| show::action(&view, action)).collect();
    assert_eq!(texts, ["put 7 from hand on side stack 1 (empty), and win the game"]);
}

#[test]
fn cards_have_their_usual_names() {
    let names: Vec<&str> = (1..=13).map(show::card).collect();
    assert_eq!(names.join(" "), "A 2 3 4 5 6 7 8 9 10 J Q K");
}

#[test]
fn a_person_can_play_whole_games() {
    for seed in 0..20 {
        let (table, out) = (Table::default(), Out::default());
        let mut you = human(&table, &out, always("1"));
        let mut bot = shown(Box::new(RandomBot::new(seed)), 1, &table, &out, false, Pause::No);
        let finished = play(&mut Game::new(seed, Rules::default()), [&mut you, &mut bot], 2000).unwrap();
        assert_ne!(finished.outcome, Outcome::Unfinished);
        let text = out.text();
        assert!(
            text.contains("── your turn ──") && text.contains("Your moves:") && text.contains("random: "),
            "{text}"
        );
    }
}

#[test]
fn moves_onto_the_scales_are_listed_first() {
    for game in positions().take(300) {
        let view = game.view(game.turn());
        let legal = view.legal_actions();
        let mut you = human(&Table::default(), &Out::default(), always("1"));
        let first = you.choose(&view, &legal);
        let ends_turn =
            |action: &Action| matches!(action, Action::MoveToSide { .. } | Action::MovePersonalToSide { .. });
        assert_eq!(ends_turn(&first), legal.iter().all(ends_turn), "picked {first:?} out of {legal:?}");
    }
}

#[test]
fn wrong_answers_ask_again_and_q_quits() {
    for (lines, asked_again) in [(&["x", "0", "99", " q "][..], 3), (&["1", "1"][..], 0), (&[][..], 0)] {
        let (table, out) = (Table::default(), Out::default());
        let mut you = human(&table, &out, typed(lines));
        let mut bot = RandomBot::new(1);
        // Running out of input quits too
        assert!(play(&mut Game::new(0, Rules::default()), [&mut you, &mut bot], 2000).is_err());
        assert!(table.quit());
        assert_eq!(out.text().matches("is not on the list: pick from 1 to").count(), asked_again, "{lines:?}");
    }
}

#[test]
fn a_watched_game_shows_every_turn() {
    for seed in 0..30 {
        let (table, out) = (Table::default(), Out::default());
        let mut first = shown(Box::new(ScalesFirstBot::new(seed)), 0, &table, &out, true, Pause::No);
        let mut second = shown(Box::new(RandomBot::new(seed)), 1, &table, &out, true, Pause::No);
        play(&mut Game::new(seed, Rules::default()), [&mut first, &mut second], 2000).unwrap();
        let text = out.text();
        let lines: Vec<&str> = text.lines().filter(|line| !line.is_empty()).collect();
        assert!(lines[0].starts_with("── ") && lines[1] == "Scales", "{text}");
        for pair in lines.windows(2) {
            if pair[0].ends_with("and end the turn") {
                assert!(pair[1].starts_with("── "), "a turn began without its header: {pair:?}");
            }
        }
    }
}

#[test]
fn watching_waits_for_enter_and_q_quits() {
    let (table, out) = (Table::default(), Out::default());
    let mut first = shown(Box::new(RandomBot::new(0)), 0, &table, &out, true, Pause::Enter(typed(&["", "", "q"])));
    let mut second = shown(Box::new(RandomBot::new(1)), 1, &table, &out, true, Pause::No);
    assert!(play(&mut Game::new(0, Rules::default()), [&mut first, &mut second], 2000).is_err());
    assert!(table.quit());
    // Seat 0 started twice, then its third turn was stopped before it began
    assert_eq!(out.text().matches("── random's turn ──").count(), 4, "{}", out.text());
}
