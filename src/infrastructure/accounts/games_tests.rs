//! Saving games on a real Postgres. How to run them is in `tests.rs`.

use std::cell::Cell;
use std::time::{Duration, Instant, SystemTime};

use smith_auth::UserStore;
use uuid::Uuid;

use super::AccountStore;
use super::games::GameSaver;
use super::tests::{new_user, store, unique};
use crate::ai::ladder::BotChoice;
use crate::core::player::{PlayerId, PlayerIdx};
use crate::infrastructure::room::finished::{Contestant, FinishedGame, FinishedGames};
use crate::infrastructure::room::result::EndReason;

pub const DAY: Duration = Duration::from_secs(24 * 60 * 60);

#[derive(Debug, PartialEq, sqlx::FromRow)]
struct Row {
    player1_id: Option<Uuid>,
    player2_id: Option<Uuid>,
    guest_name: Option<String>,
    bot: Option<String>,
    winner: Option<i16>,
    end_reason: String,
    duration_ms: i32,
    moves: Vec<u8>,
}

async fn find(store: &AccountStore, game: &FinishedGame) -> Option<Row> {
    sqlx::query_as("SELECT * FROM games WHERE id = $1").bind(game.id).fetch_optional(&store.pool).await.unwrap()
}

pub async fn user(store: &AccountStore) -> Uuid {
    UserStore::create(store, new_user(&unique("player"))).await.unwrap().id.parse().unwrap()
}

/// An empty database, for a test that breaks it or counts everyone in it.
pub async fn database_of_its_own() -> AccountStore {
    let name = unique("own").replace('-', "_");
    sqlx::query(&format!("CREATE DATABASE {name} TEMPLATE template0")).execute(&store().await.pool).await.unwrap();
    let url = std::env::var("TEST_DATABASE_URL").unwrap();
    let (server, _) = url.rsplit_once('/').unwrap();
    let store = AccountStore::open(&format!("{server}/{name}")).unwrap();
    store.migrate().await.unwrap();
    store
}

pub fn account(id: Uuid) -> Contestant {
    Contestant::Account(PlayerId(id))
}

pub fn guest() -> Contestant {
    Contestant::Guest("Ñandú 🦀".into())
}

pub fn game(one: Contestant, two: Contestant) -> FinishedGame {
    FinishedGame {
        id: Uuid::new_v4(),
        players: [one, two],
        rated: false,
        winner: Some(PlayerIdx(1)),
        reason: EndReason::Cleared,
        ended_at: SystemTime::now(),
        duration: Duration::from_millis(61_234),
        moves: vec![1, 2, 0, 255],
    }
}

#[tokio::test]
#[ignore = "needs Postgres"]
async fn a_game_is_saved_once_with_both_players() {
    let store = store().await;
    let (ana, bob) = (user(&store).await, user(&store).await);
    let won = game(account(ana), account(bob));
    for _ in 0..2 {
        store.save_game(&won).await.unwrap();
    }
    let row = Row {
        player1_id: Some(ana),
        player2_id: Some(bob),
        guest_name: None,
        bot: None,
        winner: Some(2),
        end_reason: "cleared".into(),
        duration_ms: 61_234,
        moves: vec![1, 2, 0, 255],
    };
    assert_eq!(find(&store, &won).await, Some(row));

    let with_guest = game(guest(), account(ana));
    store.save_game(&with_guest).await.unwrap();
    let row = find(&store, &with_guest).await.unwrap();
    assert_eq!((row.player1_id, row.player2_id, row.guest_name), (None, Some(ana), Some("Ñandú 🦀".into())));

    let drawn = FinishedGame {
        winner: None,
        reason: EndReason::NoMovesLeft,
        ..game(account(ana), Contestant::Bot(BotChoice::Rex))
    };
    store.save_game(&drawn).await.unwrap();
    let row = find(&store, &drawn).await.unwrap();
    assert_eq!((row.winner, row.bot.as_deref(), row.end_reason.as_str()), (None, Some("rex"), "no_moves_left"));
}

#[tokio::test]
#[ignore = "needs Postgres"]
async fn rated_games_move_both_ratings_and_others_move_none() {
    let store = store().await;
    let (ana, bob) = (user(&store).await, user(&store).await);
    let ratings = async || {
        (store.rating(PlayerId(ana)).await.unwrap().current, store.rating(PlayerId(bob)).await.unwrap().current)
    };
    // One a day, so that the limit of each day never matters.
    let day = Cell::new(0);
    let rated = |one, two, winner: Option<usize>| FinishedGame {
        rated: true,
        ended_at: SystemTime::now() + day.replace(day.get() + 1) * DAY,
        winner: winner.map(PlayerIdx),
        reason: if winner.is_some() { EndReason::Cleared } else { EndReason::NoMovesLeft },
        ..game(one, two)
    };
    store.save_game(&game(account(ana), account(bob))).await.unwrap();
    assert_eq!(ratings().await, (1200, 1200), "not rated");

    let first = rated(account(ana), account(bob), Some(1));
    for _ in 0..2 {
        store.save_game(&first).await.unwrap();
        assert_eq!(ratings().await, (1188, 1212), "counted once");
    }
    // Ana is the weaker one now, so she wins more than 12. She sits in the other seat.
    store.save_game(&rated(account(bob), account(ana), Some(1))).await.unwrap();
    assert_eq!(ratings().await, (1201, 1199));
    for _ in 0..3 {
        store.save_game(&rated(account(ana), account(bob), Some(0))).await.unwrap();
    }
    assert_eq!(ratings().await, (1234, 1166));
    store.save_game(&rated(account(ana), account(bob), None)).await.unwrap();
    assert_eq!(ratings().await, (1232, 1168), "a draw favors the weaker one");

    // What Ana won stays hers without Bob, but a game saved after he left has no one to take from.
    assert!(UserStore::delete(&store, &bob.to_string()).await.unwrap());
    store.save_game(&rated(account(ana), account(bob), Some(0))).await.unwrap();
    assert_eq!(store.rating(PlayerId(ana)).await.unwrap().current, 1232);
}

#[tokio::test]
#[ignore = "needs Postgres"]
async fn two_players_have_three_rated_games_in_24_hours() {
    let store = store().await;
    let (ana, bob, eve) = (user(&store).await, user(&store).await, user(&store).await);
    let start = SystemTime::now() - 2 * DAY;
    let is_rated = async |one, two, after: Duration| {
        let played = FinishedGame { rated: true, ended_at: start + after, ..game(account(one), account(two)) };
        store.save_game(&played).await.unwrap();
        let change: Option<i16> = sqlx::query_scalar("SELECT rating_change FROM games WHERE id = $1")
            .bind(played.id)
            .fetch_one(&store.pool)
            .await
            .unwrap();
        change.is_some()
    };
    let minute = Duration::from_secs(60);
    for n in 0..3 {
        assert!(is_rated(ana, bob, n * minute).await);
    }
    assert!(!is_rated(ana, bob, 3 * minute).await);
    assert!(!is_rated(bob, ana, 4 * minute).await, "in the other seats it is the same pair");
    assert!(is_rated(ana, eve, 5 * minute).await, "each pair has its own limit");
    assert!(!is_rated(ana, bob, DAY - minute).await);
    assert!(is_rated(ana, bob, DAY).await, "the first one was 24 hours ago");
    assert!(!is_rated(ana, bob, DAY).await);
}

#[tokio::test]
#[ignore = "needs Postgres"]
async fn a_deleted_account_leaves_only_the_games_of_others() {
    let store = store().await;
    let (ana, bob) = (user(&store).await, user(&store).await);
    let delete = async |id: Uuid| UserStore::delete(&store, &id.to_string()).await.unwrap();
    let both = game(account(ana), account(bob));
    let alone = game(account(ana), guest());
    store.save_game(&both).await.unwrap();
    store.save_game(&alone).await.unwrap();

    assert!(delete(ana).await);
    assert!(!delete(ana).await, "already gone");
    assert!(find(&store, &alone).await.is_none());
    let row = find(&store, &both).await.unwrap();
    assert_eq!((row.player1_id, row.player2_id, row.winner), (None, Some(bob), Some(2)), "Bob still won it");

    // Games that were waiting to be saved meanwhile.
    let (late, late_alone) = (game(account(ana), account(bob)), game(account(ana), guest()));
    store.save_game(&late).await.unwrap();
    store.save_game(&late_alone).await.unwrap();
    assert_eq!(find(&store, &late).await.unwrap().player1_id, None);
    assert!(find(&store, &late_alone).await.is_none());

    assert!(delete(bob).await);
    assert!(find(&store, &both).await.is_none() && find(&store, &late).await.is_none(), "nobody is left");
}

#[tokio::test]
#[ignore = "needs Postgres"]
async fn two_players_who_leave_at_once_leave_no_game_behind() {
    let store = store().await;
    for _ in 0..20 {
        let (ana, bob) = (user(&store).await, user(&store).await);
        let played = game(account(ana), account(bob));
        store.save_game(&played).await.unwrap();
        let (ana, bob) = (ana.to_string(), bob.to_string());
        let (one, two) = tokio::join!(UserStore::delete(&store, &ana), UserStore::delete(&store, &bob));
        assert!(one.unwrap() && two.unwrap());
        assert!(find(&store, &played).await.is_none());
    }
}

#[tokio::test]
#[ignore = "needs Postgres"]
async fn games_wait_until_the_database_can_save_them() {
    let store = database_of_its_own().await;
    let ana = user(&store).await;
    sqlx::query("ALTER TABLE games RENAME TO broken").execute(&store.pool).await.unwrap();

    let (finished, games) = FinishedGames::queue();
    let saver = GameSaver::retrying(store.clone(), games, Duration::from_millis(50));
    let waiting = [game(account(ana), guest()), game(account(ana), Contestant::Bot(BotChoice::Rex))];
    for game in &waiting {
        finished.add(game.clone());
    }
    tokio::time::sleep(Duration::from_millis(300)).await;

    sqlx::query("ALTER TABLE broken RENAME TO games").execute(&store.pool).await.unwrap();
    let repaired = Instant::now();
    while find(&store, &waiting[1]).await.is_none() {
        assert!(repaired.elapsed() < Duration::from_secs(10), "never saved");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(find(&store, &waiting[0]).await.is_some());
    saver.finish().await;
}

#[tokio::test]
#[ignore = "needs Postgres"]
async fn a_server_that_stops_saves_what_is_waiting() {
    let store = store().await;
    let ana = user(&store).await;
    let (finished, games) = FinishedGames::queue();
    let waiting: Vec<_> = (0..20).map(|_| game(account(ana), guest())).collect();
    // A bug of ours must not hold up the others.
    finished.add(FinishedGame { winner: None, ..game(account(ana), guest()) });
    for game in &waiting {
        finished.add(game.clone());
    }
    GameSaver::start(store.clone(), games).finish().await;
    for game in &waiting {
        assert!(find(&store, game).await.is_some());
    }
}

#[tokio::test]
async fn stopping_does_not_wait_long_for_a_database_that_is_down() {
    let down = AccountStore::open("postgres://nobody@localhost:1/none").unwrap();
    let (finished, games) = FinishedGames::queue();
    finished.add(game(account(Uuid::new_v4()), guest()));
    let started = Instant::now();
    GameSaver::start(down, games).finish().await;
    assert!(started.elapsed() < Duration::from_secs(4));
}
