//! The routes as a browser uses them, on a real Postgres. How to run them is in `tests.rs`.

use actix_web::cookie::Cookie;
use actix_web::dev::{Service, ServiceResponse};
use actix_web::http::Method;
use actix_web::{App, Error, test, web};
use serde_json::{Value, json};
use smith_auth::{
    AppMailer, LoginRequest, MemoryEmails, Provider, ProviderError, ProviderKind, ProviderUser, Theme, async_trait,
};

use super::AccountStore;
use super::http::account_routes;
use super::service::AccountService;
use super::settings::Extras;
use super::tests::{store, unique};
use crate::app_state::AppState;
use crate::core::player::PlayerId;
use crate::infrastructure::http::routes::routes;
use crate::infrastructure::limits::allowed_origins::AllowedOrigins;
use crate::infrastructure::limits::rate_limit::KeyedLimiter;

const PASSWORD: &str = "correct horse";

/// The whole server, without its port.
macro_rules! server {
    ($state:expr) => {
        test::init_service(
            App::new().app_data($state.clone()).configure(account_routes($state.accounts.as_ref())).configure(routes),
        )
        .await
    };
}
pub(super) use server;

pub async fn state() -> web::Data<AppState> {
    state_with(Extras::default()).await
}

async fn state_with(extras: Extras) -> web::Data<AppState> {
    state_of(store().await, extras).await
}

/// The server, with its accounts in `store`.
pub async fn state_of(store: AccountStore, extras: Extras) -> web::Data<AppState> {
    let state = AppState::for_tests(KeyedLimiter::new(1.0, 50.0));
    let accounts = AccountService::new(store, &AllowedOrigins::from_env(), state.sessions.clone(), extras);
    accounts.prepare().await;
    web::Data::new(AppState { accounts: Some(accounts), ..state })
}

/// One person's browser, with an address of its own and the cookies of its login.
pub struct Browser {
    ip: [u8; 4],
    cookie: Option<Cookie<'static>>,
    /// Kept while they are at Google.
    at_google: Option<Cookie<'static>>,
    /// Where the last answer sent them.
    location: String,
}

impl Browser {
    pub fn new() -> Self {
        let [a, b, c, ..] = *uuid::Uuid::new_v4().as_bytes();
        Self { ip: [10, a, b, c], cookie: None, at_google: None, location: String::new() }
    }

    /// Sends a request, keeps the cookie it gets, and returns the status and the answer.
    pub async fn send<S, B>(
        &mut self,
        app: &S,
        method: Method,
        path: &str,
        headers: &[(&'static str, &str)],
        body: Value,
    ) -> (u16, Value)
    where
        S: Service<actix_http::Request, Response = ServiceResponse<B>, Error = Error>,
        B: actix_web::body::MessageBody,
    {
        let mut req = test::TestRequest::with_uri(path).method(method.clone()).peer_addr((self.ip, 40_000).into());
        if method != Method::GET {
            req = req.set_json(body);
        }
        for header in headers {
            req = req.insert_header(*header);
        }
        for cookie in self.cookie.iter().chain(&self.at_google) {
            req = req.cookie(cookie.clone());
        }
        let response = test::call_service(app, req.to_request()).await;
        let location = response.headers().get("Location").map(|to| to.to_str().unwrap().to_string());
        self.location = location.unwrap_or_default();
        let at_google = response.response().cookies().find(|cookie| cookie.name().ends_with("provider_login"));
        if let Some(cookie) = at_google {
            self.at_google = Some(cookie.into_owned());
        }
        let new = response.response().cookies().find(|cookie| cookie.name() == "session").map(Cookie::into_owned);
        if let Some(cookie) = new {
            self.cookie = Some(cookie).filter(|cookie| !cookie.value().is_empty());
        }
        let status = response.status().as_u16();
        let body = test::read_body(response).await;
        (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
    }
}

pub fn registration(name: &str) -> Value {
    json!({ "username": name, "email": format!("{name}@example.com"), "password": PASSWORD })
}

#[actix_web::test]
#[ignore = "needs Postgres"]
async fn register_log_out_log_in_and_delete() {
    let state = state().await;
    let app = server!(state);
    let mut ana = Browser::new();
    let name = unique("ana");
    let name = &name[..16];
    let (get, post) = (Method::GET, Method::POST);

    assert_eq!(ana.send(&app, get.clone(), "/api/auth/me", &[], Value::Null).await.0, 401);
    let (status, body) = ana.send(&app, post.clone(), "/api/auth/register", &[], registration(name)).await;
    assert_eq!(
        (status, &body["status"], &body["user"]["username"]),
        (201, &json!("logged_in"), &json!(name)),
        "{body}"
    );
    let cookie = ana.cookie.clone().unwrap();
    assert!(cookie.http_only().unwrap(), "JavaScript can't read it");
    let (status, me) = ana.send(&app, get.clone(), "/api/auth/me", &[], Value::Null).await;
    assert_eq!((status, &me["email"]), (200, &json!(format!("{name}@example.com"))));
    assert!(!me.to_string().contains("password_hash"));

    assert_eq!(ana.send(&app, post.clone(), "/api/auth/logout", &[], Value::Null).await.0, 204);
    assert!(ana.cookie.is_none());
    ana.cookie = Some(cookie);
    assert_eq!(
        ana.send(&app, get.clone(), "/api/auth/me", &[], Value::Null).await.0,
        401,
        "the old cookie is worthless"
    );

    ana.cookie = None;
    let login = |password: &str| json!({ "login": name.to_uppercase(), "password": password });
    assert_eq!(ana.send(&app, post.clone(), "/api/auth/login", &[], login("wrong password")).await.0, 401);
    assert_eq!(ana.send(&app, post.clone(), "/api/auth/login", &[], login(PASSWORD)).await.0, 200);

    let delete = "/api/auth/delete";
    assert_eq!(Browser::new().send(&app, post.clone(), delete, &[], json!({ "password": PASSWORD })).await.0, 401);
    assert_eq!(ana.send(&app, post.clone(), delete, &[], json!({})).await.0, 403);
    assert_eq!(ana.send(&app, post.clone(), delete, &[], json!({ "password": "wrong password" })).await.0, 403);
    let (status, body) = ana.send(&app, post.clone(), delete, &[], json!({ "password": 1 })).await;
    assert_eq!((status, &body["code"]), (400, &json!("invalid")), "like the errors of smith-auth");
    assert_eq!(ana.send(&app, post.clone(), delete, &[], json!({ "password": PASSWORD })).await.0, 204);
    assert!(ana.cookie.is_none());
    assert_eq!(ana.send(&app, post, "/api/auth/login", &[], login(PASSWORD)).await.0, 401);
}

#[actix_web::test]
#[ignore = "needs Postgres"]
async fn names_are_checked_and_other_sites_and_large_bodies_refused() {
    let state = state().await;
    let app = server!(state);
    let mut ana = Browser::new();
    let mut register = async |headers: &[(&'static str, &str)], body: Value| {
        let (status, body) = ana.send(&app, Method::POST, "/api/auth/register", headers, body).await;
        (status, body["code"].as_str().unwrap_or_default().to_string())
    };
    assert_eq!(register(&[], registration("winston")).await, (400, "invalid".into()), "a bot's name");
    assert_eq!(register(&[], registration(&"x".repeat(21))).await, (400, "username_length".into()));
    let short = json!({ "username": "ana-maria", "email": "a@example.com", "password": "short" });
    assert_eq!(register(&[], short).await, (400, "password_too_short".into()));
    let no_email = json!({ "username": "ana-maria", "password": PASSWORD });
    assert_eq!(register(&[], no_email).await.0, 400);
    let evil = [("Origin", "https://evil.example"), ("Sec-Fetch-Site", "cross-site")];
    assert_eq!(register(&evil, registration("ana-maria")).await.0, 403);
    let site = [("Origin", "https://playtopo.cl"), ("Sec-Fetch-Site", "same-origin")];
    assert_eq!(register(&site, registration("winston")).await.0, 400, "our own page gets through");
    assert_eq!(register(&[], json!({ "username": "x".repeat(2000) })).await.0, 413);
}

#[actix_web::test]
#[ignore = "needs Postgres"]
async fn whoever_is_logged_in_plays_as_their_account_until_they_log_out() {
    let state = state().await;
    let app = server!(state);
    let (mut phone, mut laptop) = (Browser::new(), Browser::new());
    let name = unique("ana");
    let name = &name[..16];
    let (post, session) = (Method::POST, "/api/session");

    let (_, guest) = phone.send(&app, post.clone(), session, &[], json!({ "name": "Pedro" })).await;
    assert_eq!((&guest["name"], &guest["account"]), (&json!("Pedro"), &json!(false)));
    let (_, body) = phone.send(&app, post.clone(), "/api/auth/register", &[], registration(name)).await;
    let id = body["user"]["id"].clone();
    let login = json!({ "login": name, "password": PASSWORD });
    laptop.send(&app, post.clone(), "/api/auth/login", &[], login.clone()).await;

    // The same player on both, whatever name the device remembers.
    let (_, on_phone) = phone.send(&app, post.clone(), session, &[], json!({ "name": "Pedro" })).await;
    let (_, on_laptop) = laptop.send(&app, post.clone(), session, &[], json!({})).await;
    for player in [&on_phone, &on_laptop] {
        assert_eq!((&player["player_id"], &player["name"], &player["account"]), (&id, &json!(name), &json!(true)));
    }
    let works = |player: &Value| {
        state.sessions.lock().unwrap().resolve(player["token"].as_str().unwrap(), std::time::Instant::now()).is_some()
    };

    // A new name is remembered by the account.
    let bearer = format!("Bearer {}", on_phone["token"].as_str().unwrap());
    let rename = phone
        .send(&app, Method::PUT, "/api/session/name", &[("Authorization", &bearer)], json!({ "name": "Ana María" }))
        .await;
    assert_eq!(rename.0, 200);
    let (_, again) = laptop.send(&app, post.clone(), session, &[], json!({})).await;
    assert_eq!(again["name"], "Ana María");

    phone.send(&app, post.clone(), "/api/auth/logout", &[], Value::Null).await;
    assert!(!works(&on_phone) && works(&on_laptop) && works(&guest));
    let (_, after) = phone.send(&app, post.clone(), session, &[], json!({})).await;
    assert_eq!(after["account"], false);
    assert_ne!(after["player_id"], id);

    // Logging out everywhere, or a new password, ends all of them.
    phone.send(&app, post.clone(), "/api/auth/login", &[], login).await;
    let (_, on_phone) = phone.send(&app, post.clone(), session, &[], json!({})).await;
    phone.send(&app, post.clone(), "/api/auth/logout-everywhere", &[], Value::Null).await;
    assert!(!works(&on_phone) && !works(&on_laptop) && !works(&again));
    phone.send(&app, post.clone(), "/api/auth/login", &[], json!({ "login": name, "password": PASSWORD })).await;
    let (_, before) = phone.send(&app, post.clone(), session, &[], json!({})).await;
    let change = json!({ "current_password": PASSWORD, "new_password": "battery staple" });
    assert_eq!(phone.send(&app, Method::PUT, "/api/auth/password", &[], change).await.0, 200);
    assert!(!works(&before));
    let (_, now) = phone.send(&app, post, session, &[], json!({})).await;
    assert_eq!((&now["player_id"], works(&now)), (&id, true), "still logged in here");
}

/// What the last email to someone has after `before`, up to a character that ends it.
async fn in_last_email(inbox: &MemoryEmails, count: usize, before: &str, length: usize) -> String {
    let sent = inbox.wait_for(count).await;
    let text = &sent.last().unwrap().email.text;
    let start = text.find(before).unwrap_or_else(|| panic!("no {before} in {text}")) + before.len();
    text[start..].trim_start().chars().take(length).collect()
}

#[actix_web::test]
#[ignore = "needs Postgres"]
async fn emails_are_verified_and_a_forgotten_password_is_reset_once() {
    let inbox = MemoryEmails::default();
    let mailer = AppMailer::new(Theme::new("Topo"), "https://playtopo.cl", inbox.clone()).unwrap();
    let state = state_with(Extras { mailer: Some(mailer), ..Default::default() }).await;
    let app = server!(state);
    let mut ana = Browser::new();
    let name = unique("ana");
    let name = &name[..16];
    let post = Method::POST;

    let (_, body) = ana.send(&app, post.clone(), "/api/auth/register", &[], registration(name)).await;
    assert_eq!(body["user"]["next_step"], "email_not_verified");
    let (_, player) = ana.send(&app, post.clone(), "/api/session", &[], json!({})).await;
    assert_eq!(player["account"], true, "playing doesn't need it");
    let rename = json!({ "username": format!("{name}-2") });
    assert_eq!(ana.send(&app, Method::PUT, "/api/auth/username", &[], rename.clone()).await.0, 403);

    let code = in_last_email(&inbox, 1, "code:", 6).await;
    let wrong = if code == "000000" { "111111" } else { "000000" };
    assert_eq!(ana.send(&app, post.clone(), "/api/auth/verify/code", &[], json!({ "code": wrong })).await.0, 400);
    let verified = ana.send(&app, post.clone(), "/api/auth/verify/code", &[], json!({ "code": code })).await;
    assert_eq!(verified.0, 204, "{}", verified.1);
    assert_eq!(ana.send(&app, Method::PUT, "/api/auth/username", &[], rename).await.0, 200);

    // Forgotten: the same answer whether or not there is an account.
    let mut lost = Browser::new();
    let forgot = "/api/auth/password/forgot";
    for email in [format!("nobody-{name}@example.com"), format!("{name}@example.com")] {
        assert_eq!(lost.send(&app, post.clone(), forgot, &[], json!({ "email": email })).await.0, 204);
    }
    let token = in_last_email(&inbox, 2, "https://playtopo.cl/reset-password?token=", 64).await;
    let reset = json!({ "token": token, "new_password": "battery staple" });
    let reset =
        async || Browser::new().send(&app, Method::POST, "/api/auth/password/reset", &[], reset.clone()).await.0;
    let (first, second) = futures_util::join!(reset(), reset());
    assert_eq!([first, second].iter().filter(|status| **status == 204).count(), 1, "twice at once: {first} {second}");
    assert_eq!(reset().await, 400, "and never again");

    assert_eq!(ana.send(&app, Method::GET, "/api/auth/me", &[], Value::Null).await.0, 401, "logged out everywhere");
    let login = json!({ "login": format!("{name}@example.com"), "password": "battery staple" });
    assert_eq!(lost.send(&app, post, "/api/auth/login", &[], login).await.0, 200);
    let to: Vec<_> = inbox.sent().into_iter().map(|email| email.to).collect();
    assert!(to.iter().all(|to| *to == format!("{name}@example.com")), "{to:?}");
}

/// Google, if it believed everyone who says `id:email`.
struct FakeGoogle;

#[async_trait]
impl Provider for FakeGoogle {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Google
    }

    fn return_url(&self) -> &str {
        "https://playtopo.cl/api/auth/providers/google/callback"
    }

    fn login_url(&self, request: &LoginRequest<'_>) -> String {
        format!("https://google.example/?state={}", request.state)
    }

    async fn fetch_user(&self, code: &str, _verifier: &str) -> Result<ProviderUser, ProviderError> {
        let (id, email) = code.split_once(':').ok_or(ProviderError::Rejected)?;
        Ok(ProviderUser { id: id.into(), verified_email: Some(email.into()) })
    }
}

#[actix_web::test]
#[ignore = "needs Postgres"]
async fn google_registers_logs_in_and_never_takes_over_an_account() {
    let state = state_with(Extras { google: Some(Box::new(FakeGoogle)), ..Default::default() }).await;
    let app = server!(state);
    let name = unique("ana");
    let name = &name[..16];
    let (get, post) = (Method::GET, Method::POST);
    let login = "/api/auth/providers/google/login";
    let come_back = |browser: &Browser, who: &str| {
        let state = browser.location.split_once("state=").unwrap().1;
        format!("/api/auth/providers/google/callback?state={state}&code={who}")
    };
    let who = format!("{name}:{name}@gmail.example");

    let mut ana = Browser::new();
    assert_eq!(ana.send(&app, get.clone(), login, &[], Value::Null).await.0, 302);
    let back = come_back(&ana, &who);
    // Someone else's browser can't finish it, and that uses it up.
    let mut thief = Browser::new();
    thief.send(&app, get.clone(), &back, &[], Value::Null).await;
    assert!(thief.location.starts_with("/profile#status=error") && thief.cookie.is_none(), "{}", thief.location);
    ana.send(&app, get.clone(), &back, &[], Value::Null).await;
    assert!(ana.location.starts_with("/profile#status=error"), "{}", ana.location);

    ana.send(&app, get.clone(), login, &[], Value::Null).await;
    let back = come_back(&ana, &who);
    ana.send(&app, get.clone(), &back, &[], Value::Null).await;
    assert_eq!(ana.location, "/profile#status=registered");
    let (_, me) = ana.send(&app, get.clone(), "/api/auth/me", &[], Value::Null).await;
    assert_eq!(
        (&me["username"], &me["email_verified"], &me["has_password"]),
        (&Value::Null, &json!(true), &json!(false))
    );
    let (_, player) = ana.send(&app, post.clone(), "/api/session", &[], json!({ "name": "Pedro" })).await;
    assert_eq!((&player["name"], &player["player_id"]), (&json!("Pedro"), &me["id"]), "no username yet");
    let username = json!({ "username": name });
    assert_eq!(ana.send(&app, Method::PUT, "/api/auth/username", &[], username).await.0, 200);

    // Next time, on another device, it is the same account.
    let mut laptop = Browser::new();
    laptop.send(&app, get.clone(), login, &[], Value::Null).await;
    let back = come_back(&laptop, &who);
    laptop.send(&app, get.clone(), &back, &[], Value::Null).await;
    assert_eq!(laptop.location, "/profile#status=logged_in");
    let (_, player) = laptop.send(&app, post.clone(), "/api/session", &[], json!({})).await;
    assert_eq!((&player["name"], &player["player_id"]), (&json!(name), &me["id"]));

    // Bob has a password. Google with his email doesn't open his account until he connects it.
    let bob_name = unique("bob");
    let bob_name = &bob_name[..16];
    let mut bob = Browser::new();
    bob.send(&app, post.clone(), "/api/auth/register", &[], registration(bob_name)).await;
    let bobs_google = format!("{bob_name}:{bob_name}@example.com");
    let mut stranger = Browser::new();
    stranger.send(&app, get.clone(), login, &[], Value::Null).await;
    let back = come_back(&stranger, &bobs_google);
    stranger.send(&app, get.clone(), &back, &[], Value::Null).await;
    assert_eq!(stranger.location, "/profile#status=error&code=account_exists");
    assert!(stranger.cookie.is_none());

    let connect = "/api/auth/providers/google/connect";
    assert_eq!(bob.send(&app, post.clone(), connect, &[], json!({ "password": "wrong password" })).await.0, 403);
    let (_, answer) = bob.send(&app, post.clone(), connect, &[], json!({ "password": PASSWORD })).await;
    bob.location = answer["url"].as_str().unwrap().into();
    let back = come_back(&bob, &bobs_google);
    bob.send(&app, get.clone(), &back, &[], Value::Null).await;
    assert_eq!(bob.location, "/profile#status=connected");
    stranger.send(&app, get.clone(), login, &[], Value::Null).await;
    let back = come_back(&stranger, &bobs_google);
    stranger.send(&app, get, &back, &[], Value::Null).await;
    assert_eq!(stranger.location, "/profile#status=logged_in");

    // Without a password, whoever just logged in can delete their account.
    assert_eq!(ana.send(&app, post, "/api/auth/delete", &[], json!({})).await.0, 204);
}

/// The limits count players, not what a caller claims in `X-Forwarded-For`.
#[actix_web::test]
#[ignore = "needs Postgres"]
async fn each_address_has_its_own_limits() {
    let state = state().await;
    let app = server!(state);
    let (mut spammer, mut ana) = (Browser::new(), Browser::new());
    let name = unique("ana");
    let name = &name[..16];
    let register = "/api/auth/register";
    assert_eq!(ana.send(&app, Method::POST, register, &[], registration(name)).await.0, 201);

    let mut last = 0;
    for n in 0..31 {
        let claimed = format!("203.0.113.{n}");
        last = spammer.send(&app, Method::POST, register, &[("X-Forwarded-For", &claimed)], registration(name)).await.0;
    }
    assert_eq!(last, 429, "after 30");
    assert_eq!(ana.send(&app, Method::POST, register, &[], registration(name)).await.0, 409, "taken, not limited");
}

#[actix_web::test]
#[ignore = "needs Postgres"]
async fn logging_out_while_a_session_starts_leaves_no_session_of_the_account() {
    let state = state().await;
    let app = server!(state);
    let mut ana = Browser::new();
    let name = unique("ana");
    let (_, body) = ana.send(&app, Method::POST, "/api/auth/register", &[], registration(&name[..16])).await;
    let id: uuid::Uuid = serde_json::from_value(body["user"]["id"].clone()).unwrap();

    // While `users` is locked, the server has found her login and waits to read who she is.
    let pool = store().await.pool;
    let mut lock = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE users IN ACCESS EXCLUSIVE MODE").execute(&mut *lock).await.unwrap();
    let logs_out = async {
        let waiting = "SELECT count(*) FROM pg_locks WHERE relation = 'users'::regclass AND NOT granted";
        while sqlx::query_scalar::<_, i64>(waiting).fetch_one(&pool).await.unwrap() == 0 {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        sqlx::query("DELETE FROM sessions WHERE user_id = $1").bind(id).execute(&pool).await.unwrap();
        state.sessions.lock().unwrap().forget_account(PlayerId(id));
        lock.commit().await.unwrap();
    };
    let starts = ana.send(&app, Method::POST, "/api/session", &[], json!({}));
    let ((status, started), ()) = tokio::join!(starts, logs_out);

    assert_eq!((status, &started["account"]), (200, &json!(false)), "she plays as a guest");
    assert_ne!(started["player_id"], json!(id));
}
