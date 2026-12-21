use crate::core::game::actions::Action;

use super::view::BotView;

/// The contract every bot follows: the rules bot, a neural network, or a person at a keyboard.
pub trait Bot {
    /// Shown in results and errors.
    fn name(&self) -> &str;

    /// Picks what to do now, out of `legal`, which is never empty. Called again after every
    /// action until the turn ends, so a card that was just revealed can be taken into account.
    ///
    /// Drawing is not a choice: it is done before the first call of a turn. Answering with
    /// anything that is not in `legal` stops the game with an error.
    fn choose(&mut self, view: &BotView, legal: &[Action]) -> Action;
}
