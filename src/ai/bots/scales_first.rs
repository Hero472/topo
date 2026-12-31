use crate::ai::{Bot, BotView, bots::RandomBot};
use crate::core::game::actions::Action;

/// Random, but plays on the scales whenever it can. It only puts a card on a side stack, which
/// ends the turn, when nothing else is left.
///
/// Far stronger than [`RandomBot`], which nearly always picks a side stack, because most of
/// its options are side stacks, and so nearly always draws.
pub struct ScalesFirstBot(RandomBot);

impl ScalesFirstBot {
    /// The same seed makes the same choices.
    pub fn new(seed: u64) -> Self {
        Self(RandomBot::new(seed))
    }
}

impl Bot for ScalesFirstBot {
    fn name(&self) -> &str {
        "scales-first"
    }

    fn choose(&mut self, view: &BotView, legal: &[Action]) -> Action {
        let scales: Vec<Action> = legal
            .iter()
            .filter(|action| !matches!(action, Action::MoveToSide { .. } | Action::MovePersonalToSide { .. }))
            .cloned()
            .collect();
        self.0.choose(view, if scales.is_empty() { legal } else { &scales })
    }
}
