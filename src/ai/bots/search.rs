use std::collections::HashMap;

use crate::ai::eval::{Evaluator, Formula};
use crate::ai::sim::{Game, Rules, Step, UNKNOWN};
use crate::ai::{Bot, BotView};
use crate::core::game::actions::Action;

/// How many positions one choice may look at, so no move takes long.
pub const LIMIT: usize = 4_000;

/// The player's seat in a game made with [`Game::from_view`].
const ME: usize = 0;

/// Tries every way to go on with the turn, and plays the first action of the one that ends in
/// the position its [`Evaluator`] likes best.
///
/// A way ends when the turn does, or when a card nobody knows would show up: the next card of
/// the pile, or the cards drawn into an emptied hand. Choosing again once the card is known
/// takes it into account. It doesn't think about what the opponent does next.
pub struct SearchBot<E: Evaluator = Formula> {
    pub name: String,
    pub evaluator: E,
    /// See [`LIMIT`].
    pub limit: usize,
}

impl<E: Evaluator> SearchBot<E> {
    pub fn new(name: &str, evaluator: E) -> Self {
        Self { name: name.into(), evaluator, limit: LIMIT }
    }
}

/// `search`: the hand-picked [`Formula`].
impl Default for SearchBot {
    fn default() -> Self {
        Self::new("search", Formula::default())
    }
}

impl<E: Evaluator> Bot for SearchBot<E> {
    fn name(&self) -> &str {
        &self.name
    }

    fn choose(&mut self, view: &BotView, legal: &[Action]) -> Action {
        if legal.len() == 1 {
            return legal[0].clone();
        }
        let game = Game::from_view(view, Rules::default().hand);
        let mut search = Search { evaluator: &self.evaluator, best: HashMap::new(), left: self.limit };
        let mut best = (f32::NEG_INFINITY, &legal[0]);
        for action in legal {
            let score = search.after(&game, action);
            if score > best.0 {
                best = (score, action);
            }
        }
        best.1.clone()
    }
}

struct Search<'a, E> {
    evaluator: &'a E,
    /// The best score from each position seen, as different orders of the same plays meet.
    best: HashMap<Game, f32>,
    /// Positions that can still be looked into.
    left: usize,
}

impl<E: Evaluator> Search<'_, E> {
    /// The best score the player can reach after `action`.
    fn after(&mut self, game: &Game, action: &Action) -> f32 {
        let board = &game.boards[ME];
        let reveals = match action {
            Action::PlayPersonal { .. } | Action::MovePersonalToSide { .. } => board.personal.len() > 1,
            Action::OpenScale { .. } | Action::PlayHand { .. } => board.hand.len() == 1,
            _ => false,
        };
        let mut next = game.clone();
        match next.apply(action).expect("only legal actions are tried") {
            Step::Won => f32::INFINITY,
            Step::TurnEnded => self.score(&next, false),
            Step::Continues if reveals => {
                // A refill can bring back cards of finished scales, in a made-up order
                next.boards[ME].hand.fill(UNKNOWN);
                self.score(&next, true)
            }
            Step::Continues => self.best(next),
        }
    }

    /// The best score the player can reach from `game`, where it is still their turn.
    fn best(&mut self, game: Game) -> f32 {
        if let Some(&score) = self.best.get(&game) {
            return score;
        }
        let legal = game.view(ME).legal_actions();
        let score = if legal.is_empty() || self.left == 0 {
            self.score(&game, true)
        } else {
            self.left -= 1;
            legal.iter().map(|action| self.after(&game, action)).fold(f32::NEG_INFINITY, f32::max)
        };
        self.best.insert(game, score);
        score
    }

    fn score(&self, game: &Game, still_mine: bool) -> f32 {
        self.evaluator.score(&game.view(ME), still_mine)
    }
}
