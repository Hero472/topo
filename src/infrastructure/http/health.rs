//! `GET /health`: whether the server can still run games, and how busy it is.

use actix_web::{HttpResponse, web};
use serde::Serialize;

use crate::app_state::AppState;

/// The commit this server was built from; the Docker build sets it.
pub const VERSION: &str = match option_env!("GIT_SHA") {
    Some(sha) if !sha.is_empty() => sha,
    _ => "dev",
};

#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct Health {
    pub status: &'static str,
    pub version: &'static str,
    pub uptime_seconds: u64,
    /// Public rooms with someone in them, waiting or playing. Private rooms and games against
    /// bots are left out, since this answer is open to everyone.
    pub rooms: usize,
    pub connections: usize,
}

impl Health {
    /// `None` if a crash left shared state unusable: every request would fail from then on.
    pub fn of(state: &AppState) -> Option<Self> {
        if state.invite_codes.is_poisoned() || state.sessions.is_poisoned() {
            return None;
        }
        Some(Self {
            status: "ok",
            version: VERSION,
            uptime_seconds: state.started_at.elapsed().as_secs(),
            rooms: state.rooms.lock().ok()?.values().filter(|room| room.listed.is_public()).count(),
            connections: state.open_sockets.count(),
        })
    }
}

pub async fn health(state: web::Data<AppState>) -> HttpResponse {
    match Health::of(&state) {
        Some(health) => HttpResponse::Ok().json(health),
        None => {
            log::error!("unhealthy: a crash left shared state unusable, the server needs a restart");
            HttpResponse::ServiceUnavailable().json(serde_json::json!({ "status": "broken", "version": VERSION }))
        }
    }
}

#[cfg(test)]
mod tests {
    use actix_web::{App, test};

    use super::*;
    use crate::core::{game_id::GameId, player::PlayerId};
    use crate::infrastructure::limits::rate_limit::KeyedLimiter;
    use crate::infrastructure::room::{
        handle::RoomHandle,
        settings::{RoomSettings, Visibility},
    };

    #[actix_web::test]
    async fn says_ok_with_counts_until_a_crash_breaks_the_room_list() {
        let state = web::Data::new(AppState::for_tests(KeyedLimiter::new(1.0, 10.0)));
        let app = test::init_service(App::new().app_data(state.clone()).route("/health", web::get().to(health))).await;
        let _socket = state.open_sockets.open("203.0.113.1".parse().unwrap());

        let body: serde_json::Value =
            test::call_and_read_body_json(&app, test::TestRequest::get().uri("/health").to_request()).await;
        assert_eq!((&body["status"], &body["rooms"], &body["connections"]), (&"ok".into(), &0.into(), &1.into()));

        let rooms = state.rooms.clone();
        let _ = std::thread::spawn(move || {
            let _held = rooms.lock().unwrap();
            panic!("on purpose, for this test");
        })
        .join();
        let response = test::call_service(&app, test::TestRequest::get().uri("/health").to_request()).await;
        assert_eq!(response.status().as_u16(), 503);
    }

    #[actix_web::test]
    async fn only_public_rooms_are_counted() {
        let state = AppState::for_tests(KeyedLimiter::new(1.0, 10.0));
        let mut sockets = vec![];
        for (n, visibility) in [Visibility::Public, Visibility::Private, Visibility::Public].into_iter().enumerate() {
            let (closed, _) = tokio::sync::mpsc::unbounded_channel();
            let (game_id, player) = (GameId(format!("game{n}")), PlayerId(uuid::Uuid::from_u128(n as u128)));
            let room = RoomHandle::new_arc(
                game_id.clone(),
                RoomSettings { visibility, ..RoomSettings::default() },
                player,
                None,
                state.thinkers.clone(),
                state.finished_games.clone(),
                closed,
            );
            sockets.push(room.attach(player, "Alice".into(), false, None));
            // The room answers after it has seated the player and updated its listing.
            room.preview(None, None).await.unwrap();
            state.rooms.lock().unwrap().insert(game_id, room);
        }

        assert_eq!(Health::of(&state).unwrap().rooms, 2);
    }
}
