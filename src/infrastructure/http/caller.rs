//! Who is calling, from the session token they send.

use std::future::{Ready, ready};
use std::time::Instant;

use actix_web::{FromRequest, HttpRequest, dev::Payload, http::header::AUTHORIZATION, web};

use super::error::ApiError;
use crate::app_state::AppState;
use crate::core::player::PlayerId;

/// The player whose session token is in `Authorization: Bearer …`. A handler that takes one
/// answers 401 to everyone else; one that takes an `Option<Caller>` lets them in too.
///
/// Take it as the first argument, so nobody's body is read before we know them.
pub struct Caller {
    pub player_id: PlayerId,
    pub token: String,
}

impl Caller {
    fn of(req: &HttpRequest) -> Option<Self> {
        let token = req.headers().get(AUTHORIZATION)?.to_str().ok()?.strip_prefix("Bearer ")?;
        let state = req.app_data::<web::Data<AppState>>().expect("every app has the state");
        let player_id = state.sessions.lock().unwrap().resolve(token, Instant::now())?;
        Some(Self { player_id, token: token.into() })
    }
}

impl FromRequest for Caller {
    type Error = ApiError;
    type Future = Ready<Result<Self, ApiError>>;

    fn from_request(req: &HttpRequest, _: &mut Payload) -> Self::Future {
        ready(Self::of(req).ok_or(ApiError::UnknownSession))
    }
}
