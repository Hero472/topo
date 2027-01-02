//! `/api/leaderboard`: the best players, for anyone to see. Only their names and ratings: the
//! rest of a profile stays private.

use std::sync::Arc;
use std::time::Duration;

use actix_web::web;
use serde::{Deserialize, Serialize};
use smith_auth::AuthError;
use tokio::sync::Mutex;
use tokio::time::Instant;

use super::AccountStore;
use super::service::AccountService;
use crate::core::player::PlayerId;
use crate::core::rating;

/// Rated games someone needs to be on it: with fewer, a lucky start would reach the top.
const MIN_GAMES: u32 = 20;
/// Most players on it.
const MAX_PLAYERS: i64 = 100;
/// How long a leaderboard is shown before it is counted again. Anyone can ask for it, and it
/// takes all the rated games.
const FRESH_FOR: Duration = Duration::from_secs(60);

#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Leaderboard {
    /// Highest rating first.
    pub players: Vec<LeaderboardPlayer>,
    /// Rated games someone needs to be on it.
    pub min_games: u32,
}

#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LeaderboardPlayer {
    /// The name they play under now.
    pub name: String,
    pub rating: i32,
    /// Rated games.
    pub games: u32,
}

/// Whether an account stays off the leaderboard.
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeaderboardSetting {
    pub hidden: bool,
}

/// The last leaderboard, and when it was counted. Clones share it.
#[derive(Clone, Default)]
pub(super) struct LastLeaderboard(Arc<Mutex<Option<(Instant, Leaderboard)>>>);

impl LastLeaderboard {
    /// The leaderboard, counted again if it is old. Whoever asks meanwhile waits for the same one.
    pub async fn get(&self, store: &AccountStore) -> Result<Leaderboard, sqlx::Error> {
        let mut last = self.0.lock().await;
        if let Some((counted_at, leaderboard)) = &*last
            && counted_at.elapsed() < FRESH_FOR
        {
            return Ok(leaderboard.clone());
        }
        let leaderboard = store.leaderboard().await?;
        *last = Some((Instant::now(), leaderboard.clone()));
        Ok(leaderboard)
    }

    /// The next one is counted again: someone who hides must be gone at once.
    pub async fn forget(&self) {
        *self.0.lock().await = None;
    }
}

/// `GET /api/leaderboard`
pub(super) async fn leaderboard(accounts: web::Data<AccountService>) -> Result<web::Json<Leaderboard>, AuthError> {
    let leaderboard = accounts.leaderboard.get(&accounts.store).await;
    leaderboard.map(web::Json).map_err(|error| AuthError::Internal(format!("could not count the leaderboard: {error}")))
}

impl AccountStore {
    async fn leaderboard(&self) -> Result<Leaderboard, sqlx::Error> {
        let rows: Vec<(String, i64, i64)> = sqlx::query_as(
            "WITH gains AS (
                 SELECT player1_id AS player, rating_change::int AS gained FROM games WHERE rating_change IS NOT NULL
                 UNION ALL
                 SELECT player2_id, -rating_change FROM games WHERE rating_change IS NOT NULL
             ), ratings AS (
                 SELECT player, sum(gained) AS gained, count(*) AS games
                 FROM gains WHERE player IS NOT NULL GROUP BY player HAVING count(*) >= $1
             )
             SELECT coalesce(display_name, username), gained, games
             FROM ratings JOIN users ON users.id = player
             WHERE NOT leaderboard_hidden
               AND coalesce(display_name, username) IS NOT NULL
               AND (blocked_at IS NULL OR blocked_until <= now())
             ORDER BY gained DESC, games DESC, users.id
             LIMIT $2",
        )
        .bind(i64::from(MIN_GAMES))
        .bind(MAX_PLAYERS)
        .fetch_all(&self.pool)
        .await?;
        let player = |(name, gained, games): (String, i64, i64)| LeaderboardPlayer {
            name,
            rating: rating::START + gained as i32,
            games: u32::try_from(games).unwrap_or(u32::MAX),
        };
        Ok(Leaderboard { players: rows.into_iter().map(player).collect(), min_games: MIN_GAMES })
    }

    /// `None` if the account is gone.
    pub(super) async fn leaderboard_setting(
        &self,
        player: PlayerId,
    ) -> Result<Option<LeaderboardSetting>, sqlx::Error> {
        let hidden: Option<bool> = sqlx::query_scalar("SELECT leaderboard_hidden FROM users WHERE id = $1")
            .bind(player.0)
            .fetch_optional(&self.pool)
            .await?;
        Ok(hidden.map(|hidden| LeaderboardSetting { hidden }))
    }

    pub(super) async fn set_leaderboard_setting(
        &self,
        player: PlayerId,
        LeaderboardSetting { hidden }: LeaderboardSetting,
    ) -> Result<(), sqlx::Error> {
        sqlx::query("UPDATE users SET updated_at = now(), leaderboard_hidden = $2 WHERE id = $1")
            .bind(player.0)
            .bind(hidden)
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}
