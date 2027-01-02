use std::collections::HashMap;
use std::hash::Hash;
use std::net::{IpAddr, Ipv6Addr};
use std::time::Instant;

use actix_web::HttpRequest;

/// Sessions one IP may create: 50 at once, then one a second. Loose on purpose: many
/// players can share an IP (a school, an office), and a session costs almost nothing.
/// Rooms have their own limits.
pub const SESSIONS_PER_SECOND: f64 = 1.0;
pub const SESSION_BURST: f64 = 50.0;

/// Wrong invite codes one IP may try: 20 at once, then one every 30 s. Codes can't be
/// guessed at that pace, and a person mistyping a few times never notices.
pub const WRONG_CODES_PER_SECOND: f64 = 1.0 / 30.0;
pub const WRONG_CODE_BURST: f64 = 20.0;

/// WebSockets one player may open: 20 at once, then one every 3 s. Plenty for a bad network,
/// too few to keep knocking on a room's door.
pub const CONNECTS_PER_SECOND: f64 = 1.0 / 3.0;
pub const CONNECT_BURST: f64 = 20.0;

/// What the site's proxy (the Cloudflare worker) sends: the player's IP, and the secret that
/// proves the request comes from it. Anyone can call this server directly and write the first.
const PLAYER_IP: &str = "X-Topo-Client-IP";
const PROXY_SECRET: &str = "X-Topo-Proxy-Secret";

/// The secret shared with the site's proxy, from `PROXY_SECRET`.
#[derive(Clone)]
pub struct ProxySecret(String);

impl ProxySecret {
    /// Shortest secret accepted: a shorter one could be guessed.
    const MIN_CHARS: usize = 32;

    /// `None` if it isn't set; then every caller is known by their own connection's IP.
    pub fn from_env() -> Option<Self> {
        let secret = std::env::var("PROXY_SECRET").ok().and_then(|value| Self::new(&value));
        if secret.is_none() {
            log::warn!(
                "No PROXY_SECRET of {}+ characters: players behind the site's proxy share its IP limits",
                Self::MIN_CHARS
            );
        }
        secret
    }

    pub fn new(value: &str) -> Option<Self> {
        let value = value.trim();
        (value.len() >= Self::MIN_CHARS).then(|| Self(value.into()))
    }

    /// Compares every byte, so the time it takes says nothing about how much was right.
    fn matches(&self, given: &[u8]) -> bool {
        let secret = self.0.as_bytes();
        secret.len() == given.len()
            && std::hint::black_box(secret.iter().zip(given).fold(0, |diff, (a, b)| diff | (a ^ b))) == 0
    }
}

/// The caller's IP, as the limits count it (see `limit_key`). Through the site's proxy that's
/// the player's IP, which is trusted only next to the right secret. Otherwise, behind Fly's proxy that's the `Fly-Client-IP` header, which Fly
/// sets itself; `X-Forwarded-For` is not used, since a client can write its first entry.
pub fn client_ip(req: &HttpRequest, proxy_secret: Option<&ProxySecret>) -> Option<IpAddr> {
    let ip_in = |header: &str| req.headers().get(header)?.to_str().ok()?.parse::<IpAddr>().ok();
    let from_proxy = proxy_secret
        .zip(req.headers().get(PROXY_SECRET))
        .is_some_and(|(secret, given)| secret.matches(given.as_bytes()));

    from_proxy
        .then(|| ip_in(PLAYER_IP))
        .flatten()
        .or_else(|| ip_in("Fly-Client-IP"))
        .or_else(|| req.peer_addr().map(|addr| addr.ip()))
        .map(limit_key)
}

/// One home gets a whole /64 of IPv6 addresses, so they count as one; otherwise a caller
/// could dodge every limit by changing address.
fn limit_key(ip: IpAddr) -> IpAddr {
    match ip.to_canonical() {
        IpAddr::V6(v6) => IpAddr::V6(Ipv6Addr::from_bits(v6.to_bits() & (!0 << 64))),
        v4 => v4,
    }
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
        self.buckets.entry(key).or_insert_with(|| TokenBucket::new(per_second, burst, now)).try_take(now)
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
    fn the_players_ip_is_trusted_only_with_the_proxys_secret() {
        let secret = ProxySecret::new(&"s".repeat(32));
        let ip = |given: Option<String>, configured: Option<&ProxySecret>| {
            let mut req = actix_web::test::TestRequest::get()
                .insert_header(("Fly-Client-IP", "198.51.100.1"))
                .insert_header((PLAYER_IP, "203.0.113.7"));
            if let Some(given) = given {
                req = req.insert_header((PROXY_SECRET, given));
            }
            client_ip(&req.to_http_request(), configured).unwrap().to_string()
        };
        assert_eq!(ip(Some("s".repeat(32)), secret.as_ref()), "203.0.113.7");
        for wrong in [None, Some(String::new()), Some("s".repeat(31)), Some("x".repeat(32))] {
            assert_eq!(ip(wrong, secret.as_ref()), "198.51.100.1", "the proxy's own IP, or a direct caller's");
        }
        assert_eq!(ip(Some("s".repeat(32)), None), "198.51.100.1", "nothing is trusted without a secret set");
        assert!(ProxySecret::new("short").is_none());
    }

    #[test]
    fn addresses_of_one_home_count_as_one() {
        let key = |ip: &str| limit_key(ip.parse().unwrap());
        assert_eq!(key("2001:db8:1:2::1"), key("2001:db8:1:2:ffff::9"));
        assert_ne!(key("2001:db8:1:2::1"), key("2001:db8:1:3::1"));
        assert_eq!(key("::ffff:203.0.113.7"), key("203.0.113.7"));
        assert_ne!(key("203.0.113.7"), key("203.0.113.8"));
    }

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
