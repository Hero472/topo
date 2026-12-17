use std::time::{SystemTime, UNIX_EPOCH};

use tokio::time::Instant;

/// Milliseconds since the Unix epoch: how every time is sent to clients. Clients compare
/// these with the `server_now` of their `welcome`, so a wrong device clock doesn't matter.
pub type UnixMs = u64;

pub fn now_ms() -> UnixMs {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// The wall-clock time of a room deadline.
pub fn unix_ms(at: Instant) -> UnixMs {
    let now = Instant::now();
    if at >= now {
        now_ms() + (at - now).as_millis() as u64
    } else {
        now_ms().saturating_sub((now - at).as_millis() as u64)
    }
}
