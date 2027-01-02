//! Every address the server answers, the WebSocket's included.

use actix_web::{HttpResponse, web};

use crate::infrastructure::ws::handler::ws_handler;

use super::{
    error::ApiError,
    health::health,
    rooms::{create_game, get_game_status, list_rooms, quick_match},
    sessions::{create_session, rename_session},
};

/// Largest request body accepted, in bytes.
const MAX_BODY: usize = 1024;

pub fn routes(cfg: &mut web::ServiceConfig) {
    cfg.app_data(web::PayloadConfig::new(MAX_BODY))
        .app_data(web::JsonConfig::default().limit(MAX_BODY).error_handler(|error, _| ApiError::from(error).into()))
        .route("/api/session", web::post().to(create_session))
        .route("/api/session/name", web::put().to(rename_session))
        .route("/api/games", web::post().to(create_game))
        .route("/api/games/{invite_code}", web::get().to(get_game_status))
        .route("/api/rooms", web::get().to(list_rooms))
        .route("/api/quick-match", web::post().to(quick_match))
        .route("/ws/{game_id}", web::get().to(ws_handler))
        .route("/health", web::get().to(health))
        .route("/{tail:.*}", web::get().to(|| async { HttpResponse::NotFound().body("not found") }));
}

#[cfg(test)]
mod tests {
    use actix_web::{App, http::Method, test};

    use super::*;
    use crate::app_state::AppState;
    use crate::infrastructure::limits::rate_limit::KeyedLimiter;

    #[actix_web::test]
    async fn every_address_is_answered_and_large_bodies_are_refused() {
        let state = web::Data::new(AppState::for_tests(KeyedLimiter::new(1.0, 10.0)));
        let (token, _) = state.sessions.lock().unwrap().create(std::time::Instant::now(), "Alice".into());
        let app = test::init_service(App::new().app_data(state).configure(routes)).await;
        let answer = async |token: &str, method: Method, uri: &str, body: String| {
            let req = test::TestRequest::default()
                .method(method)
                .uri(uri)
                .insert_header(("Content-Type", "application/json"))
                .insert_header(("Authorization", format!("Bearer {token}")))
                .set_payload(body);
            test::call_service(&app, req.to_request()).await
        };
        let status = async |method, uri: &str, body| answer("", method, uri, body).await.status().as_u16();

        assert_eq!(status(Method::POST, "/api/session", "{}".into()).await, 200);
        assert_eq!(status(Method::GET, "/api/rooms", String::new()).await, 200);
        assert_eq!(status(Method::GET, "/health", String::new()).await, 200);
        // No session: refused by the route itself, not by "not found".
        assert_eq!(status(Method::PUT, "/api/session/name", "{}".into()).await, 401);
        assert_eq!(status(Method::POST, "/api/games", "{}".into()).await, 401);
        assert_eq!(status(Method::POST, "/api/quick-match", "{}".into()).await, 401);
        assert_eq!(status(Method::GET, "/nothing/here", String::new()).await, 404);

        let large = format!(r#"{{"name":"{}"}}"#, "x".repeat(MAX_BODY));
        assert_eq!(
            status(Method::PUT, "/api/session/name", large.clone()).await,
            401,
            "strangers' bodies are not read"
        );
        assert_eq!(answer(&token, Method::PUT, "/api/session/name", large.clone()).await.status(), 413);

        // Refusals, whoever makes them, say why in the same way.
        for (token, uri, body, why) in [
            ("", "/api/games", "{}", "Missing or unknown session token"),
            (&token, "/api/games", r#"{"settings":{"turn_seconds":1}}"#, "turn_seconds must be between 30 and 300"),
            (&token, "/api/games", "{", "The request body is not valid"),
            (&token, "/api/games", &large, "The request body is too large"),
        ] {
            let body: serde_json::Value =
                test::read_body_json(answer(token, Method::POST, uri, body.into()).await).await;
            assert_eq!(body, serde_json::json!({ "error": why }));
        }
    }
}
