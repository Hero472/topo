use rand::{SeedableRng, rngs::StdRng, seq::SliceRandom};

use super::{COPIES, KING, UNKNOWN, Value};

/// A draw that finds this many cards or fewer first shuffles the discard back in.
const RECYCLE_AT: usize = 10;

/// The draw pile and the cards of finished scales. It shuffles like the engine's
/// `CardDealer`, so the same seed deals the same game.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Dealer {
    /// The next card is the last one.
    pub(in crate::ai) pile: Vec<Value>,
    pub(in crate::ai) discard: Vec<Value>,
    seed: u64,
    recycled: u64,
}

impl Dealer {
    pub fn new(seed: u64) -> Self {
        let mut pile: Vec<Value> = (0..COPIES).flat_map(|_| 1..=KING).collect();
        shuffle(&mut pile, seed);
        Self { pile, discard: Vec::with_capacity(pile_capacity()), seed, recycled: 0 }
    }

    /// A draw pile of `pile` cards nobody knows, for [`super::Game::from_view`].
    pub fn unknown(pile: usize, discard: &[Value]) -> Self {
        Self { pile: vec![UNKNOWN; pile], discard: discard.to_vec(), seed: 0, recycled: 0 }
    }

    /// The first `n` cards. The engine deals from the other end than it draws from.
    pub fn deal(&mut self, n: usize) -> Vec<Value> {
        self.pile.drain(..n.min(self.pile.len())).collect()
    }

    pub fn draw(&mut self) -> Option<Value> {
        if self.pile.len() <= RECYCLE_AT && !self.discard.is_empty() {
            shuffle(&mut self.discard, self.seed ^ self.recycled);
            self.recycled += 1;
            // Under the cards that were left
            self.discard.append(&mut self.pile);
            std::mem::swap(&mut self.discard, &mut self.pile);
        }
        self.pile.pop()
    }

    pub fn is_out(&self) -> bool {
        self.pile.is_empty() && self.discard.is_empty()
    }
}

fn pile_capacity() -> usize {
    COPIES as usize * KING as usize
}

fn shuffle(cards: &mut [Value], seed: u64) {
    cards.shuffle(&mut StdRng::seed_from_u64(seed));
}
