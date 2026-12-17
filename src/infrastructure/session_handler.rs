use std::time::Instant;

use actix_web::{web, HttpRequest, HttpResponse};
use serde::Serialize;

use crate::{app_state::AppState, core::player::PlayerId};

#[derive(Serialize)]
pub struct CreateSessionResponse {
    /// Secret: the client keeps it and sends it to open a WebSocket.
    pub token: String,
    /// Public: what the other players see.
    pub player_id: PlayerId,
}

/// `POST /api/session`: starts a guest session.
pub async fn create_session(req: HttpRequest, state: web::Data<AppState>) -> HttpResponse {
    if !state.may_create(&req) {
        return HttpResponse::TooManyRequests().json(serde_json::json!({ "error": "Too many sessions, try again later" }));
    }
    let (token, player_id) = state.sessions.lock().unwrap().create(Instant::now());
    HttpResponse::Ok().json(CreateSessionResponse { token, player_id })
}

#[cfg(test)]
mod tests {
    use std::{collections::HashMap, sync::{Arc, Mutex}};

    use actix_web::{test, App};
    use tokio::sync::mpsc;

    use super::*;
    use crate::infrastructure::{
        allowed_origins::AllowedOrigins, invite_code_store::InviteCodeStore, rate_limit::KeyedLimiter,
        session_store::SessionStore,
    };

    #[actix_web::test]
    async fn post_session_returns_a_token_the_server_knows() {
        let (room_shutdown_tx, _rx) = mpsc::unbounded_channel();
        let state = web::Data::new(AppState {
            rooms: Arc::new(Mutex::new(HashMap::new())),
            room_shutdown_tx,
            invite_codes: Arc::new(Mutex::new(InviteCodeStore::new())),
            sessions: Arc::new(Mutex::new(SessionStore::new())),
            allowed_origins: AllowedOrigins::from_env(),
            create_limiter: Arc::new(Mutex::new(KeyedLimiter::new(0.0, 2.0))),
        });
        let app = test::init_service(
            App::new().app_data(state.clone()).route("/api/session", web::post().to(create_session)),
        ).await;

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

    const PEER: std::net::SocketAddr = std::net::SocketAddr::new(
        std::net::IpAddr::V4(std::net::Ipv4Addr::new(203, 0, 113, 7)), 40000,
    );
}
