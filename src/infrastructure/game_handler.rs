use actix_web::{web, HttpRequest, HttpResponse};
use serde::{Deserialize, Serialize};

use crate::{
    app_state::AppState, core::{game::state::Seconds, game_id::GameId}, infrastructure::room::room_handler::RoomHandle, utils::invite_code::InviteCode,
};

/// Open rooms one session may have created. A room counts until it closes
/// (everyone left, or it expired).
const MAX_ROOMS_PER_CREATOR: usize = 3;
/// Most rooms the server runs at once, whoever created them: the last guard for memory.
const MAX_ROOMS: usize = 5_000;

#[derive(Deserialize)]
pub struct CreateGameRequest {
    pub duration_seconds: u64,
    /// Let visitors watch once both seats are taken. Off unless the creator turns it on.
    #[serde(default)]
    pub allow_spectators: bool,
}


#[derive(Serialize)]
pub struct CreateGameResponse {
    pub game_id: GameId,
    pub invite_code: String
}

pub async fn create_game(
    req: HttpRequest,
    state: web::Data<AppState>,
    request: web::Json<CreateGameRequest>,
) -> HttpResponse {
    let Some(creator) = state.session_player(&req) else {
        return HttpResponse::Unauthorized().json(serde_json::json!({ "error": "Missing or unknown session token" }));
    };
    let duration = request.duration_seconds;

    if !(30..=300).contains(&duration) {
        return HttpResponse::BadRequest().json(serde_json::json!({
            "error": "Duration must be between 30 seconds and 5 minutes"
        }));
    }

    let game_id = GameId::new();

    {
        // Checked and inserted under one lock, so two requests can't both take the last place.
        let mut rooms = state.rooms.lock().unwrap();
        if rooms.len() >= MAX_ROOMS {
            return HttpResponse::ServiceUnavailable().json(serde_json::json!({ "error": "Server busy, try again later" }));
        }
        if rooms.values().filter(|room| room.creator == Some(creator)).count() >= MAX_ROOMS_PER_CREATOR {
            return HttpResponse::TooManyRequests().json(serde_json::json!({
                "error": "You already have too many open games"
            }));
        }
        let room = RoomHandle::new_arc(
            game_id.clone(),
            Seconds(duration),
            request.allow_spectators,
            creator,
            state.room_shutdown_tx.clone(),
        );
        rooms.insert(game_id.clone(), room);
    }

    let invite_code = {
        let mut codes = state.invite_codes.lock().unwrap();
        codes.create_code(game_id.clone())
    }.to_string();

    HttpResponse::Ok().json(CreateGameResponse {
        game_id,
        invite_code,
    })
}

pub async fn get_game_status(
    state: web::Data<AppState>,
    path: web::Path<String>,
) -> HttpResponse {
    let invite_code = InviteCode(path.into_inner());
    
    let codes = state.invite_codes.lock().unwrap();
    match codes.resolve(&invite_code) {
        Some(game_id) => {
            // Double-check that the room actually still exists in memory
            let rooms = state.rooms.lock().unwrap();
            if rooms.contains_key(game_id) {
                HttpResponse::Ok().json(serde_json::json!({ "exists": true }))
            } else {
                // 410 Gone is the perfect HTTP status for "existed, but is now closed"
                HttpResponse::Gone().json(serde_json::json!({ "error": "Game session has ended" }))
            }
        }
        None => {
            HttpResponse::NotFound().json(serde_json::json!({ "error": "Invalid or expired game invite code" }))
        }
    }
}
#[cfg(test)]
mod tests {
    use std::time::Instant;

    use actix_web::{test, App};

    use super::*;
    use crate::infrastructure::rate_limit::KeyedLimiter;

    /// POSTs a new game with an optional session token and returns the status code.
    macro_rules! create {
        ($app:expr, $token:expr) => {{
            let mut req = test::TestRequest::post().uri("/api/games").set_json(serde_json::json!({ "duration_seconds": 60 }));
            if let Some(token) = $token {
                req = req.insert_header(("Authorization", format!("Bearer {token}")));
            }
            test::call_service(&$app, req.to_request()).await.status().as_u16()
        }};
    }

    #[actix_web::test]
    async fn games_need_a_session_and_are_limited_per_session() {
        let state = web::Data::new(AppState::for_tests(KeyedLimiter::new(1.0, 10.0)));
        let (alice, _) = state.sessions.lock().unwrap().create(Instant::now());
        let (bob, _) = state.sessions.lock().unwrap().create(Instant::now());
        let app = test::init_service(
            App::new().app_data(state.clone()).route("/api/games", web::post().to(create_game)),
        ).await;

        assert_eq!(create!(app, None::<&str>), 401);
        assert_eq!(create!(app, Some("unknown")), 401);

        for _ in 0..MAX_ROOMS_PER_CREATOR {
            assert_eq!(create!(app, Some(&alice)), 200);
        }
        assert_eq!(create!(app, Some(&alice)), 429);
        // Someone else, even on the same network, is not affected.
        assert_eq!(create!(app, Some(&bob)), 200);
    }
}
