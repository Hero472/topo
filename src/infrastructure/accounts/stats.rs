//! What a profile shows, counted from the saved games each time it is asked for. No total is
//! stored, so none can go wrong.

use serde::{Deserialize, Serialize};
use sqlx::types::chrono::NaiveDate;

use super::AccountStore;
use super::queries::Timestamp;
use crate::core::player::PlayerId;
use crate::core::rating;
use crate::infrastructure::clock::UnixMs;

/// Days the calendar goes back, today included: a year, and enough to start it on any weekday.
const CALENDAR_DAYS: i64 = 371;
/// Rivals in each answer.
pub const RIVALS_PER_PAGE: u32 = 20;

/// Everything about a player but their rivals. Games against bots only count for `time_played_ms`
/// and `days`.
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ProfileStats {
    pub member_since: UnixMs,
    pub results: Results,
    /// Wins in a row. A loss or a draw ends it.
    pub win_streak: Streak,
    pub rating: Rating,
    pub time_played_ms: u64,
    pub days: DaysPlayed,
}

#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Results {
    pub games: u32,
    pub wins: u32,
    pub losses: u32,
    pub draws: u32,
}

#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Streak {
    pub current: u32,
    pub best: u32,
}

/// An Elo rating. Only games in public rooms between two accounts move it, and only the first few
/// of a day between the same two.
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Rating {
    pub current: i32,
    /// The highest it has been, the start included.
    pub best: i32,
    /// Rated games. With none, the rating is only where everyone starts.
    pub games: u32,
}

/// The days someone played, in their own time zone.
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DaysPlayed {
    pub total: u32,
    /// Days in a row. It goes on until a whole day passes without a game.
    pub streak: Streak,
    /// Like `2027-01-31`.
    pub today: String,
    /// The days with games of the last year, oldest first.
    pub calendar: Vec<DayPlayed>,
}

#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DayPlayed {
    /// Like `2027-01-31`.
    pub day: String,
    pub games: u32,
}

/// Another account, and how the games against it ended for the one who asks.
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Rival {
    pub player_id: PlayerId,
    /// The name they play under now. `None` if they have not picked one.
    pub name: Option<String>,
    pub results: Results,
}

#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RivalsPage {
    pub rivals: Vec<Rival>,
    /// Whether there is a next page.
    pub more: bool,
}

#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RivalOrder {
    /// Most games first.
    #[default]
    Games,
    /// Best win rate first.
    WinRate,
}

#[derive(sqlx::FromRow)]
struct TotalsRow {
    created_at: Timestamp,
    games: i64,
    wins: i64,
    losses: i64,
    draws: i64,
    current_streak: i64,
    best_streak: i64,
    time_played_ms: i64,
}

#[derive(sqlx::FromRow)]
struct RivalRow {
    id: uuid::Uuid,
    name: Option<String>,
    games: i64,
    wins: i64,
    losses: i64,
    draws: i64,
}

impl AccountStore {
    /// The statistics of an account, with days in `time_zone` (like `America/Santiago`), or in
    /// UTC if the database doesn't know it. `None` if the account is gone.
    pub async fn stats(&self, player: PlayerId, time_zone: &str) -> Result<Option<ProfileStats>, sqlx::Error> {
        let Some(totals) = self.totals(player).await? else { return Ok(None) };
        let days = match self.days_played(player, time_zone).await {
            Err(error) if is_unknown_time_zone(&error) => self.days_played(player, "UTC").await?,
            days => days?,
        };
        let rating = self.rating(player).await?;
        Ok(Some(ProfileStats {
            member_since: totals.created_at.timestamp_millis().max(0) as UnixMs,
            results: results(totals.games, totals.wins, totals.losses, totals.draws),
            win_streak: Streak { current: count(totals.current_streak), best: count(totals.best_streak) },
            rating,
            time_played_ms: totals.time_played_ms.max(0) as u64,
            days,
        }))
    }

    async fn totals(&self, player: PlayerId) -> Result<Option<TotalsRow>, sqlx::Error> {
        // `won` is NULL for a draw. Each game that is not a win starts a new run, which has the
        // wins after it.
        sqlx::query_as(
            "WITH mine AS (
                 SELECT id, ended_at, duration_ms, bot,
                        winner = CASE WHEN player1_id = $1 THEN 1 ELSE 2 END AS won
                 FROM games WHERE player1_id = $1 OR player2_id = $1
             ), counted AS (
                 SELECT won, count(*) FILTER (WHERE won IS NOT TRUE) OVER (ORDER BY ended_at, id) AS run
                 FROM mine WHERE bot IS NULL
             ), runs AS (
                 SELECT run, count(*) FILTER (WHERE won) AS wins FROM counted GROUP BY run
             )
             SELECT created_at,
                    (SELECT count(*) FROM counted) AS games,
                    (SELECT count(*) FROM counted WHERE won) AS wins,
                    (SELECT count(*) FROM counted WHERE NOT won) AS losses,
                    (SELECT count(*) FROM counted WHERE won IS NULL) AS draws,
                    coalesce((SELECT wins FROM runs ORDER BY run DESC LIMIT 1), 0) AS current_streak,
                    coalesce((SELECT max(wins) FROM runs), 0) AS best_streak,
                    coalesce((SELECT sum(duration_ms) FROM mine), 0)::bigint AS time_played_ms
             FROM users WHERE id = $1",
        )
        .bind(player.0)
        .fetch_optional(&self.pool)
        .await
    }

    /// The rating of an account, from all its rated games.
    pub async fn rating(&self, player: PlayerId) -> Result<Rating, sqlx::Error> {
        let (gained, most_gained, games): (i64, i64, i64) = sqlx::query_as(
            "WITH rated AS (
                 SELECT ended_at, id, CASE WHEN player1_id = $1 THEN rating_change ELSE -rating_change END AS gained
                 FROM games WHERE (player1_id = $1 OR player2_id = $1) AND rating_change IS NOT NULL
             ), after_each AS (
                 SELECT gained, sum(gained) OVER (ORDER BY ended_at, id) AS total FROM rated
             )
             SELECT coalesce(sum(gained), 0)::bigint, greatest(max(total), 0)::bigint, count(*) FROM after_each",
        )
        .bind(player.0)
        .fetch_one(&self.pool)
        .await?;
        Ok(Rating {
            current: rating::START + gained as i32,
            best: rating::START + most_gained as i32,
            games: count(games),
        })
    }

    async fn days_played(&self, player: PlayerId, time_zone: &str) -> Result<DaysPlayed, sqlx::Error> {
        let today: NaiveDate =
            sqlx::query_scalar("SELECT (now() AT TIME ZONE $1)::date").bind(time_zone).fetch_one(&self.pool).await?;
        let days: Vec<(NaiveDate, i64)> = sqlx::query_as(
            "SELECT (ended_at AT TIME ZONE $2)::date AS day, count(*)
             FROM games WHERE player1_id = $1 OR player2_id = $1
             GROUP BY day ORDER BY day",
        )
        .bind(player.0)
        .bind(time_zone)
        .fetch_all(&self.pool)
        .await?;
        Ok(days_until(today, &days))
    }

    /// The other accounts someone has played, by pages from 0.
    pub async fn rivals(&self, player: PlayerId, order: RivalOrder, page: u32) -> Result<RivalsPage, sqlx::Error> {
        let order = match order {
            RivalOrder::Games => "games DESC, wins DESC",
            RivalOrder::WinRate => "wins::float8 / games DESC, games DESC",
        };
        // The order is ours, never the caller's text.
        let query = format!(
            "WITH played AS (
                 SELECT CASE WHEN player1_id = $1 THEN player2_id ELSE player1_id END AS rival,
                        winner = CASE WHEN player1_id = $1 THEN 1 ELSE 2 END AS won
                 FROM games WHERE player1_id = $1 OR player2_id = $1
             ), records AS (
                 SELECT rival, count(*) AS games,
                        count(*) FILTER (WHERE won) AS wins,
                        count(*) FILTER (WHERE NOT won) AS losses,
                        count(*) FILTER (WHERE won IS NULL) AS draws
                 FROM played WHERE rival IS NOT NULL GROUP BY rival
             )
             SELECT users.id, coalesce(display_name, username) AS name, games, wins, losses, draws
             FROM records JOIN users ON users.id = rival
             ORDER BY {order}, users.id
             LIMIT $2 OFFSET $3"
        );
        let mut rows: Vec<RivalRow> = sqlx::query_as(&query)
            .bind(player.0)
            .bind(i64::from(RIVALS_PER_PAGE) + 1) // One more, to know if there is a next page
            .bind(i64::from(page) * i64::from(RIVALS_PER_PAGE))
            .fetch_all(&self.pool)
            .await?;
        let more = rows.len() > RIVALS_PER_PAGE as usize;
        rows.truncate(RIVALS_PER_PAGE as usize);
        let rival = |row: RivalRow| Rival {
            player_id: PlayerId(row.id),
            name: row.name,
            results: results(row.games, row.wins, row.losses, row.draws),
        };
        Ok(RivalsPage { rivals: rows.into_iter().map(rival).collect(), more })
    }
}

fn results(games: i64, wins: i64, losses: i64, draws: i64) -> Results {
    Results { games: count(games), wins: count(wins), losses: count(losses), draws: count(draws) }
}

fn count(rows: i64) -> u32 {
    u32::try_from(rows).unwrap_or(u32::MAX)
}

fn is_unknown_time_zone(error: &sqlx::Error) -> bool {
    const INVALID_PARAMETER: &str = "22023";
    error.as_database_error().and_then(|error| error.code()).is_some_and(|code| code == INVALID_PARAMETER)
}

/// What `today` is like for someone who played on `days`, each with its games, oldest first.
fn days_until(today: NaiveDate, days: &[(NaiveDate, i64)]) -> DaysPlayed {
    let mut streak = Streak::default();
    let mut last: Option<NaiveDate> = None;
    for &(day, _) in days {
        let follows = last.is_some_and(|last| last.succ_opt() == Some(day));
        streak.current = if follows { streak.current + 1 } else { 1 };
        streak.best = streak.best.max(streak.current);
        last = Some(day);
    }
    // Yesterday's still goes on: today is not over.
    if last.is_none_or(|last| last.succ_opt().is_none_or(|next| next < today)) {
        streak.current = 0;
    }
    let calendar = days
        .iter()
        .filter(|(day, _)| (today - *day).num_days() < CALENDAR_DAYS)
        .map(|&(day, games)| DayPlayed { day: day.to_string(), games: count(games) })
        .collect();
    DaysPlayed { total: count(days.len() as i64), streak, today: today.to_string(), calendar }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(text: &str) -> NaiveDate {
        text.parse().unwrap()
    }

    fn streak(today: &str, days: &[&str]) -> (u32, u32) {
        let days: Vec<_> = days.iter().map(|text| (day(text), 1)).collect();
        let Streak { current, best } = days_until(day(today), &days).streak;
        (current, best)
    }

    #[test]
    fn days_in_a_row_go_on_until_a_whole_day_is_missed() {
        assert_eq!(streak("2027-01-02", &[]), (0, 0));
        assert_eq!(streak("2027-01-02", &["2027-01-02"]), (1, 1));
        let new_year = ["2026-12-30", "2026-12-31", "2027-01-01"];
        assert_eq!(streak("2027-01-01", &new_year), (3, 3));
        assert_eq!(streak("2027-01-02", &new_year), (3, 3), "today is not over");
        assert_eq!(streak("2027-01-03", &new_year), (0, 3), "missed the 2nd");
        assert_eq!(streak("2028-03-01", &["2028-02-26", "2028-02-28", "2028-02-29", "2028-03-01"]), (3, 3));
    }

    #[test]
    fn the_calendar_has_the_last_year_and_the_total_has_them_all() {
        let days = [(day("2025-06-01"), 4), (day("2025-12-28"), 1), (day("2025-12-29"), 2), (day("2027-01-03"), 3)];
        let played = days_until(day("2027-01-03"), &days);
        assert_eq!((played.total, played.today.as_str()), (4, "2027-01-03"));
        let calendar: Vec<_> = played.calendar.iter().map(|day| (day.day.as_str(), day.games)).collect();
        assert_eq!(calendar, [("2025-12-29", 2), ("2027-01-03", 3)]);
    }
}
