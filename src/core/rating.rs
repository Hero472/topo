//! Elo ratings: how much a game between two players moves them.

use super::player::PlayerIdx;

/// The rating of someone without rated games.
pub const START: i32 = 1200;

/// The most one game can move a rating. Low, because cards bring luck: the better player often loses.
const MAX_CHANGE: f64 = 24.0;

/// With this many points more, a player is expected to score 10 times as much as the other.
const TEN_TIMES: f64 = 400.0;

/// What player 1 gains with a game, given both ratings before it. Player 2 gains the opposite, so
/// no points appear or vanish. `winner` is `None` for a draw.
pub fn change(ratings: [i32; 2], winner: Option<PlayerIdx>) -> i32 {
    let score = match winner {
        Some(PlayerIdx(0)) => 1.0,
        Some(_) => 0.0,
        None => 0.5,
    };
    (MAX_CHANGE * (score - expected_score(ratings))).round() as i32
}

/// What player 1 should score on average: from 0, always losing, to 1, always winning.
fn expected_score([one, two]: [i32; 2]) -> f64 {
    1.0 / (1.0 + 10f64.powf((f64::from(two) - f64::from(one)) / TEN_TIMES))
}

#[cfg(test)]
mod tests {
    use rand::{RngExt, SeedableRng, rngs::StdRng};

    use super::*;

    const ONE: Option<PlayerIdx> = Some(PlayerIdx(0));
    const TWO: Option<PlayerIdx> = Some(PlayerIdx(1));

    #[test]
    fn equal_players_move_by_half_and_a_draw_moves_nothing() {
        assert_eq!(change([START, START], ONE), 12);
        assert_eq!(change([START, START], TWO), -12);
        assert_eq!(change([START, START], None), 0);
    }

    #[test]
    fn a_surprise_moves_more_than_what_was_expected() {
        // 400 points more: expected to score 10 of every 11.
        assert_eq!(change([1600, 1200], ONE), 2);
        assert_eq!(change([1600, 1200], TWO), -22);
        assert_eq!(change([1600, 1200], None), -10);
    }

    #[test]
    fn the_seat_does_not_matter() {
        for one in (600..2000).step_by(7) {
            for two in (600..2000).step_by(11) {
                for (winner, swapped) in [(ONE, TWO), (TWO, ONE), (None, None)] {
                    assert_eq!(change([one, two], winner), -change([two, one], swapped), "{one} {two} {winner:?}");
                }
            }
        }
    }

    /// Players whose real strength is known play at random. Each rating has to end up, on average,
    /// at that strength.
    #[test]
    fn ratings_find_the_real_strength_of_each_player() {
        const STRENGTHS: [i32; 6] = [900, 1050, 1150, 1250, 1350, 1500];
        const WARM_UP: u32 = 2_000;
        const GAMES: u32 = 50_000;
        let mut rng = StdRng::seed_from_u64(1);
        let mut ratings = [START; 6];
        let mut totals = [0i64; 6];
        for game in 0..WARM_UP + GAMES {
            let one = rng.random_range(0..6);
            let two = (one + rng.random_range(1..6)) % 6;
            let one_wins = rng.random::<f64>() < expected_score([STRENGTHS[one], STRENGTHS[two]]);
            let gained = change([ratings[one], ratings[two]], if one_wins { ONE } else { TWO });
            ratings[one] += gained;
            ratings[two] -= gained;
            if game >= WARM_UP {
                for (total, rating) in totals.iter_mut().zip(ratings) {
                    *total += i64::from(rating);
                }
            }
        }
        assert_eq!(ratings.iter().sum::<i32>(), 6 * START, "no points appear or vanish");
        for (total, strength) in totals.into_iter().zip(STRENGTHS) {
            let average = (total / i64::from(GAMES)) as i32;
            assert!((average - strength).abs() <= 20, "{average} instead of {strength}");
        }
    }
}
