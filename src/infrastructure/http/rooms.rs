use std::net::IpAddr;

use actix_web::{HttpRequest, HttpResponse, web};
use serde::{Deserialize, Serialize};

use crate::{
    app_state::AppState,
    core::{game_id::GameId, player::PlayerId},
    infrastructure::room::{
        handle::RoomHandle,
        listing::{Listed, PublicRoom},
        seat::JoinStatus,
        settings::{RoomSettings, Visibility},
    },
};

/// Open rooms one session may have created. A room counts until it closes
/// (everyone left, or it expired).
const MAX_ROOMS_PER_CREATOR: usize = 3;
/// Open rooms created from one IP, whatever the session: a new session is free, so the
/// limit above alone would let one machine take every room. Loose, since a school shares one.
const MAX_ROOMS_PER_IP: usize = 50;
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
    pub invite_code: String,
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
    let settings = match settings.validate() {
        Ok(settings) => settings,
        Err(error) => return HttpResponse::BadRequest().json(serde_json::json!({ "error": error })),
    };
    match open_room(&state, creator, state.client_ip(&req), settings) {
        Ok(created) => HttpResponse::Ok().json(created),
        Err(refused) => refused.response(),
    }
}

#[derive(Serialize)]
pub struct QuickMatchResponse {
    pub invite_code: String,
    /// True when no room matched, so a new one was opened and the caller waits in it.
    pub created: bool,
}

/// Finds an opponent: the longest-waiting public room with exactly these settings, or,
/// if none, a new public room that others' quick match will find.
pub async fn quick_match(
    req: HttpRequest,
    state: web::Data<AppState>,
    request: web::Json<CreateGameRequest>,
) -> HttpResponse {
    let Some(player) = state.session_player(&req) else {
        return HttpResponse::Unauthorized().json(serde_json::json!({ "error": "Missing or unknown session token" }));
    };
    // Strangers are matched on how they play, not on a name.
    let settings =
        RoomSettings { visibility: Visibility::Public, name: String::new(), ..request.into_inner().settings };
    let settings = match settings.validate() {
        Ok(settings) => settings,
        Err(error) => return HttpResponse::BadRequest().json(serde_json::json!({ "error": error })),
    };

    // Listed rooms have someone seated and online, so a match is never an empty room.
    let waiting = open_rooms(&state)
        .into_iter()
        .filter(|(creator, room)| *creator != Some(player) && room.settings == settings)
        .min_by_key(|(_, room)| room.created_at);
    if let Some((_, room)) = waiting {
        return HttpResponse::Ok().json(QuickMatchResponse { invite_code: room.invite_code, created: false });
    }
    // Asking again, even before connecting or after dropping, goes back to the same room.
    if let Some(invite_code) = own_waiting_room(&state, player, &settings).await {
        return HttpResponse::Ok().json(QuickMatchResponse { invite_code, created: true });
    }
    match open_room(&state, player, state.client_ip(&req), settings) {
        Ok(created) => HttpResponse::Ok().json(QuickMatchResponse { invite_code: created.invite_code, created: true }),
        Err(refused) => refused.response(),
    }
}

/// The invite code of a room `player` created with these settings that still has a seat for them.
async fn own_waiting_room(state: &AppState, player: PlayerId, settings: &RoomSettings) -> Option<String> {
    let own: Vec<_> = state
        .rooms
        .lock()
        .unwrap()
        .iter()
        .filter(|(_, room)| room.creator == Some(player))
        .map(|(game_id, room)| (game_id.clone(), room.clone()))
        .collect();
    for (game_id, room) in own {
        let Some(preview) = room.preview(Some(player), None).await else { continue };
        if &preview.settings == settings
            && preview.seats_free > 0
            && matches!(preview.join, JoinStatus::New | JoinStatus::Returning)
        {
            return state.invite_codes.lock().unwrap().code_of(&game_id).map(|code| code.to_string());
        }
    }
    None
}

/// Why a room was not opened.
#[derive(Debug, Clone, Copy)]
enum RoomRefused {
    ServerFull,
    TooManyOwn,
    TooManyFromNetwork,
}

impl RoomRefused {
    fn response(self) -> HttpResponse {
        let (mut response, error) = match self {
            Self::ServerFull => (HttpResponse::ServiceUnavailable(), "Server busy, try again later"),
            Self::TooManyOwn => (HttpResponse::TooManyRequests(), "You already have too many open games"),
            Self::TooManyFromNetwork => {
                (HttpResponse::TooManyRequests(), "Too many open games from your network, try again later")
            }
        };
        response.json(serde_json::json!({ "error": error }))
    }
}

/// Starts a room for `creator`, calling from `ip`, within the server's room limits.
fn open_room(
    state: &AppState,
    creator: PlayerId,
    ip: Option<IpAddr>,
    settings: RoomSettings,
) -> Result<CreateGameResponse, RoomRefused> {
    let game_id = GameId::random();

    {
        // Checked and inserted under one lock, so two requests can't both take the last place.
        let mut rooms = state.rooms.lock().unwrap();
        if rooms.len() >= MAX_ROOMS {
            log::error!("the server is full: {MAX_ROOMS} rooms open");
            return Err(RoomRefused::ServerFull);
        }
        if rooms.values().filter(|room| room.creator == Some(creator)).count() >= MAX_ROOMS_PER_CREATOR {
            return Err(RoomRefused::TooManyOwn);
        }
        if ip.is_some() && rooms.values().filter(|room| room.creator_ip == ip).count() >= MAX_ROOMS_PER_IP {
            return Err(RoomRefused::TooManyFromNetwork);
        }
        log::info!(
            "room={} created player={creator} visibility={:?} turn_seconds={} rooms={}",
            game_id.short(),
            settings.visibility,
            settings.turn_seconds.0,
            rooms.len() + 1
        );
        let room = RoomHandle::new_arc(
            game_id.clone(),
            settings,
            creator,
            ip,
            state.thinkers.clone(),
            state.room_shutdown_tx.clone(),
        );
        rooms.insert(game_id.clone(), room);
    }

    let invite_code = {
        let mut codes = state.invite_codes.lock().unwrap();
        codes.create_code(game_id.clone())
    }
    .to_string();

    Ok(CreateGameResponse { game_id, invite_code })
}

/// Public rooms with a player waiting for an opponent, newest first.
pub async fn list_rooms(state: web::Data<AppState>) -> HttpResponse {
    let mut open: Vec<PublicRoom> = open_rooms(&state).into_iter().map(|(_, room)| room).collect();
    open.sort_by_key(|room| std::cmp::Reverse(room.created_at));
    open.truncate(MAX_LISTED);
    HttpResponse::Ok().json(open)
}

/// Every room listed right now with its creator, in no order.
fn open_rooms(state: &AppState) -> Vec<(Option<PlayerId>, PublicRoom)> {
    // Read under the registry lock, then let it go before taking the invite codes' lock.
    let listed: Vec<(GameId, Option<PlayerId>, u64, Listed)> = state
        .rooms
        .lock()
        .unwrap()
        .iter()
        .filter_map(|(game_id, room)| {
            Some((game_id.clone(), room.creator, room.created_at, room.listed.open.lock().unwrap().clone()?))
        })
        .collect();
    let codes = state.invite_codes.lock().unwrap();
    listed
        .into_iter()
        .filter_map(|(game_id, creator, created_at, Listed { host_name, settings })| {
            Some((
                creator,
                PublicRoom { invite_code: codes.code_of(&game_id)?.to_string(), host_name, settings, created_at },
            ))
        })
        .collect()
}

/// What an invite opens, shown before joining. A session token, if sent, tells the
/// caller whether they would be back in their own seat.
#[derive(Deserialize)]
pub struct PreviewQuery {
    /// The invite link's key, if the caller has the link.
    key: Option<String>,
}

pub async fn get_game_status(
    req: HttpRequest,
    state: web::Data<AppState>,
    path: web::Path<String>,
    query: web::Query<PreviewQuery>,
) -> HttpResponse {
    let Ok(room) = state.room_by_code(&req, &path) else {
        return HttpResponse::TooManyRequests()
            .json(serde_json::json!({ "error": "Too many wrong invite codes, try again later" }));
    };
    match room {
        Some(room) => match room.preview(state.session_player(&req), query.into_inner().key).await {
            Some(preview) => HttpResponse::Ok().json(preview),
            None => room_not_found(),
        },
        None => room_not_found(),
    }
}

fn room_not_found() -> HttpResponse {
    HttpResponse::NotFound().json(serde_json::json!({ "error": "No game with that code. It may have ended." }))
}
#[cfg(test)]
mod tests {
    use std::time::Instant;

    use actix_web::{App, test};

    use super::*;
    use crate::core::game::state::Seconds;
    use crate::infrastructure::limits::rate_limit::{KeyedLimiter, WRONG_CODE_BURST};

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
        let (alice, _) = state
            .sessions
            .lock()
            .unwrap()
            .create(Instant::now(), crate::infrastructure::stores::session_store::guest_name());
        let (bob, _) = state
            .sessions
            .lock()
            .unwrap()
            .create(Instant::now(), crate::infrastructure::stores::session_store::guest_name());
        let app =
            test::init_service(App::new().app_data(state.clone()).route("/api/games", web::post().to(create_game)))
                .await;

        assert_eq!(create!(app, None::<&str>), 401);
        assert_eq!(create!(app, Some("unknown")), 401);

        for _ in 0..MAX_ROOMS_PER_CREATOR {
            assert_eq!(create!(app, Some(&alice)), 200);
        }
        assert_eq!(create!(app, Some(&alice)), 429);
        // Someone else, even on the same network, is not affected.
        assert_eq!(create!(app, Some(&bob)), 200);
    }

    #[actix_web::test]
    async fn new_sessions_do_not_get_one_ip_more_rooms() {
        let state = AppState::for_tests(KeyedLimiter::new(1.0, 10.0));
        let (ip, other) = ("203.0.113.1".parse().ok(), "203.0.113.2".parse().ok());
        let open =
            |n: usize, ip| open_room(&state, PlayerId(uuid::Uuid::from_u128(n as u128)), ip, RoomSettings::default());

        // A new player for every room, as someone filling the server would do.
        assert!((0..MAX_ROOMS_PER_IP).all(|n| open(n, ip).is_ok()));
        assert_eq!(open(1000, ip).err().unwrap().response().status().as_u16(), 429);
        assert!(open(1000, other).is_ok(), "other IPs are not affected");
    }

    /// Puts a room in the registry with an invite code and, if given, a listing.
    fn add_room(state: &AppState, n: u64, host: Option<&str>) -> String {
        add_room_with(state, n, host, RoomSettings::default(), None)
    }

    fn add_room_with(
        state: &AppState,
        n: u64,
        host: Option<&str>,
        settings: RoomSettings,
        creator: Option<PlayerId>,
    ) -> String {
        let game_id = GameId(format!("game{n}"));
        let (cmd_tx, _) = tokio::sync::mpsc::unbounded_channel();
        let mut room = RoomHandle::new_with_tx(cmd_tx);
        room.created_at = n;
        room.creator = creator;
        *room.listed.open.lock().unwrap() =
            host.map(|name| Listed { host_name: name.into(), settings: settings.clone() });
        state.rooms.lock().unwrap().insert(game_id.clone(), std::sync::Arc::new(room));
        state.invite_codes.lock().unwrap().create_code(game_id).to_string()
    }

    #[actix_web::test]
    async fn an_invite_shows_its_room_and_wrong_codes_are_limited_per_ip() {
        let state = web::Data::new(AppState::for_tests(KeyedLimiter::new(1.0, 10.0)));
        let (_, alice) = state
            .sessions
            .lock()
            .unwrap()
            .create(Instant::now(), crate::infrastructure::stores::session_store::guest_name());
        let code = open_room(&state, alice, None, RoomSettings::default()).ok().unwrap().invite_code;
        let app = test::init_service(
            App::new().app_data(state.clone()).route("/api/games/{code}", web::get().to(get_game_status)),
        )
        .await;
        let get = |code: &str, ip: &str| {
            test::TestRequest::get()
                .uri(&format!("/api/games/{code}"))
                .peer_addr(format!("{ip}:1000").parse().unwrap())
                .to_request()
        };

        // Typed in capitals with a space, as phones do.
        let typed = format!("{} {}", code[..3].to_uppercase(), &code[3..]).replace(' ', "%20");
        let preview: serde_json::Value = test::call_and_read_body_json(&app, get(&typed, "10.0.0.1")).await;
        assert_eq!(
            (preview["seats_free"].as_u64(), preview["join"].as_str()),
            (Some(2), Some("no_host")),
            "private, empty, and the caller has no link"
        );

        for _ in 0..WRONG_CODE_BURST as usize {
            assert_eq!(test::call_service(&app, get("zzzzzz", "10.0.0.1")).await.status().as_u16(), 404);
        }
        assert_eq!(
            test::call_service(&app, get(&code, "10.0.0.1")).await.status().as_u16(),
            429,
            "even the right code"
        );
        assert_eq!(
            test::call_service(&app, get(&code, "10.0.0.2")).await.status().as_u16(),
            200,
            "other IPs are not affected"
        );
    }

    #[actix_web::test]
    async fn the_room_list_shows_listed_rooms_newest_first() {
        let state = web::Data::new(AppState::for_tests(KeyedLimiter::new(1.0, 10.0)));
        let old = add_room(&state, 1, Some("Alice"));
        add_room(&state, 2, None);
        let new = add_room(&state, 3, Some("Bob"));
        let app =
            test::init_service(App::new().app_data(state.clone()).route("/api/rooms", web::get().to(list_rooms))).await;

        let rooms: serde_json::Value =
            test::call_and_read_body_json(&app, test::TestRequest::get().uri("/api/rooms").to_request()).await;
        let rows: Vec<(&str, &str)> = rooms
            .as_array()
            .unwrap()
            .iter()
            .map(|r| (r["invite_code"].as_str().unwrap(), r["host_name"].as_str().unwrap()))
            .collect();
        assert_eq!(rows, [(new.as_str(), "Bob"), (old.as_str(), "Alice")]);
    }

    #[actix_web::test]
    async fn quick_match_joins_the_longest_waiting_room_with_the_same_settings() {
        let state = web::Data::new(AppState::for_tests(KeyedLimiter::new(1.0, 10.0)));
        let (carol, carol_id) = state
            .sessions
            .lock()
            .unwrap()
            .create(Instant::now(), crate::infrastructure::stores::session_store::guest_name());
        let public = |turn| RoomSettings {
            turn_seconds: Seconds(turn),
            visibility: Visibility::Public,
            ..RoomSettings::default()
        };
        add_room_with(&state, 1, Some("Alice"), public(90), None);
        let _older_own = add_room_with(&state, 2, Some("Carol"), public(60), Some(carol_id));
        let oldest = add_room_with(&state, 3, Some("Bob"), public(60), None);
        add_room_with(&state, 4, Some("Dan"), public(60), None);
        let app = test::init_service(
            App::new().app_data(state.clone()).route("/api/quick-match", web::post().to(quick_match)),
        )
        .await;

        let quick_match = |settings: serde_json::Value, token: Option<String>| {
            let mut req =
                test::TestRequest::post().uri("/api/quick-match").set_json(serde_json::json!({ "settings": settings }));
            if let Some(token) = token {
                req = req.insert_header(("Authorization", format!("Bearer {token}")));
            }
            req.to_request()
        };

        let found: serde_json::Value = test::call_and_read_body_json(
            &app,
            quick_match(serde_json::json!({ "name": "ignored" }), Some(carol.clone())),
        )
        .await;
        assert_eq!(
            found,
            serde_json::json!({ "invite_code": oldest, "created": false }),
            "her own older room is skipped"
        );

        let opened: serde_json::Value = test::call_and_read_body_json(
            &app,
            quick_match(serde_json::json!({ "turn_seconds": 120 }), Some(carol.clone())),
        )
        .await;
        assert_eq!(opened["created"], true);
        assert_eq!(state.rooms.lock().unwrap().len(), 5, "a new room is waiting for the next player");

        // Pressing it again and again, without ever connecting, opens nothing new.
        for _ in 0..5 {
            let again: serde_json::Value = test::call_and_read_body_json(
                &app,
                quick_match(serde_json::json!({ "turn_seconds": 120 }), Some(carol.clone())),
            )
            .await;
            assert_eq!(again, opened);
        }
        assert_eq!(state.rooms.lock().unwrap().len(), 5);

        let anonymous = test::call_service(&app, quick_match(serde_json::json!({}), None)).await;
        assert_eq!(anonymous.status().as_u16(), 401);
    }
}
