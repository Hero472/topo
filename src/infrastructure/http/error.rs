//! Every way our HTTP routes refuse a request. `/api/auth` answers like `smith-auth` instead.

use std::fmt;

use actix_web::{HttpResponse, ResponseError, error::JsonPayloadError, http::StatusCode};

use crate::app_state::TooManyWrongCodes;
use crate::infrastructure::stores::session_store::RenameRefused;

/// A handler returns it with `?`. The caller gets its status and `{ "error": message }`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApiError {
    /// Something they sent is not valid; the message says what.
    Invalid(&'static str),
    /// The body can't be read as what the route takes.
    BadBody,
    NotJson,
    BodyTooLarge,
    UnknownSession,
    NoSuchGame,
    TooManySessions,
    TooManyRenames,
    TooManyWrongCodes,
    TooManyOwnRooms,
    TooManyRoomsFromNetwork,
    ServerFull,
    NameNotSaved,
}

impl ApiError {
    fn parts(self) -> (StatusCode, &'static str) {
        use StatusCode as S;
        match self {
            Self::Invalid(message) => (S::BAD_REQUEST, message),
            Self::BadBody => (S::BAD_REQUEST, "The request body is not valid"),
            Self::NotJson => (S::NOT_ACCEPTABLE, "The request body must be JSON"),
            Self::BodyTooLarge => (S::PAYLOAD_TOO_LARGE, "The request body is too large"),
            Self::UnknownSession => (S::UNAUTHORIZED, "Missing or unknown session token"),
            Self::NoSuchGame => (S::NOT_FOUND, "No game with that code. It may have ended."),
            Self::TooManySessions => (S::TOO_MANY_REQUESTS, "Too many sessions, try again later"),
            Self::TooManyRenames => (S::TOO_MANY_REQUESTS, "Too many renames, try again in a few minutes"),
            Self::TooManyWrongCodes => (S::TOO_MANY_REQUESTS, "Too many wrong invite codes, try again later"),
            Self::TooManyOwnRooms => (S::TOO_MANY_REQUESTS, "You already have too many open games"),
            Self::TooManyRoomsFromNetwork => {
                (S::TOO_MANY_REQUESTS, "Too many open games from your network, try again later")
            }
            Self::ServerFull => (S::SERVICE_UNAVAILABLE, "Server busy, try again later"),
            Self::NameNotSaved => (S::SERVICE_UNAVAILABLE, "Your new name only lasts until you leave, try again later"),
        }
    }
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.parts().1)
    }
}

impl ResponseError for ApiError {
    fn status_code(&self) -> StatusCode {
        self.parts().0
    }

    fn error_response(&self) -> HttpResponse {
        let (status, message) = self.parts();
        HttpResponse::build(status).json(serde_json::json!({ "error": message }))
    }
}

impl From<JsonPayloadError> for ApiError {
    fn from(error: JsonPayloadError) -> Self {
        log::debug!("could not read a request body: {error}");
        match error {
            JsonPayloadError::OverflowKnownLength { .. } | JsonPayloadError::Overflow { .. } => Self::BodyTooLarge,
            JsonPayloadError::ContentType => Self::NotJson,
            _ => Self::BadBody,
        }
    }
}

impl From<RenameRefused> for ApiError {
    fn from(refused: RenameRefused) -> Self {
        match refused {
            RenameRefused::UnknownSession => Self::UnknownSession,
            RenameRefused::TooFast => Self::TooManyRenames,
        }
    }
}

impl From<TooManyWrongCodes> for ApiError {
    fn from(_: TooManyWrongCodes) -> Self {
        Self::TooManyWrongCodes
    }
}
