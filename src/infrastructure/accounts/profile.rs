//! `/api/profile`: what someone who is logged in sees about their own games.

use actix_web::web;
use serde::Deserialize;
use smith_auth::{AuthError, CurrentUser};
use uuid::Uuid;

use super::service::AccountService;
use super::stats::{ProfileStats, RivalOrder, RivalsPage};
use crate::core::player::PlayerId;

/// Time zone names are shorter than this.
const MAX_TIME_ZONE: usize = 64;

/// The routes, for a scope that only lets in who is logged in.
pub(super) fn routes(accounts: AccountService) -> impl FnOnce(&mut web::ServiceConfig) {
    move |cfg| {
        cfg.app_data(web::Data::new(accounts))
            .route("/stats", web::get().to(stats))
            .route("/rivals", web::get().to(rivals));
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
    stats.map(web::Json).ok_or_else(|| AuthError::Internal(format!("account={} has just gone", user.id)))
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

fn player(user: &CurrentUser) -> Result<PlayerId, AuthError> {
    Uuid::parse_str(&user.id).map(PlayerId).map_err(|error| AuthError::Internal(error.to_string()))
}

fn failed(error: sqlx::Error) -> AuthError {
    AuthError::Internal(format!("could not count the games of a profile: {error}"))
}
