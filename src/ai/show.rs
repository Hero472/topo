//! Positions and actions as plain text, for people at a terminal.
//!
//! Everything is worded from what one player sees, so it can't show a hidden card.

use std::fmt::Write;

use crate::core::game::actions::Action;

use super::BotView;
use super::sim::{ACE, KING, Value};
use super::view::SideView;

/// A card as people write it: A, 2 … 10, J, Q, K.
pub fn card(value: Value) -> &'static str {
    const NAMES: [&str; 13] = ["A", "2", "3", "4", "5", "6", "7", "8", "9", "10", "J", "Q", "K"];
    NAMES[value as usize - 1]
}

fn cards(values: &[Value]) -> String {
    if values.is_empty() { "-".into() } else { values.iter().map(|&v| card(v)).collect::<Vec<_>>().join(" ") }
}

/// The table as the player of `view` sees it. `names` are that player's, then the opponent's.
pub fn position(view: &BotView, names: [&str; 2]) -> String {
    let mut text = String::from("Scales\n");
    let mut free = 0;
    for (i, scale) in view.scales.iter().enumerate() {
        if scale.is_free() {
            free += 1;
            continue;
        }
        let top = scale.cards().last().expect("a scale that isn't free has cards");
        let _ = writeln!(text, "  {}: needs {} (top {})", i + 1, card(scale.next_value()), card(top));
    }
    match free {
        0 => text.push_str("  no free place: an Ace has to wait\n"),
        _ => {
            let _ = writeln!(text, "  {free} free, an Ace opens one");
        }
    }
    let _ = writeln!(text, "Draw pile {}, discard {}", view.draw_pile, view.discard.len());

    let _ = writeln!(text, "\n{}: {} in hand, {}", names[1], plural(view.opponent_hand, "card"), pile(&view.opponent));
    side_stacks(&mut text, &view.opponent);
    let _ = writeln!(text, "\n{}: {}", names[0], pile(&view.me));
    side_stacks(&mut text, &view.me);
    let _ = writeln!(text, "  hand: {}", cards(view.hand));
    text
}

fn pile(side: &SideView) -> String {
    match side.personal_top {
        None => "pile empty".into(),
        Some(top) => format!("pile {} left, top {}", side.personal_left, card(top)),
    }
}

fn side_stacks(text: &mut String, side: &SideView) {
    let stacks: Vec<String> =
        side.side.iter().enumerate().map(|(i, stack)| format!("{}: {}", i + 1, cards(stack))).collect();
    let _ = writeln!(text, "  side stacks (top last): {}", stacks.join(" | "));
}

fn plural(n: usize, word: &str) -> String {
    if n == 1 { format!("1 {word}") } else { format!("{n} {word}s") }
}

/// What `action` does, as the player of `view` would do it now, such as "play 7 from hand on
/// scale 3". Two different legal actions never get the same words.
pub fn action(view: &BotView, action: &Action) -> String {
    let hand = |i: usize| view.hand.get(i).map_or("?", |&v| card(v));
    let on_scale = |value: Option<Value>, scale: usize| {
        let scale_text = format!("scale {}", scale + 1);
        match (value, view.scales.get(scale)) {
            // A King stands in for the value the scale needs
            (Some(KING), Some(s)) => format!("{scale_text} (as {})", card(s.next_value())),
            _ => scale_text,
        }
    };
    let to_stack = |stack: usize| {
        let empty = view.me.side.get(stack).is_some_and(|s| s.is_empty());
        format!("side stack {}{}", stack + 1, if empty { " (empty)" } else { "" })
    };
    match *action {
        Action::Draw => "draw".into(),
        Action::OpenScale { hand_idx } => format!("open a new scale with {} from hand", hand(hand_idx.0)),
        Action::PlayHand { hand_idx, scale_idx } => {
            let value = view.hand.get(hand_idx.0).copied();
            format!("play {} from hand on {}", hand(hand_idx.0), on_scale(value, scale_idx.0))
        }
        Action::PlayPersonal { scale_idx } => match view.me.personal_top {
            Some(ACE) => "open a new scale with A from your pile".into(),
            top => format!("play {} from your pile on {}", top.map_or("?", card), on_scale(top, scale_idx.0)),
        },
        Action::PlaySide { stack_idx, scale_idx } => {
            let top = view.me.side.get(stack_idx.0).and_then(|s| s.last()).copied();
            format!(
                "play {} from side stack {} on {}",
                top.map_or("?", card),
                stack_idx.0 + 1,
                on_scale(top, scale_idx.0)
            )
        }
        Action::MovePersonalToSide { stack_idx } => format!("move K from your pile to {}", to_stack(stack_idx.0)),
        Action::MoveToSide { hand_idx, stack_idx } => {
            let wins = view.hand.len() == 1 && view.me.personal_left == 0;
            let then = if wins { "and win the game" } else { "and end the turn" };
            format!("put {} from hand on {}, {then}", hand(hand_idx.0), to_stack(stack_idx.0))
        }
    }
}
