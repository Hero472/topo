//! The leaderboard on a real Postgres. How to run them is in `tests.rs`.

use actix_web::http::Method;
use actix_web::{App, test};
use serde_json::{Value, json};
use uuid::Uuid;

use super::AccountStore;
use super::games_tests::{database_of_its_own, user};
use super::http::account_routes;
use super::http_tests::{Browser, registration, server, state_of};
use super::leaderboard::{LastLeaderboard, Leaderboard};
use super::settings::Extras;
use crate::core::player::PlayerId;
use crate::infrastructure::http::routes::routes;

/// Saves `count` rated games in which `one` gained `change` points and `two` lost them.
async fn rated(store: &AccountStore, one: Uuid, two: Uuid, count: i32, change: i16) {
    sqlx::query(
        "INSERT INTO games (id, player1_id, player2_id, winner, end_reason, ended_at, duration_ms, moves, rating_change)
         SELECT gen_random_uuid(), $1, $2, 1, 'cleared', now(), 1, '', $4 FROM generate_series(1, $3)",
    )
    .bind(one)
    .bind(two)
    .bind(count)
    .bind(change)
    .execute(&store.pool)
    .await
    .unwrap();
}

async fn named(store: &AccountStore, name: &str) -> Uuid {
    let id = user(store).await;
    store.set_display_name(PlayerId(id), name).await.unwrap();
    id
}

/// Each player's name, rating and games, in order.
fn rows(leaderboard: &Leaderboard) -> Vec<(&str, i32, u32)> {
    leaderboard.players.iter().map(|player| (player.name.as_str(), player.rating, player.games)).collect()
}

#[tokio::test]
#[ignore = "needs Postgres"]
async fn the_best_players_with_enough_games_come_first() {
    let store = database_of_its_own().await;
    let count = async || LastLeaderboard::default().get(&store).await.unwrap();
    assert_eq!(rows(&count().await), []);

    let (ana, bob, eve) = (named(&store, "Ana").await, named(&store, "Bob").await, named(&store, "Eve").await);
    rated(&store, ana, bob, 19, 2).await;
    assert_eq!(rows(&count().await), [], "19 games are not enough");
    rated(&store, bob, ana, 1, 5).await;
    rated(&store, eve, bob, 19, 1).await;
    let leaderboard = count().await;
    assert_eq!(rows(&leaderboard), [("Ana", 1233, 20), ("Bob", 1148, 39)], "from both seats, and Eve has only 19");
    assert_eq!(leaderboard.min_games, 20);

    let set = async |query: &str, id: Uuid| sqlx::query(query).bind(id).execute(&store.pool).await.unwrap();
    set("UPDATE users SET blocked_at = now() WHERE id = $1", ana).await;
    assert_eq!(rows(&count().await), [("Bob", 1148, 39)], "blocked");
    set("UPDATE users SET blocked_until = now() WHERE id = $1", ana).await;
    assert_eq!(count().await.players.len(), 2, "not anymore");
    set("UPDATE users SET display_name = NULL, username = NULL WHERE id = $1", ana).await;
    assert_eq!(count().await.players.len(), 1, "without a name");
    set("DELETE FROM users WHERE id = $1", ana).await;
    assert_eq!(rows(&count().await), [("Bob", 1148, 39)], "Bob keeps his games against a deleted account");
}

#[actix_web::test]
#[ignore = "needs Postgres"]
async fn anyone_sees_it_and_who_hides_is_gone_at_once() {
    let store = database_of_its_own().await;
    let state = state_of(store.clone(), Extras::default()).await;
    let app = server!(state);
    let (get, put) = (Method::GET, Method::PUT);
    let (board, setting) = ("/api/leaderboard", "/api/profile/leaderboard");
    let (mut ana, mut guest) = (Browser::new(), Browser::new());
    let (_, body) = ana.send(&app, Method::POST, "/api/auth/register", &[], registration("ana")).await;
    let id: Uuid = body["user"]["id"].as_str().unwrap().parse().unwrap();
    rated(&store, id, user(&store).await, 20, 3).await;

    let (status, body) = guest.send(&app, get.clone(), board, &[], Value::Null).await;
    assert_eq!(status, 200);
    assert_eq!(body["players"][0], json!({ "name": "ana", "rating": 1260, "games": 20 }), "nothing else about her");
    assert_eq!((body["players"].as_array().unwrap().len(), &body["min_games"]), (2, &json!(20)));

    // For a minute, it is not counted again.
    rated(&store, id, user(&store).await, 1, 3).await;
    assert_eq!(guest.send(&app, get.clone(), board, &[], Value::Null).await.1, body);

    for method in [&get, &put] {
        let (status, _) = guest.send(&app, method.clone(), setting, &[], json!({ "hidden": true })).await;
        assert_eq!(status, 401);
    }
    assert_eq!(ana.send(&app, get.clone(), setting, &[], Value::Null).await, (200, json!({ "hidden": false })));
    let (status, error) = ana.send(&app, put.clone(), setting, &[], json!({ "hidden": "yes" })).await;
    assert_eq!((status, &error["code"]), (400, &json!("invalid")));
    let elsewhere = [("Sec-Fetch-Site", "cross-site")];
    let (status, _) = ana.send(&app, put.clone(), setting, &elsewhere, json!({ "hidden": true })).await;
    assert_eq!(status, 403, "another site can't change it");

    for (hidden, players) in [(true, 1), (false, 2)] {
        assert_eq!(ana.send(&app, put.clone(), setting, &[], json!({ "hidden": hidden })).await.0, 204);
        assert_eq!(ana.send(&app, get.clone(), setting, &[], Value::Null).await.1, json!({ "hidden": hidden }));
        let (_, body) = guest.send(&app, get.clone(), board, &[], Value::Null).await;
        assert_eq!(body["players"].as_array().unwrap().len(), players);
        assert_eq!(body.to_string().contains("\"ana\""), !hidden);
    }
}
