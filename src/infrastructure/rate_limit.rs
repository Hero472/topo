use std::collections::HashMap;
use std::hash::Hash;
use std::net::IpAddr;
use std::time::Instant;

use actix_web::HttpRequest;

/// Sessions one IP may create: 50 at once, then one a second. Loose on purpose: many
/// players can share an IP (a school, an office), and a session costs almost nothing.
/// Rooms are limited per session instead.
pub const SESSIONS_PER_SECOND: f64 = 1.0;
pub const SESSION_BURST: f64 = 50.0;

/// Wrong invite codes one IP may try: 20 at once, then one every 30 s. Codes can't be
/// guessed at that pace, and a person mistyping a few times never notices.
pub const WRONG_CODES_PER_SECOND: f64 = 1.0 / 30.0;
pub const WRONG_CODE_BURST: f64 = 20.0;

/// The caller's IP. Behind Fly's proxy that's the `Fly-Client-IP` header, which Fly
/// sets itself; `X-Forwarded-For` is not used, since a client can write its first entry.
pub fn client_ip(req: &HttpRequest) -> Option<IpAddr> {
    req.headers()
        .get("Fly-Client-IP")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse().ok())
        .or_else(|| req.peer_addr().map(|addr| addr.ip()))
}

/// A token bucket: `burst` requests at once, refilled at `per_second`.
#[derive(Debug, Clone)]
pub struct TokenBucket {
    per_second: f64,
    burst: f64,
    tokens: f64,
    last: Instant,
}

impl TokenBucket {
    pub fn new(per_second: f64, burst: f64, now: Instant) -> Self {
        Self { per_second, burst, tokens: burst, last: now }
    }

    /// Takes one token if there is one.
    pub fn try_take(&mut self, now: Instant) -> bool {
        self.refill(now);
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            true
        } else {
            false
        }
    }

    fn refill(&mut self, now: Instant) {
        let elapsed = now.saturating_duration_since(self.last).as_secs_f64();
        self.tokens = (self.tokens + elapsed * self.per_second).min(self.burst);
        self.last = now;
    }

    fn is_full(&mut self, now: Instant) -> bool {
        self.refill(now);
        self.tokens >= self.burst
    }
}

/// One token bucket per key (a client IP).
pub struct KeyedLimiter<K> {
    per_second: f64,
    burst: f64,
    buckets: HashMap<K, TokenBucket>,
}

impl<K: Eq + Hash> KeyedLimiter<K> {
    pub fn new(per_second: f64, burst: f64) -> Self {
        Self { per_second, burst, buckets: HashMap::new() }
    }

    pub fn allow(&mut self, key: K, now: Instant) -> bool {
        let (per_second, burst) = (self.per_second, self.burst);
        self.buckets
            .entry(key)
            .or_insert_with(|| TokenBucket::new(per_second, burst, now))
            .try_take(now)
    }

    /// Whether `key` has a request left, without taking it.
    pub fn has_left(&mut self, key: &K, now: Instant) -> bool {
        self.buckets.get_mut(key).is_none_or(|bucket| {
            bucket.refill(now);
            bucket.tokens >= 1.0
        })
    }

    /// Forgets the keys whose bucket has refilled: they are back where a new key starts.
    pub fn prune(&mut self, now: Instant) {
        self.buckets.retain(|_, bucket| !bucket.is_full(now));
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn a_bucket_allows_its_burst_then_refills() {
        let start = Instant::now();
        let mut bucket = TokenBucket::new(2.0, 3.0, start);
        assert!((0..3).all(|_| bucket.try_take(start)));
        assert!(!bucket.try_take(start));

        let later = start + Duration::from_millis(500); // one token back
        assert!(bucket.try_take(later));
        assert!(!bucket.try_take(later));
    }

    #[test]
    fn each_key_has_its_own_bucket_and_full_ones_are_pruned() {
        let start = Instant::now();
        let mut limiter = KeyedLimiter::new(1.0, 1.0);
        assert!(limiter.allow("a", start));
        assert!(!limiter.allow("a", start));
        assert!(limiter.allow("b", start));

        limiter.prune(start + Duration::from_secs(5));
        assert!(limiter.buckets.is_empty());
    }
}
