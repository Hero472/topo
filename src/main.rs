// Main entry point for the Actix Web application

use actix_web::middleware::from_fn;
use actix_web::web::PayloadConfig;
use actix_web::{App, HttpResponse, HttpServer, web};
use actix_cors::Cors;
use tokio::sync::mpsc;
use topo::app_state::AppState;
use topo::core::game_id::GameId;
use topo::infrastructure::http::rooms::{create_game, get_game_status, list_rooms, quick_match};
use topo::infrastructure::http::health::{Health, VERSION, health};
use topo::infrastructure::http::request_log::log_request;
use topo::infrastructure::ws::handler::ws_handler;
use topo::infrastructure::stores::invite_code_store::InviteCodeStore;
use topo::infrastructure::http::sessions::{create_session, rename_session};
use topo::infrastructure::stores::session_store::SessionStore;
use topo::infrastructure::limits::allowed_origins::AllowedOrigins;
use topo::infrastructure::limits::rate_limit::{ProxySecret, CONNECT_BURST, CONNECTS_PER_SECOND, KeyedLimiter, SESSION_BURST, SESSIONS_PER_SECOND, WRONG_CODE_BURST, WRONG_CODES_PER_SECOND};
use std::sync::{Arc, Mutex, PoisonError};
use std::collections::HashMap;

#[tokio::main]
async fn main() -> std::io::Result<()> {
    // Without RUST_LOG, env_logger would only show errors.
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    // Crashes go to the same log as everything else.
    std::panic::set_hook(Box::new(|panic| log::error!("crash: {panic}")));
    log::info!("starting version={VERSION}");

    let (shutdown_tx, mut shutdown_rx) = mpsc::unbounded_channel::<GameId>();
    
    let rooms_map = Arc::new(Mutex::new(HashMap::new()));
    let rooms_map_clone = Arc::clone(&rooms_map);

    let invite_codes_map = Arc::new(Mutex::new(InviteCodeStore::new()));
    let invite_codes_map_clone = Arc::clone(&invite_codes_map);

    tokio::spawn(async move {
        while let Some(room_id) = shutdown_rx.recv().await {
            // Even if a crash poisoned a lock: closed rooms must not pile up.
            rooms_map_clone.lock().unwrap_or_else(PoisonError::into_inner).remove(&room_id);
            invite_codes_map_clone.lock().unwrap_or_else(PoisonError::into_inner).remove_game(&room_id);
        }
    });

    let allowed_origins = AllowedOrigins::from_env();
    log::info!("allowed origins: {}", allowed_origins.iter().collect::<Vec<_>>().join(", "));

    let sessions = Arc::new(Mutex::new(SessionStore::new()));
    let session_limiter = Arc::new(Mutex::new(KeyedLimiter::new(SESSIONS_PER_SECOND, SESSION_BURST)));
    let code_limiter = Arc::new(Mutex::new(KeyedLimiter::new(WRONG_CODES_PER_SECOND, WRONG_CODE_BURST)));
    let connect_limiter = Arc::new(Mutex::new(KeyedLimiter::new(CONNECTS_PER_SECOND, CONNECT_BURST)));
    let (sessions_clone, limiter_clone, codes_clone) = (Arc::clone(&sessions), Arc::clone(&session_limiter), Arc::clone(&code_limiter));
    let connects_clone = Arc::clone(&connect_limiter);
    tokio::spawn(async move {
        let mut every = tokio::time::interval(std::time::Duration::from_secs(10 * 60));
        loop {
            every.tick().await;
            let now = std::time::Instant::now();
            sessions_clone.lock().unwrap().prune(now);
            limiter_clone.lock().unwrap().prune(now);
            codes_clone.lock().unwrap().prune(now);
            connects_clone.lock().unwrap().prune(now);
        }
    });

    let app_state = web::Data::new(AppState {
        started_at: std::time::Instant::now(),
        rooms: rooms_map,
        room_shutdown_tx: shutdown_tx,
        invite_codes: invite_codes_map,
        sessions,
        allowed_origins: allowed_origins.clone(),
        session_limiter,
        code_limiter,
        connect_limiter,
        open_sockets: Default::default(),
        proxy_secret: ProxySecret::from_env(),
    });

    let status_state = app_state.clone();
    tokio::spawn(async move {
        let mut every = tokio::time::interval(std::time::Duration::from_secs(10 * 60));
        every.tick().await; // The first one is immediate, and nothing has happened yet.
        loop {
            every.tick().await;
            if let Some(Health { uptime_seconds, rooms, connections, .. }) = Health::of(&status_state) {
                log::info!("status rooms={rooms} connections={connections} uptime_seconds={uptime_seconds}");
            }
        }
    });

    log::info!("listening on port 8080");

    let server = HttpServer::new(move || {
        let cors = allowed_origins.iter()
        .fold(Cors::default(), |cors, origin| cors.allowed_origin(origin))
        .allowed_methods(vec!["GET", "POST", "PUT", "OPTIONS"])
        .allowed_headers(vec!["Content-Type", "Authorization"])
        .max_age(3600);

        App::new()
            .wrap(cors)
            .wrap(from_fn(log_request))
            .app_data(app_state.clone())
            .app_data(PayloadConfig::new(1024))
            .app_data(web::JsonConfig::default().limit(1024))
            .route("/api/session", web::post().to(create_session))
            .route("/api/session/name", web::put().to(rename_session))
            .route("/api/games", web::post().to(create_game))
            .route("/api/games/{invite_code}", web::get().to(get_game_status))
            .route("/api/rooms", web::get().to(list_rooms))
            .route("/api/quick-match", web::post().to(quick_match))
            .route("/ws/{game_id}", web::get().to(ws_handler))
            .route("/health", web::get().to(health))
            .route("/{tail:.*}", web::get().to(|| async {
                HttpResponse::NotFound().body("not found")
            }))
    })
    .bind("0.0.0.0:8080")?
    .run();

    let server_handle = server.handle();

    tokio::spawn(async move {
        tokio::signal::ctrl_c().await.expect("failed to listen for ctrl-c");
        log::info!("stopping: open games end now");
        server_handle.stop(true).await;
    });


    server.await
}