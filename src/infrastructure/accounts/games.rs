//! Saving finished games, for the profiles of those who played them.

use std::time::Duration;

use sqlx::types::chrono::{DateTime, Utc};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

use super::AccountStore;
use crate::core::player::PlayerId;
use crate::core::rating;
use crate::infrastructure::room::finished::{Contestant, FinishedGame};

/// How long to wait before trying again to save a game.
const RETRY_AFTER: Duration = Duration::from_secs(30);
/// How long a server that stops keeps saving. Fly kills it 5 seconds after asking it to stop.
const FINISH_WITHIN: Duration = Duration::from_secs(3);
/// Rated games two players can have with each other in 24 hours. The rest are saved without moving
/// any rating, so friends can't trade wins to climb.
const RATED_A_DAY: i64 = 3;

impl AccountStore {
    /// Saves a game. Saving it again changes nothing. An account deleted since the game started
    /// is left out, and without any account left the game is not saved. Games are saved one at a
    /// time, so the ratings can't move between reading them and saving the change.
    pub async fn save_game(&self, game: &FinishedGame) -> Result<(), sqlx::Error> {
        let account = |seat: usize| match &game.players[seat] {
            Contestant::Account(player_id) => Some(player_id.0),
            Contestant::Guest(_) | Contestant::Bot(_) => None,
        };
        let guest = game.players.iter().find_map(|player| match player {
            Contestant::Guest(name) => Some(name.as_str()),
            Contestant::Account(_) | Contestant::Bot(_) => None,
        });
        let bot = game.players.iter().find_map(|player| match player {
            Contestant::Bot(choice) => Some(choice.name()),
            Contestant::Account(_) | Contestant::Guest(_) => None,
        });
        let rating_change = match game.players {
            [Contestant::Account(one), Contestant::Account(two)]
                if game.rated && self.may_rate(one, two, game.ended_at.into()).await? =>
            {
                let ratings = [self.rating(one).await?.current, self.rating(two).await?.current];
                Some(rating::change(ratings, game.winner) as i16)
            }
            _ => None,
        };
        sqlx::query(
            "INSERT INTO games
                 (id, player1_id, player2_id, guest_name, bot, winner, end_reason, ended_at, duration_ms, moves,
                  rating_change)
             SELECT $1, one.id, two.id, $4, $5, $6, $7, $8, $9, $10,
                    CASE WHEN one.id IS NOT NULL AND two.id IS NOT NULL THEN $11::smallint END
             FROM (VALUES ($2::uuid, $3::uuid)) AS played (one, two)
             LEFT JOIN users one ON one.id = played.one
             LEFT JOIN users two ON two.id = played.two
             WHERE one.id IS NOT NULL OR two.id IS NOT NULL
             ON CONFLICT (id) DO NOTHING",
        )
        .bind(game.id)
        .bind(account(0))
        .bind(account(1))
        .bind(guest)
        .bind(bot)
        .bind(game.winner.map(|seat| seat.as_usize() as i16 + 1))
        .bind(game.reason.name())
        .bind(DateTime::<Utc>::from(game.ended_at))
        .bind(i32::try_from(game.duration.as_millis()).unwrap_or(i32::MAX))
        .bind(&game.moves)
        .bind(rating_change)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Whether a game between two players that ended at `ended_at` is within their limit.
    async fn may_rate(&self, one: PlayerId, two: PlayerId, ended_at: DateTime<Utc>) -> Result<bool, sqlx::Error> {
        let rated: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM games
             WHERE ((player1_id = $1 AND player2_id = $2) OR (player1_id = $2 AND player2_id = $1))
               AND rating_change IS NOT NULL AND ended_at > $3 - interval '24 hours'",
        )
        .bind(one.0)
        .bind(two.0)
        .bind(ended_at)
        .fetch_one(&self.pool)
        .await?;
        Ok(rated < RATED_A_DAY)
    }
}

/// The task that saves finished games, one at a time.
pub struct GameSaver {
    task: JoinHandle<()>,
    stop: watch::Sender<bool>,
}

impl GameSaver {
    pub fn start(store: AccountStore, games: mpsc::Receiver<FinishedGame>) -> Self {
        Self::retrying(store, games, RETRY_AFTER)
    }

    pub(super) fn retrying(store: AccountStore, games: mpsc::Receiver<FinishedGame>, retry_after: Duration) -> Self {
        let (stop, stopping) = watch::channel(false);
        Self { task: tokio::spawn(save_all(store, games, retry_after, stopping)), stop }
    }

    /// The server stops: tries once more to save the games still waiting.
    pub async fn finish(self) {
        let _ = self.stop.send(true);
        if tokio::time::timeout(FINISH_WITHIN, self.task).await.is_err() {
            log::error!("stopped before every finished game was saved");
        }
    }
}

async fn save_all(
    store: AccountStore,
    mut games: mpsc::Receiver<FinishedGame>,
    retry_after: Duration,
    mut stopping: watch::Receiver<bool>,
) {
    loop {
        let game = tokio::select! {
            game = games.recv() => game,
            _ = stopping.wait_for(|stop| *stop), if !games.is_closed() => {
                games.close(); // What is already in it still comes out.
                continue;
            }
        };
        let Some(game) = game else { return };
        while let Err(error) = store.save_game(&game).await {
            if is_refused(&error) {
                log::error!("game={} is lost, the database refused it: {error}", game.id);
                break;
            }
            if *stopping.borrow() {
                log::error!("game={} is lost with {} more, the server stops: {error}", game.id, games.len());
                return;
            }
            log::error!("game={} is not saved, trying again in {}s: {error}", game.id, retry_after.as_secs());
            tokio::select! {
                _ = tokio::time::sleep(retry_after) => {}
                _ = stopping.wait_for(|stop| *stop) => {}
            }
        }
    }
}

/// Whether the database would refuse the game every time: a bug of ours, which must not keep the
/// games behind it waiting. A missing user is not one: the account was deleted just then.
fn is_refused(error: &sqlx::Error) -> bool {
    const MISSING_USER: &str = "23503";
    let code = error.as_database_error().and_then(|error| error.code());
    code.is_some_and(|code| code.starts_with("22") || (code.starts_with("23") && code != MISSING_USER))
}
