//! One log line per HTTP request that went wrong; the rest only at debug level.
//!
//! It logs the route's pattern, never the URL: URLs hold session tokens and invite codes.

use std::time::Instant;

use actix_web::{
    Error,
    body::MessageBody,
    dev::{ServiceRequest, ServiceResponse},
    middleware::Next,
};
use log::Level;

pub async fn log_request(
    req: ServiceRequest,
    next: Next<impl MessageBody>,
) -> Result<ServiceResponse<impl MessageBody>, Error> {
    let started = Instant::now();
    let method = req.method().clone();
    let result = next.call(req).await;
    let (status, route) = match &result {
        Ok(res) => (res.status().as_u16(), res.request().match_pattern()),
        Err(e) => (e.as_response_error().status_code().as_u16(), None),
    };
    let route = route.as_deref().unwrap_or("unknown route");
    log::log!(level(status), "http {method} {route} status={status} ms={}", started.elapsed().as_millis());
    result
}

/// Our own failures are errors and a caller over a limit is worth seeing. Other refusals
/// are everyday: bots ask for pages that don't exist all day long.
fn level(status: u16) -> Level {
    match status {
        500.. => Level::Error,
        429 => Level::Warn,
        _ => Level::Debug,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_problems_show_at_the_usual_level() {
        assert_eq!(
            [200, 404, 429, 500, 503].map(level),
            [Level::Debug, Level::Debug, Level::Warn, Level::Error, Level::Error]
        );
    }
}
