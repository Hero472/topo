use std::time::Instant;

use actix_web::{HttpRequest, web};
use serde::{Deserialize, Serialize};

use crate::{
    app_state::AppState,
    core::player::PlayerId,
    infrastructure::accounts::service::{AccountPlayer, LOGIN_COOKIE},
    infrastructure::http::{caller::Caller, error::ApiError},
    infrastructure::stores::session_store::{clean_player_name, guest_name},
};

/// Most sessions the server keeps, whatever their IPs: the last guard for memory.
const MAX_SESSIONS: usize = 200_000;

#[derive(Serialize)]
pub struct CreateSessionResponse {
    /// Secret: the client keeps it and sends it to open a WebSocket.
    pub token: String,
    /// Public: what the other players see.
    pub player_id: PlayerId,
    pub name: String,
    /// Whether they play as their account, and not as a guest.
    pub account: bool,
}

#[derive(Serialize)]
pub struct RenameResponse {
    /// The new name, cleaned.
    pub name: String,
}

#[derive(Deserialize)]
pub struct NameRequest {
    pub name: Option<String>,
}

/// `POST /api/session`: starts a session to play with. Whoever is logged in plays as their
/// account. Everyone else is a guest, with the name the client remembered, or a guest name
/// like `guest-k3m9p`.
pub async fn create_session(
    req: HttpRequest,
    state: web::Data<AppState>,
    body: Option<web::Json<NameRequest>>,
) -> Result<web::Json<CreateSessionResponse>, ApiError> {
    let name = match body.and_then(|body| body.into_inner().name) {
        Some(name) => clean_player_name(&name).map_err(ApiError::Invalid)?,
        None => guest_name(),
    };
    if !state.may_create_session(&req) {
        return Err(ApiError::TooManySessions);
    }
    let (account, mut sessions) = loop {
        let logouts = state.sessions.lock().unwrap().logouts();
        // Guests have no cookie, so they never wait for the database.
        let account = match (&state.accounts, req.cookie(LOGIN_COOKIE)) {
            (Some(accounts), Some(cookie)) => accounts.player(cookie.value()).await,
            _ => None,
        };
        let sessions = state.sessions.lock().unwrap();
        // If someone logged out meanwhile, it may be them: a session started now would outlive
        // the login. So look again.
        if account.is_none() || sessions.logouts() == logouts {
            break (account, sessions);
        }
    };
    if sessions.count() >= MAX_SESSIONS {
        log::error!("the server is full: {MAX_SESSIONS} sessions");
        return Err(ApiError::ServerFull);
    }
    let response = match account {
        Some(AccountPlayer { player_id, name: own_name, login }) => {
            let name = own_name.unwrap_or(name);
            let token = sessions.create_for_account(Instant::now(), player_id, name.clone(), login);
            CreateSessionResponse { token, player_id, name, account: true }
        }
        None => {
            let (token, player_id) = sessions.create(Instant::now(), name.clone());
            CreateSessionResponse { token, player_id, name, account: false }
        }
    };
    Ok(web::Json(response))
}

/// `PUT /api/session/name`: renames the player, at once in every room they are in.
pub async fn rename_session(
    caller: Caller,
    state: web::Data<AppState>,
    body: web::Json<NameRequest>,
) -> Result<web::Json<RenameResponse>, ApiError> {
    let name = clean_player_name(body.into_inner().name.as_deref().unwrap_or_default()).map_err(ApiError::Invalid)?;
    let (player_id, is_account) = {
        let mut sessions = state.sessions.lock().unwrap();
        (sessions.rename(&caller.token, name.clone(), Instant::now())?, sessions.is_account(&caller.token))
    };
    // Rooms don't say who is in them, so every room is told; the others ignore it.
    let rooms: Vec<_> = state.rooms.lock().unwrap().values().cloned().collect();
    for room in rooms {
        room.rename(player_id, name.clone());
    }
    if let (true, Some(accounts)) = (is_account, &state.accounts)
        && let Err(error) = accounts.save_name(player_id, &name).await
    {
        log::error!("account={player_id} could not save a new name: {error}");
        return Err(ApiError::NameNotSaved);
    }
    Ok(web::Json(RenameResponse { name }))
}

#[cfg(test)]
mod tests {
    use actix_web::{App, test};

    use super::*;
    use crate::infrastructure::limits::rate_limit::KeyedLimiter;

    #[actix_web::test]
    async fn post_session_returns_a_token_the_server_knows() {
        let state = web::Data::new(AppState::for_tests(KeyedLimiter::new(0.0, 2.0)));
        let app = test::init_service(
            App::new().app_data(state.clone()).route("/api/session", web::post().to(create_session)),
        )
        .await;

        let req = test::TestRequest::post().uri("/api/session").peer_addr(PEER).to_request();
        let body: serde_json::Value = test::call_and_read_body_json(&app, req).await;

        let token = body["token"].as_str().unwrap();
        let player_id = state.sessions.lock().unwrap().resolve(token, Instant::now()).unwrap();
        assert_eq!(body["player_id"], serde_json::to_value(player_id).unwrap());

        // The test limiter allows two per IP and never refills.
        let second = test::TestRequest::post().uri("/api/session").peer_addr(PEER).to_request();
        assert!(test::call_service(&app, second).await.status().is_success());
        let third = test::TestRequest::post().uri("/api/session").peer_addr(PEER).to_request();
        assert_eq!(test::call_service(&app, third).await.status(), 429);
    }

    #[actix_web::test]
    async fn a_session_has_a_name_the_player_can_change_a_few_times() {
        let state = web::Data::new(AppState::for_tests(KeyedLimiter::new(0.0, 5.0)));
        let app = test::init_service(
            App::new()
                .app_data(state.clone())
                .route("/api/session", web::post().to(create_session))
                .route("/api/session/name", web::put().to(rename_session)),
        )
        .await;
        let create = |body: Option<serde_json::Value>| {
            let req = test::TestRequest::post().uri("/api/session").peer_addr(PEER);
            match body {
                Some(body) => req.set_json(body),
                None => req,
            }
            .to_request()
        };

        let guest: serde_json::Value = test::call_and_read_body_json(&app, create(None)).await;
        assert!(guest["name"].as_str().unwrap().starts_with("guest-"));
        let named: serde_json::Value =
            test::call_and_read_body_json(&app, create(Some(serde_json::json!({ "name": " Pedro " })))).await;
        assert_eq!(named["name"], "Pedro", "the name the client remembered, cleaned");
        assert_eq!(test::call_service(&app, create(Some(serde_json::json!({ "name": "P" })))).await.status(), 400);

        let token = guest["token"].as_str().unwrap().to_string();
        let rename = |name: &str| {
            test::TestRequest::put()
                .uri("/api/session/name")
                .insert_header(("Authorization", format!("Bearer {token}")))
                .set_json(serde_json::json!({ "name": name }))
                .to_request()
        };
        for name in ["Ana", "Ana B", "Ana C"] {
            assert_eq!(test::call_service(&app, rename(name)).await.status(), 200);
        }
        assert_eq!(test::call_service(&app, rename("Spam")).await.status(), 429);
        let (_, name) = state.sessions.lock().unwrap().guest(&token, Instant::now()).unwrap();
        assert_eq!(name, "Ana C");
    }

    const PEER: std::net::SocketAddr =
        std::net::SocketAddr::new(std::net::IpAddr::V4(std::net::Ipv4Addr::new(203, 0, 113, 7)), 40000);
}
