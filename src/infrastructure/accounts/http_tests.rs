//! The routes as a browser uses them, on a real Postgres. How to run them is in `tests.rs`.

use actix_web::cookie::Cookie;
use actix_web::dev::{Service, ServiceResponse};
use actix_web::http::Method;
use actix_web::{App, Error, test, web};
use serde_json::{Value, json};

use super::http::account_routes;
use super::service::AccountService;
use super::tests::{store, unique};
use crate::app_state::AppState;
use crate::infrastructure::http::routes::routes;
use crate::infrastructure::limits::allowed_origins::AllowedOrigins;
use crate::infrastructure::limits::rate_limit::KeyedLimiter;

const PASSWORD: &str = "correct horse";

/// The whole server, without its port.
macro_rules! server {
    ($state:expr) => {
        test::init_service(
            App::new()
                .app_data($state.clone())
                .configure(account_routes($state.accounts.as_ref()))
                .configure(routes),
        )
        .await
    };
}

async fn state() -> web::Data<AppState> {
    let accounts = AccountService::new(store().await, &AllowedOrigins::from_env());
    accounts.prepare().await;
    let state = AppState::for_tests(KeyedLimiter::new(1.0, 50.0));
    web::Data::new(AppState { accounts: Some(accounts), ..state })
}

/// One person's browser, with an address of its own and the cookie of its login.
struct Browser {
    ip: [u8; 4],
    cookie: Option<Cookie<'static>>,
}

impl Browser {
    fn new() -> Self {
        let [a, b, c, ..] = *uuid::Uuid::new_v4().as_bytes();
        Self { ip: [10, a, b, c], cookie: None }
    }

    /// Sends a request, keeps the cookie it gets, and returns the status and the answer.
    async fn send<S, B>(&mut self, app: &S, method: Method, path: &str, headers: &[(&'static str, &str)], body: Value) -> (u16, Value)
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
        if let Some(cookie) = &self.cookie {
            req = req.cookie(cookie.clone());
        }
        let response = test::call_service(app, req.to_request()).await;
        let new = response.response().cookies().find(|cookie| cookie.name() == "session").map(Cookie::into_owned);
        if let Some(cookie) = new {
            self.cookie = Some(cookie).filter(|cookie| !cookie.value().is_empty());
        }
        let status = response.status().as_u16();
        let body = test::read_body(response).await;
        (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
    }
}


fn registration(name: &str) -> Value {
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
    assert_eq!((status, &body["status"], &body["user"]["username"]), (201, &json!("logged_in"), &json!(name)), "{body}");
    let cookie = ana.cookie.clone().unwrap();
    assert!(cookie.http_only().unwrap(), "JavaScript can't read it");
    let (status, me) = ana.send(&app, get.clone(), "/api/auth/me", &[], Value::Null).await;
    assert_eq!((status, &me["email"]), (200, &json!(format!("{name}@example.com"))));
    assert!(!me.to_string().contains("password_hash"));

    assert_eq!(ana.send(&app, post.clone(), "/api/auth/logout", &[], Value::Null).await.0, 204);
    assert!(ana.cookie.is_none());
    ana.cookie = Some(cookie);
    assert_eq!(ana.send(&app, get.clone(), "/api/auth/me", &[], Value::Null).await.0, 401, "the old cookie is worthless");

    ana.cookie = None;
    let login = |password: &str| json!({ "login": name.to_uppercase(), "password": password });
    assert_eq!(ana.send(&app, post.clone(), "/api/auth/login", &[], login("wrong password")).await.0, 401);
    assert_eq!(ana.send(&app, post.clone(), "/api/auth/login", &[], login(PASSWORD)).await.0, 200);

    let delete = "/api/auth/delete";
    assert_eq!(Browser::new().send(&app, post.clone(), delete, &[], json!({ "password": PASSWORD })).await.0, 401);
    assert_eq!(ana.send(&app, post.clone(), delete, &[], json!({})).await.0, 403);
    assert_eq!(ana.send(&app, post.clone(), delete, &[], json!({ "password": "wrong password" })).await.0, 403);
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
