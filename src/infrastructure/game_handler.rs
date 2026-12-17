use actix_web::{web, HttpRequest, HttpResponse};
use serde::{Deserialize, Serialize};

use crate::{
    app_state::AppState, core::game_id::GameId, infrastructure::room::{listing::{Listed, PublicRoom}, room_handler::RoomHandle, settings::RoomSettings}, utils::invite_code::InviteCode,
};

/// Open rooms one session may have created. A room counts until it closes
/// (everyone left, or it expired).
const MAX_ROOMS_PER_CREATOR: usize = 3;
/// Most rooms the server runs at once, whoever created them: the last guard for memory.
const MAX_ROOMS: usize = 5_000;
/// Most rooms `GET /api/rooms` returns.
const MAX_LISTED: usize = 50;

#[derive(Deserialize)]
pub struct CreateGameRequest {
    /// Left out, or any field left out, means the default.
    #[serde(default)]
    pub settings: RoomSettings,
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
    let CreateGameRequest { settings } = request.into_inner();
    if let Err(error) = settings.validate() {
        return HttpResponse::BadRequest().json(serde_json::json!({ "error": error }));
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
            settings,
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

/// Public rooms with a player waiting for an opponent, newest first.
pub async fn list_rooms(state: web::Data<AppState>) -> HttpResponse {
    let mut open = open_rooms(&state);
    open.sort_by_key(|room| std::cmp::Reverse(room.created_at));
    open.truncate(MAX_LISTED);
    HttpResponse::Ok().json(open)
}

/// Every room listed right now, in no order.
fn open_rooms(state: &AppState) -> Vec<PublicRoom> {
    // Read under the registry lock, then let it go before taking the invite codes' lock.
    let listed: Vec<(GameId, u64, Listed)> = state
        .rooms
        .lock()
        .unwrap()
        .iter()
        .filter_map(|(game_id, room)| Some((game_id.clone(), room.created_at, room.listed.lock().unwrap().clone()?)))
        .collect();
    let codes = state.invite_codes.lock().unwrap();
    listed
        .into_iter()
        .filter_map(|(game_id, created_at, Listed { host_name, settings })| {
            Some(PublicRoom { invite_code: codes.code_of(&game_id)?.to_string(), host_name, settings, created_at })
        })
        .collect()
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
            let mut req = test::TestRequest::post().uri("/api/games").set_json(serde_json::json!({ "settings": { "turn_seconds": 60 } }));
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

    /// Puts a room in the registry with an invite code and, if given, a listing.
    fn add_room(state: &AppState, n: u64, host: Option<&str>) -> String {
        let game_id = GameId(format!("game{n}"));
        let (cmd_tx, _) = tokio::sync::mpsc::unbounded_channel();
        let mut room = RoomHandle::new_with_tx(cmd_tx);
        room.created_at = n;
        *room.listed.lock().unwrap() = host.map(|name| Listed { host_name: name.into(), settings: RoomSettings::default() });
        state.rooms.lock().unwrap().insert(game_id.clone(), std::sync::Arc::new(room));
        state.invite_codes.lock().unwrap().create_code(game_id).to_string()
    }

    #[actix_web::test]
    async fn the_room_list_shows_listed_rooms_newest_first() {
        let state = web::Data::new(AppState::for_tests(KeyedLimiter::new(1.0, 10.0)));
        let old = add_room(&state, 1, Some("Alice"));
        add_room(&state, 2, None);
        let new = add_room(&state, 3, Some("Bob"));
        let app = test::init_service(App::new().app_data(state.clone()).route("/api/rooms", web::get().to(list_rooms))).await;

        let rooms: serde_json::Value = test::call_and_read_body_json(&app, test::TestRequest::get().uri("/api/rooms").to_request()).await;
        let rows: Vec<(&str, &str)> = rooms.as_array().unwrap().iter()
            .map(|r| (r["invite_code"].as_str().unwrap(), r["host_name"].as_str().unwrap()))
            .collect();
        assert_eq!(rows, [(new.as_str(), "Bob"), (old.as_str(), "Alice")]);
    }
}
