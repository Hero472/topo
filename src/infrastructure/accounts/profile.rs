//! `/api/profile`: what someone who is logged in sees about their own games.

use actix_web::{HttpResponse, web};
use serde::Deserialize;
use smith_auth::{AuthError, CurrentUser};
use uuid::Uuid;

use super::http::unreadable;
use super::leaderboard::LeaderboardSetting;
use super::service::AccountService;
use super::stats::{ProfileStats, RivalOrder, RivalsPage};
use crate::core::player::PlayerId;

/// Time zone names are shorter than this.
const MAX_TIME_ZONE: usize = 64;

/// The routes, for a scope that only lets in who is logged in.
pub(super) fn routes(accounts: AccountService) -> impl FnOnce(&mut web::ServiceConfig) {
    move |cfg| {
        cfg.app_data(web::Data::new(accounts))
            .app_data(web::JsonConfig::default().error_handler(|error, _| unreadable(error)))
            .route("/stats", web::get().to(stats))
            .route("/rivals", web::get().to(rivals))
            .route("/leaderboard", web::get().to(leaderboard_setting))
            .route("/leaderboard", web::put().to(set_leaderboard_setting));
    }
}

#[derive(Deserialize)]
struct StatsQuery {
    /// The browser's time zone, which says when a day ends. UTC if left out or unknown.
    tz: Option<String>,
}

/// `GET /api/profile/stats`
async fn stats(
    accounts: web::Data<AccountService>,
    user: CurrentUser,
    query: web::Query<StatsQuery>,
) -> Result<web::Json<ProfileStats>, AuthError> {
    let time_zone = query.tz.as_deref().filter(|name| name.len() <= MAX_TIME_ZONE && !name.contains('\0'));
    let stats = accounts.store.stats(player(&user)?, time_zone.unwrap_or("UTC")).await.map_err(failed)?;
    stats.map(web::Json).ok_or_else(|| gone(&user))
}

#[derive(Deserialize)]
struct RivalsQuery {
    #[serde(default)]
    sort: RivalOrder,
    #[serde(default)]
    page: u32,
}

/// `GET /api/profile/rivals`
async fn rivals(
    accounts: web::Data<AccountService>,
    user: CurrentUser,
    query: web::Query<RivalsQuery>,
) -> Result<web::Json<RivalsPage>, AuthError> {
    accounts.store.rivals(player(&user)?, query.sort, query.page).await.map(web::Json).map_err(failed)
}

/// `GET /api/profile/leaderboard`
async fn leaderboard_setting(
    accounts: web::Data<AccountService>,
    user: CurrentUser,
) -> Result<web::Json<LeaderboardSetting>, AuthError> {
    let setting = accounts.store.leaderboard_setting(player(&user)?).await.map_err(failed)?;
    setting.map(web::Json).ok_or_else(|| gone(&user))
}

/// `PUT /api/profile/leaderboard`
async fn set_leaderboard_setting(
    accounts: web::Data<AccountService>,
    user: CurrentUser,
    setting: web::Json<LeaderboardSetting>,
) -> Result<HttpResponse, AuthError> {
    accounts.store.set_leaderboard_setting(player(&user)?, *setting).await.map_err(failed)?;
    accounts.leaderboard.forget().await;
    Ok(HttpResponse::NoContent().finish())
}

fn player(user: &CurrentUser) -> Result<PlayerId, AuthError> {
    Uuid::parse_str(&user.id).map(PlayerId).map_err(|error| AuthError::Internal(error.to_string()))
}

fn gone(user: &CurrentUser) -> AuthError {
    AuthError::Internal(format!("account={} has just gone", user.id))
}

fn failed(error: sqlx::Error) -> AuthError {
    AuthError::Internal(format!("could not read or change a profile: {error}"))
}
