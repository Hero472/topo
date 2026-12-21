use rand::{RngExt, SeedableRng, rngs::StdRng};

use crate::ai::{Bot, BotView};
use crate::core::game::actions::Action;

/// Plays any legal action. The least a bot should be able to beat.
pub struct RandomBot {
    rng: StdRng,
}

impl RandomBot {
    /// The same seed makes the same choices.
    pub fn new(seed: u64) -> Self {
        Self { rng: StdRng::seed_from_u64(seed) }
    }
}

impl Bot for RandomBot {
    fn name(&self) -> &str {
        "random"
    }

    fn choose(&mut self, _view: &BotView, legal: &[Action]) -> Action {
        legal[self.rng.random_range(0..legal.len())].clone()
    }
}
