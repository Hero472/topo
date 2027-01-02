use crate::ai::eval::steps_to;
use crate::ai::sim::{KING, Value};
use crate::ai::{Bot, BotView};
use crate::core::game::actions::Action;

/// Plays by tips a good player would give, in this order:
/// 1. Win when it can: the last hand card onto a side stack, with the pile empty.
/// 2. Play the pile's top card, which has to go before the game can be won. If a King lets it
///    go on next, play the King first.
/// 3. Play the side stacks' top cards on the scales, which uncovers the cards under them.
/// 4. Play hand cards on the scales, but keep Kings for step 2 while the pile has cards. Don't
///    make a scale need the opponent's top card when there is another play. With the pile
///    empty, keep one card, to win with.
/// 5. End the turn by putting the least useful hand card on a side stack: on a card one higher
///    if it can, so they come off in order later, then on an empty stack, then on the card that
///    is needed least.
///
/// It learns nothing, so it plays the same every time: something fixed to measure other bots
/// against.
pub struct RulesBot;

impl Bot for RulesBot {
    fn name(&self) -> &str {
        "rules"
    }

    fn choose(&mut self, view: &BotView, legal: &[Action]) -> Action {
        pick(view, legal).unwrap_or(&legal[0]).clone()
    }
}

fn pick<'a>(view: &BotView, legal: &'a [Action]) -> Option<&'a Action> {
    let me = &view.me;
    let pile_empty = me.personal_left == 0;
    let find = |wanted: &dyn Fn(&Action) -> bool| legal.iter().find(|action| wanted(action));

    // 1
    if pile_empty && view.hand.len() == 1 {
        return find(&|action| matches!(action, Action::MoveToSide { .. }));
    }

    // 2
    if let Some(action) = find(&|action| matches!(action, Action::PlayPersonal { .. })) {
        return Some(action);
    }
    if let Some(top) = me.personal_top {
        let king = view.hand.iter().position(|card| *card == KING);
        let bridge = view.scales.iter().position(|scale| scale.accepts(KING) && scale.next_value() + 1 == top);
        if let (Some(king), Some(scale)) = (king, bridge) {
            return find(
                &|action| matches!(action, Action::PlayHand { hand_idx, scale_idx } if hand_idx.0 == king && scale_idx.0 == scale),
            );
        }
    }
    let to_side = legal.iter().filter(|action| matches!(action, Action::MovePersonalToSide { .. }));
    if let Some(action) = to_side.max_by_key(|action| match action {
        Action::MovePersonalToSide { stack_idx } => stack_rank(view, KING, stack_idx.0),
        _ => unreachable!(),
    }) {
        return Some(action);
    }

    // 3
    if let Some(action) = find(&|action| matches!(action, Action::PlaySide { .. })) {
        return Some(action);
    }

    // 4
    if !pile_empty || view.hand.len() > 1 {
        let plays: Vec<&Action> = legal
            .iter()
            .filter(|action| match action {
                Action::OpenScale { .. } => true,
                Action::PlayHand { hand_idx, .. } => pile_empty || view.hand[hand_idx.0] != KING,
                _ => false,
            })
            .collect();
        // Kings last, as they are worth more than any one card
        let king_last =
            |action: &&&Action| matches!(action, Action::PlayHand { hand_idx, .. } if view.hand[hand_idx.0] == KING);
        let helps_opponent = |action: &&&Action| match action {
            Action::PlayHand { scale_idx, .. } => needs_their_top(view, scale_idx.0),
            _ => false,
        };
        let best = plays
            .iter()
            .find(|a| !king_last(a) && !helps_opponent(a))
            .or_else(|| plays.iter().find(|a| !king_last(a)))
            .or_else(|| plays.first());
        if let Some(action) = best {
            return Some(action);
        }
    }

    // 5
    legal.iter().filter(|action| matches!(action, Action::MoveToSide { .. })).max_by_key(|action| match action {
        Action::MoveToSide { hand_idx, stack_idx } => {
            let card = view.hand[hand_idx.0];
            (steps_to(view.scales, card), stack_rank(view, card, stack_idx.0))
        }
        _ => unreachable!(),
    })
}

/// Whether the scale, once it takes one more card, would need the opponent's pile's top card.
fn needs_their_top(view: &BotView, scale: usize) -> bool {
    view.opponent.personal_top.is_some_and(|top| top != KING && view.scales[scale].next_value() + 1 == top)
}

/// How good a place side stack `stack` is for `card`: the higher, the better.
fn stack_rank(view: &BotView, card: Value, stack: usize) -> u8 {
    match view.me.side[stack].last() {
        Some(&top) if card != KING && top == card + 1 => 100,
        None => 50,
        // It covers the top, so better a top that is needed late
        Some(&top) => steps_to(view.scales, top),
    }
}
