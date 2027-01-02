//! Statistics on a real Postgres. How to run them is in `tests.rs`.

use std::time::{Duration, SystemTime};

use actix_web::http::Method;
use actix_web::{App, test};
use serde_json::{Value, json};
use sqlx::types::chrono::{DateTime, Utc};
use uuid::Uuid;

use super::AccountStore;
use super::games_tests::{account, game, guest, user};
use super::http::account_routes;
use super::http_tests::{Browser, registration, server, state};
use super::stats::{RIVALS_PER_PAGE, Rating, Results, RivalOrder, Streak};
use super::tests::{store, unique};
use crate::ai::ladder::BotChoice;
use crate::core::player::{PlayerId, PlayerIdx};
use crate::infrastructure::http::routes::routes;
use crate::infrastructure::room::finished::{Contestant, FinishedGame};
use crate::infrastructure::room::result::EndReason;

const MINUTE: Duration = Duration::from_secs(60);

/// Saves a game `one` won (`Some(0)`), lost (`Some(1)`) or drew, that ended at `ended_at`.
async fn save(store: &AccountStore, one: Contestant, two: Contestant, winner: Option<usize>, ended_at: SystemTime) {
    let reason = if winner.is_some() { EndReason::Cleared } else { EndReason::NoMovesLeft };
    let played = FinishedGame { winner: winner.map(PlayerIdx), reason, ended_at, duration: MINUTE, ..game(one, two) };
    store.save_game(&played).await.unwrap();
}

fn time(text: &str) -> SystemTime {
    text.parse::<DateTime<Utc>>().unwrap().into()
}

fn bot() -> Contestant {
    Contestant::Bot(BotChoice::Rex)
}

#[tokio::test]
#[ignore = "needs Postgres"]
async fn results_and_streaks_count_people_and_time_counts_bots_too() {
    let store = store().await;
    let (ana, bob) = (user(&store).await, user(&store).await);
    let stats = async |id| store.stats(PlayerId(id), "UTC").await.unwrap().unwrap();
    let empty = stats(ana).await;
    assert_eq!(empty.results, Results { games: 0, wins: 0, losses: 0, draws: 0 });
    assert_eq!((empty.win_streak, empty.time_played_ms, empty.days.total), (Streak::default(), 0, 0));
    assert!(empty.member_since > 1_700_000_000_000);

    let start = SystemTime::now() - 60 * MINUTE;
    // Ana: won, won, (lost to a bot), won as the second player, drew, won against a guest.
    let at = |n: u32| start + n * MINUTE;
    save(&store, account(ana), account(bob), Some(0), at(0)).await;
    save(&store, account(ana), account(bob), Some(0), at(1)).await;
    save(&store, account(ana), bot(), Some(1), at(2)).await;
    save(&store, account(bob), account(ana), Some(1), at(3)).await;
    save(&store, account(ana), account(bob), None, at(4)).await;
    save(&store, account(ana), guest(), Some(0), at(5)).await;

    let hers = stats(ana).await;
    assert_eq!(hers.results, Results { games: 5, wins: 4, losses: 0, draws: 1 });
    assert_eq!(hers.win_streak, Streak { current: 1, best: 3 }, "the bot ends no streak, the draw does");
    assert_eq!(hers.time_played_ms, 6 * 60_000);
    assert_eq!(hers.days.calendar.iter().map(|day| day.games).sum::<u32>(), 6);

    let his = stats(bob).await;
    assert_eq!(his.results, Results { games: 4, wins: 0, losses: 3, draws: 1 });
    assert_eq!(his.win_streak, Streak::default());
    assert!(store.stats(PlayerId(Uuid::new_v4()), "UTC").await.unwrap().is_none());
}

#[tokio::test]
#[ignore = "needs Postgres"]
async fn the_rating_counts_rated_games_and_remembers_the_best() {
    let store = store().await;
    let (ana, bob) = (user(&store).await, user(&store).await);
    let rating = async |id| store.stats(PlayerId(id), "UTC").await.unwrap().unwrap().rating;
    assert_eq!(rating(ana).await, Rating { current: 1200, best: 1200, games: 0 });

    let start = SystemTime::now() - 60 * MINUTE;
    let play = async |n: u32, winner: usize, rated| {
        let winner = Some(PlayerIdx(winner));
        let played = FinishedGame { winner, rated, ended_at: start + n * MINUTE, ..game(account(ana), account(bob)) };
        store.save_game(&played).await.unwrap();
    };
    for (n, winner) in [0, 0, 1, 1, 1].into_iter().enumerate() {
        play(n as u32, winner, true).await;
    }
    play(5, 0, false).await;
    // 1212, 1223, 1209, 1196, 1184: what Ana gains, Bob loses.
    assert_eq!(rating(ana).await, Rating { current: 1184, best: 1223, games: 5 });
    assert_eq!(rating(bob).await, Rating { current: 1216, best: 1216, games: 5 });
}

#[tokio::test]
#[ignore = "needs Postgres"]
async fn a_game_counts_for_the_day_it_ended_where_the_player_is() {
    let store = store().await;
    let ana = user(&store).await;
    // Chile went from UTC-3 to UTC-4 at the end of April 4, 2026. Each of these is just before
    // or after midnight there.
    for ended_at in ["2026-04-04T02:59:00Z", "2026-04-04T03:01:00Z", "2026-04-05T04:01:00Z", "2026-04-06T03:59:00Z"] {
        save(&store, account(ana), bot(), Some(0), time(ended_at)).await;
    }
    let days = async |tz: &str| {
        let days: Vec<String> = sqlx::query_scalar(
            "SELECT DISTINCT (ended_at AT TIME ZONE $2)::date::text AS day FROM games WHERE player1_id = $1 ORDER BY day",
        )
        .bind(ana)
        .bind(tz)
        .fetch_all(&store.pool)
        .await
        .unwrap();
        let stats = store.stats(PlayerId(ana), tz).await.unwrap().unwrap();
        assert_eq!(stats.days.total as usize, days.len());
        (stats.days.streak.best, days)
    };
    assert_eq!(
        days("America/Santiago").await,
        (3, ["2026-04-03", "2026-04-04", "2026-04-05"].map(String::from).into())
    );
    assert_eq!(days("UTC").await, (3, ["2026-04-04", "2026-04-05", "2026-04-06"].map(String::from).into()));
    for unknown in ["Mars/Olympus", "", "'; DROP TABLE games; --"] {
        let stats = store.stats(PlayerId(ana), unknown).await.unwrap().unwrap();
        assert_eq!(stats.days.total, 3, "{unknown:?} is UTC");
    }
}

#[tokio::test]
#[ignore = "needs Postgres"]
async fn rivals_are_accounts_in_order_and_in_pages() {
    let store = store().await;
    let (ana, bob, eve) = (user(&store).await, user(&store).await, user(&store).await);
    let now = SystemTime::now();
    for winner in [Some(0), Some(1), None] {
        save(&store, account(ana), account(bob), winner, now).await;
    }
    save(&store, account(eve), account(ana), Some(1), now).await;
    save(&store, account(ana), guest(), Some(1), now).await;
    save(&store, account(ana), bot(), Some(1), now).await;
    store.set_display_name(PlayerId(bob), "Bobby").await.unwrap();

    let rivals = async |order| {
        let page = store.rivals(PlayerId(ana), order, 0).await.unwrap();
        assert!(!page.more);
        page.rivals
    };
    let most_played = rivals(RivalOrder::Games).await;
    assert_eq!(most_played.iter().map(|rival| rival.player_id.0).collect::<Vec<_>>(), [bob, eve]);
    assert_eq!(most_played[0].name.as_deref(), Some("Bobby"));
    assert_eq!(most_played[0].results, Results { games: 3, wins: 1, losses: 1, draws: 1 });
    assert!(most_played[1].name.as_deref().unwrap().starts_with("player-"), "the username");
    assert_eq!(rivals(RivalOrder::WinRate).await[0].player_id.0, eve);

    let deleted = smith_auth::UserStore::delete(&store, &bob.to_string()).await.unwrap();
    assert!(deleted);
    assert_eq!(rivals(RivalOrder::Games).await.len(), 1);
    assert_eq!(store.stats(PlayerId(ana), "UTC").await.unwrap().unwrap().results.games, 5, "her totals stay");

    for _ in 0..RIVALS_PER_PAGE {
        save(&store, account(ana), account(user(&store).await), Some(0), now).await;
    }
    let first = store.rivals(PlayerId(ana), RivalOrder::Games, 0).await.unwrap();
    let second = store.rivals(PlayerId(ana), RivalOrder::Games, 1).await.unwrap();
    assert_eq!((first.rivals.len(), first.more), (RIVALS_PER_PAGE as usize, true));
    assert_eq!((second.rivals.len(), second.more), (1, false));
    assert!(!first.rivals.contains(&second.rivals[0]));
    assert!(store.rivals(PlayerId(ana), RivalOrder::Games, u32::MAX).await.unwrap().rivals.is_empty());
}

#[actix_web::test]
#[ignore = "needs Postgres"]
async fn a_profile_is_only_for_whoever_is_logged_in() {
    let state = state().await;
    let app = server!(state);
    let mut ana = Browser::new();
    let (get, stats, rivals) = (Method::GET, "/api/profile/stats?tz=America/Santiago", "/api/profile/rivals");
    for path in [stats, rivals] {
        assert_eq!(ana.send(&app, get.clone(), path, &[], Value::Null).await.0, 401);
    }

    let name = unique("ana");
    let (_, body) = ana.send(&app, Method::POST, "/api/auth/register", &[], registration(&name[..16])).await;
    let id: Uuid = body["user"]["id"].as_str().unwrap().parse().unwrap();
    let store = store().await;
    save(&store, account(id), account(user(&store).await), Some(0), SystemTime::now()).await;

    let (status, body) = ana.send(&app, get.clone(), stats, &[], Value::Null).await;
    assert_eq!((status, &body["results"]["wins"], &body["days"]["streak"]["current"]), (200, &json!(1), &json!(1)));
    assert_eq!(body["rating"], json!({ "current": 1200, "best": 1200, "games": 0 }));
    assert_eq!(body["days"]["calendar"][0]["day"], body["days"]["today"]);
    let (status, body) = ana.send(&app, get.clone(), rivals, &[], Value::Null).await;
    assert_eq!((status, body["rivals"].as_array().unwrap().len(), &body["more"]), (200, 1, &json!(false)));
    let (status, _) = ana.send(&app, get.clone(), "/api/profile/rivals?sort=win_rate&page=1", &[], Value::Null).await;
    assert_eq!(status, 200);
    assert_eq!(ana.send(&app, get, "/api/profile/rivals?sort=id;--", &[], Value::Null).await.0, 400);
}

#[actix_web::test]
#[ignore = "needs Postgres"]
async fn nobody_sees_the_profile_of_someone_else() {
    let state = state().await;
    let app = server!(state);
    let (mut ana, mut eve) = (Browser::new(), Browser::new());
    let mut ids = vec![];
    for browser in [&mut ana, &mut eve] {
        let name = unique("who");
        let (_, body) = browser.send(&app, Method::POST, "/api/auth/register", &[], registration(&name[..16])).await;
        ids.push(body["user"]["id"].as_str().unwrap().to_string());
    }
    let store = store().await;
    let id = ids[0].parse().unwrap();
    save(&store, account(id), account(user(&store).await), Some(0), SystemTime::now()).await;
    let (_, session) = ana.send(&app, Method::POST, "/api/session", &[], json!({})).await;
    let bearer = format!("Bearer {}", session["token"].as_str().unwrap());

    // Whatever Eve adds to the request, she gets her own, which is empty.
    let hers = &ids[0];
    for extra in [String::new(), format!("?id={hers}"), format!("?player_id={hers}&user_id={hers}")] {
        let headers = [("Authorization", bearer.as_str())];
        let (status, stats) =
            eve.send(&app, Method::GET, &format!("/api/profile/stats{extra}"), &headers, Value::Null).await;
        assert_eq!((status, &stats["results"]["games"]), (200, &json!(0)));
        let (status, rivals) =
            eve.send(&app, Method::GET, &format!("/api/profile/rivals{extra}"), &headers, Value::Null).await;
        assert_eq!((status, &rivals["rivals"]), (200, &json!([])));
    }
    for path in [format!("/api/profile/{hers}"), format!("/api/profile/{hers}/stats"), format!("/api/auth/{hers}")] {
        assert_eq!(eve.send(&app, Method::GET, &path, &[], Value::Null).await.0, 404, "{path}");
    }
    // Ana's session to play with is not a login: only her cookie opens her profile.
    let headers = [("Authorization", bearer.as_str())];
    assert_eq!(Browser::new().send(&app, Method::GET, "/api/profile/stats", &headers, Value::Null).await.0, 401);
    let (_, stats) = ana.send(&app, Method::GET, "/api/profile/stats", &[], Value::Null).await;
    assert_eq!(stats["results"]["games"], 1);
}
