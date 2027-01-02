// Main entry point for the Actix Web application

use actix_cors::Cors;
use actix_web::middleware::from_fn;
use actix_web::{App, HttpServer, web};
use tokio::sync::mpsc;
use topo::app_state::AppState;
use topo::infrastructure::accounts::http::account_routes;
use topo::infrastructure::background;
use topo::infrastructure::http::{health::VERSION, request_log::log_request, routes::routes};
use topo::infrastructure::limits::allowed_origins::AllowedOrigins;
use topo::infrastructure::room::finished::FinishedGames;

#[tokio::main]
async fn main() -> std::io::Result<()> {
    // Without RUST_LOG, env_logger would only show errors.
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    // Crashes go to the same log as everything else.
    std::panic::set_hook(Box::new(|panic| log::error!("crash: {panic}")));
    log::info!("starting version={VERSION}");
    // The trained bots are read now, so a broken one stops the server here, not in a game.
    topo::ai::ladder::load_all();

    let (room_shutdown_tx, closed_rooms) = mpsc::unbounded_channel();
    let (finished_games, to_save) = FinishedGames::queue();
    let state = web::Data::new(AppState::from_env(room_shutdown_tx, finished_games));
    let saver = state.accounts.as_ref().map(|accounts| accounts.save_games(to_save));
    log::info!("allowed origins: {}", state.allowed_origins.iter().collect::<Vec<_>>().join(", "));
    background::spawn_all(&state, closed_rooms);

    log::info!("listening on port 8080");

    let server = HttpServer::new(move || {
        App::new()
            .wrap(cors(&state.allowed_origins))
            .wrap(from_fn(log_request))
            .app_data(state.clone())
            .configure(account_routes(state.accounts.as_ref()))
            .configure(routes)
    })
    .bind("0.0.0.0:8080")?
    // Open sockets would hold it back for 30 seconds, and Fly only waits 5.
    .shutdown_timeout(1)
    .run();

    let server_handle = server.handle();
    tokio::spawn(async move {
        tokio::signal::ctrl_c().await.expect("failed to listen for ctrl-c");
        log::info!("stopping: open games end now");
        server_handle.stop(true).await;
    });

    let stopped = server.await;
    if let Some(saver) = saver {
        saver.finish().await;
    }
    stopped
}

fn cors(allowed_origins: &AllowedOrigins) -> Cors {
    allowed_origins
        .iter()
        .fold(Cors::default(), |cors, origin| cors.allowed_origin(origin))
        .allowed_methods(vec!["GET", "POST", "PUT", "OPTIONS"])
        .allowed_headers(vec!["Content-Type", "Authorization"])
        .max_age(3600)
}
