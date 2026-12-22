/// Sites whose pages may call the API and open a WebSocket.
///
/// `ALLOWED_ORIGINS` (comma separated) replaces the defaults.
#[derive(Debug, Clone)]
pub struct AllowedOrigins(Vec<String>);

const DEFAULT_ORIGINS: &[&str] = &[
    "https://playtopo.cl",
    "https://www.playtopo.cl",
    "https://topo-frontend.pages.dev",
];
/// The Vite dev server. Only in a debug build: in production, a page on a visitor's own
/// computer is another site like any other.
const DEV_ORIGIN: &str = "http://localhost:5173";

impl AllowedOrigins {
    pub fn from_env() -> Self {
        match std::env::var("ALLOWED_ORIGINS") {
            Ok(list) => Self::parse(&list),
            Err(_) => Self::defaults(cfg!(debug_assertions)),
        }
    }

    fn defaults(dev: bool) -> Self {
        Self(DEFAULT_ORIGINS.iter().copied().chain(dev.then_some(DEV_ORIGIN)).map(String::from).collect())
    }

    fn parse(list: &str) -> Self {
        Self(list.split(',').map(str::trim).filter(|s| !s.is_empty()).map(String::from).collect())
    }

    pub fn iter(&self) -> impl Iterator<Item = &str> {
        self.0.iter().map(String::as_str)
    }

    /// CORS doesn't cover WebSockets, so the upgrade checks `Origin` itself; this
    /// stops other sites' pages from opening a socket with a visitor's token.
    /// A request without `Origin` is not from a browser page, and is let through.
    pub fn allows(&self, origin: Option<&str>) -> bool {
        origin.is_none_or(|origin| self.iter().any(|allowed| allowed == origin))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_listed_origins_are_allowed() {
        let origins = AllowedOrigins::parse("https://a.example, https://b.example");
        assert!(origins.allows(Some("https://a.example")));
        assert!(origins.allows(Some("https://b.example")));
        assert!(!origins.allows(Some("https://evil.example")));
        assert!(!origins.allows(Some("https://a.example.evil.example")));
    }

    #[test]
    fn the_dev_server_is_allowed_only_in_debug_builds() {
        assert!(AllowedOrigins::defaults(true).allows(Some(DEV_ORIGIN)));
        assert!(!AllowedOrigins::defaults(false).allows(Some(DEV_ORIGIN)));
    }

    #[test]
    fn a_request_without_origin_is_allowed() {
        assert!(AllowedOrigins::parse("https://a.example").allows(None));
    }
}
