//! `/api/auth`: registering, logging in and out, and more. All but `/delete` are the ready-made
//! routes of `smith-auth`. The routes of `/api/profile` are in `profile` and that of
//! `/api/leaderboard` in `leaderboard`, behind the same guard.

use actix_web::body::MessageBody;
use actix_web::dev::{Payload, ServiceRequest, ServiceResponse};
use actix_web::error::{InternalError, JsonPayloadError};
use actix_web::http::Method;
use actix_web::http::header::{HeaderName, HeaderValue};
use actix_web::middleware::{Next, from_fn};
use actix_web::{Error, HttpResponse, ResponseError, web};
use futures_util::stream;
use serde::Deserialize;
use smith_auth::{AuthError, CurrentUser};

use super::leaderboard::leaderboard;
use super::profile;
use super::service::AccountService;
use crate::app_state::AppState;

/// Where `smith-auth` reads the caller's address.
const FORWARDED_FOR: HeaderName = HeaderName::from_static("x-forwarded-for");

/// The routes, for `configure`. Without accounts they all answer 503.
pub fn account_routes(accounts: Option<&AccountService>) -> impl FnOnce(&mut web::ServiceConfig) + use<> {
    let accounts = accounts.cloned();
    move |cfg| {
        let scope = web::scope("/api/auth");
        let profile = web::scope("/api/profile");
        let everyone = web::resource("/api/leaderboard");
        match accounts {
            Some(accounts) => {
                let delete = web::resource("/delete")
                    .app_data(web::JsonConfig::default().error_handler(|error, _| unreadable(error)))
                    // Whoever registered with a wrong email can leave too.
                    .wrap(accounts.routes.login_required().allow_unverified())
                    .route(web::post().to(delete_account));
                cfg.service(scope.wrap(from_fn(guard)).service(delete).configure(accounts.routes.routes()));
                let login = accounts.routes.login_required().allow_unverified();
                let data = web::Data::new(accounts.clone());
                cfg.service(everyone.app_data(data).wrap(from_fn(guard)).route(web::get().to(leaderboard)));
                cfg.service(profile.wrap(login).wrap(from_fn(guard)).configure(profile::routes(accounts)));
            }
            None => {
                cfg.service(scope.default_service(web::to(async || unavailable())));
                cfg.service(profile.default_service(web::to(async || unavailable())));
                cfg.service(everyone.default_service(web::to(async || unavailable())));
            }
        }
    }
}

#[derive(Deserialize)]
struct DeleteForm {
    /// Left out by those who only log in with Google. They must have logged in just now.
    password: Option<String>,
}

/// `POST /api/auth/delete`: deletes the caller's account and everything about it, for good.
async fn delete_account(
    state: web::Data<AppState>,
    user: CurrentUser,
    form: web::Json<DeleteForm>,
) -> Result<HttpResponse, AuthError> {
    let Some(AccountService { accounts, cookie, .. }) = &state.accounts else { return Ok(unavailable()) };
    accounts.check_password(&user, form.password.as_deref()).await?;
    if let Err(error) = accounts.as_system().delete_user(&user.id).await {
        // They are locked out by now, so only we can finish it.
        log::error!("account={} was not deleted completely: {error}", user.id);
        return Err(error);
    }
    Ok(HttpResponse::NoContent().cookie(cookie.removal_cookie()).finish())
}

/// A body that can't be read, answered like `smith-auth` does on its own routes.
pub(super) fn unreadable(error: JsonPayloadError) -> Error {
    let answer = serde_json::json!({ "message": error.to_string(), "code": "invalid" });
    let response = HttpResponse::build(error.status_code()).json(answer);
    InternalError::from_response(error, response).into()
}

/// Like the errors of `smith-auth`.
fn unavailable() -> HttpResponse {
    HttpResponse::ServiceUnavailable().json(serde_json::json!({
        "message": "accounts are not available right now, you can play as a guest",
        "code": "accounts_unavailable",
    }))
}

/// What every request to these routes goes through first.
async fn guard(
    state: web::Data<AppState>,
    mut req: ServiceRequest,
    next: Next<impl MessageBody + 'static>,
) -> Result<ServiceResponse<impl MessageBody>, Error> {
    let Some(accounts) = state.accounts.as_ref().filter(|accounts| accounts.is_ready()) else {
        return Ok(req.into_response(unavailable()).map_into_boxed_body());
    };

    // Behind the site's proxy and Fly's, this header ends with the address of a proxy, and all
    // players would share its limits. So it is always replaced with the address we trust.
    let ip = state.client_ip(req.request()).and_then(|ip| HeaderValue::from_str(&ip.to_string()).ok());
    match ip {
        Some(ip) => req.headers_mut().insert(FORWARDED_FOR, ip),
        None => req.headers_mut().remove(FORWARDED_FOR),
    };

    // Everything that reads a password is not a GET.
    if *req.method() == Method::GET {
        return Ok(next.call(req).await?.map_into_boxed_body());
    }
    // The whole body first: a caller who sends it slowly must not keep others waiting.
    let body = match req.extract::<web::Bytes>().await {
        Ok(body) => body,
        Err(error) => return Ok(req.error_response(error).map_into_boxed_body()),
    };
    req.set_payload(Payload::Stream { payload: Box::pin(stream::once(async { Ok(body) })) });
    let _turn = accounts.passwords.acquire().await.expect("never closed");
    Ok(next.call(req).await?.map_into_boxed_body())
}

#[cfg(test)]
mod tests {
    use actix_web::{App, test};

    use super::*;
    use crate::infrastructure::accounts::AccountStore;
    use crate::infrastructure::http::routes::routes;
    use crate::infrastructure::limits::allowed_origins::AllowedOrigins;
    use crate::infrastructure::limits::rate_limit::KeyedLimiter;

    #[actix_web::test]
    async fn without_a_database_guests_still_play() {
        // Nothing listens there, as when Neon is down.
        let down = AccountStore::open("postgres://nobody@localhost:1/none").unwrap();
        let down = AccountService::new(down, &AllowedOrigins::from_env(), Default::default(), Default::default());
        for accounts in [None, Some(down)] {
            let state = AppState { accounts, ..AppState::for_tests(KeyedLimiter::new(1.0, 10.0)) };
            let state = web::Data::new(state);
            let app =
                App::new().app_data(state.clone()).configure(account_routes(state.accounts.as_ref())).configure(routes);
            let app = test::init_service(app).await;

            let login = test::TestRequest::post().uri("/api/auth/login").set_json(serde_json::json!({}));
            let me = test::TestRequest::get().uri("/api/auth/me");
            let stats = test::TestRequest::get().uri("/api/profile/stats");
            let leaderboard = test::TestRequest::get().uri("/api/leaderboard");
            for req in [login, me, stats, leaderboard] {
                let response = test::call_service(&app, req.to_request()).await;
                assert_eq!(response.status(), 503);
                let body: serde_json::Value = test::read_body_json(response).await;
                assert_eq!(body["code"], "accounts_unavailable");
            }
            let guest = test::TestRequest::post().uri("/api/session").set_json(serde_json::json!({ "name": "Pedro" }));
            let guest: serde_json::Value = test::call_and_read_body_json(&app, guest.to_request()).await;
            assert_eq!(guest["name"], "Pedro");
        }
    }
}
