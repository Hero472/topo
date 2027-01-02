//! Against a real Postgres, since the rules live in its queries and indexes:
//!
//! ```text
//! docker run --rm -d -p 55432:5432 -e POSTGRES_PASSWORD=test postgres:17-alpine
//! TEST_DATABASE_URL=postgres://postgres:test@localhost:55432/postgres \
//!     cargo test --lib accounts:: -- --include-ignored
//! ```

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures_util::future::join_all;
use smith_auth::{
    Accounts, AuthError, NewUser, Purpose, Registration, Session, SessionStore, StoreError, UserChange, UserRecord,
    UserStore, Verification, VerificationStore,
};
use uuid::Uuid;

use super::AccountStore;

const HOUR: Duration = Duration::from_secs(60 * 60);
const PASSWORD: &str = "correct horse";

/// The test database. Never `DATABASE_URL`, and only on this computer: that one may be the real one.
pub async fn store() -> AccountStore {
    let url = std::env::var("TEST_DATABASE_URL").expect("TEST_DATABASE_URL, see the top of this file");
    assert!(url.contains("@localhost:"), "tests only run on a local database");
    let store = AccountStore::open(&url).unwrap();
    store.migrate().await.unwrap();
    store
}

/// A name no other test uses: they share the database.
pub fn unique(prefix: &str) -> String {
    format!("{prefix}-{}", &Uuid::new_v4().simple().to_string()[..12])
}

pub fn new_user(name: &str) -> NewUser {
    NewUser {
        username: Some(name.into()),
        email: Some(format!("{name}@example.com")),
        email_verified_at: None,
        password_hash: Some("hash".into()),
        role: "user".into(),
    }
}

/// Now, as exactly as Postgres keeps it.
fn now() -> SystemTime {
    let micros = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_micros();
    UNIX_EPOCH + Duration::from_micros(micros as u64)
}

fn session(user: &UserRecord, expires_at: SystemTime) -> Session {
    Session {
        id: unique("session"),
        user_id: user.id.clone(),
        refresh_id: None,
        previous_refresh_id: None,
        rotated_at: None,
        created_at: now(),
        expires_at,
    }
}

#[tokio::test]
#[ignore = "needs Postgres"]
async fn users_are_found_by_id_name_and_email() {
    let store = store().await;
    let name = unique("ana");
    let ana = UserStore::create(&store, new_user(&name)).await.unwrap();
    assert!(Uuid::parse_str(&ana.id).is_ok(), "the id is a player_id");

    for found in [
        store.find_by_id(&ana.id).await,
        store.find_by_username(&name).await,
        UserStore::find_by_email(&store, &format!("{name}@example.com")).await,
    ] {
        let found = found.unwrap().unwrap();
        assert_eq!((&found.id, &found.username, &*found.role), (&ana.id, &Some(name.clone()), "user"));
        assert_eq!(found.password_hash.as_deref(), Some("hash"));
        assert!(found.email_verified_at.is_none() && !found.is_blocked());
    }
    for nobody in ["", "nobody", "' OR '1'='1", "ñandú 🦀"] {
        assert!(store.find_by_id(nobody).await.unwrap().is_none());
        assert!(store.find_by_username(nobody).await.unwrap().is_none());
        assert!(UserStore::find_by_email(&store, nobody).await.unwrap().is_none());
    }
}

#[tokio::test]
#[ignore = "needs Postgres"]
async fn a_name_or_email_has_one_owner_even_in_a_race() {
    let store = store().await;
    let (name, other) = (unique("ana"), unique("bob"));
    let created = join_all((0..10).map(|_| UserStore::create(&store, new_user(&name)))).await;
    assert_eq!(created.iter().filter(|user| user.is_ok()).count(), 1);

    let same_name = NewUser { email: Some(format!("{other}@example.com")), ..new_user(&name) };
    assert!(matches!(UserStore::create(&store, same_name).await, Err(StoreError::DuplicateUsername)));
    let same_email = NewUser { username: Some(other.clone()), ..new_user(&name) };
    assert!(matches!(UserStore::create(&store, same_email).await, Err(StoreError::DuplicateEmail)));

    let bob = UserStore::create(&store, new_user(&other)).await.unwrap();
    let taken = store.update(&bob.id, UserChange::Username(Some(name.clone()))).await;
    assert!(matches!(taken, Err(StoreError::DuplicateUsername)));
    let taken = UserChange::Email { address: format!("{name}@example.com"), verified_at: None };
    assert!(matches!(store.update(&bob.id, taken).await, Err(StoreError::DuplicateEmail)));

    // Any number of people from Google may still have to pick a name.
    for _ in 0..2 {
        UserStore::create(&store, NewUser { username: None, ..new_user(&unique("google")) }).await.unwrap();
    }
}

#[tokio::test]
#[ignore = "needs Postgres"]
async fn a_change_touches_only_its_own_columns_and_user() {
    let store = store().await;
    let ana = UserStore::create(&store, new_user(&unique("ana"))).await.unwrap();
    let bob = UserStore::create(&store, new_user(&unique("bob"))).await.unwrap();
    let find = async || store.find_by_id(&ana.id).await.unwrap().unwrap();
    let update = async |change| store.update(&ana.id, change).await.unwrap();
    let time = now();

    let role = unique("role");
    assert!(update(UserChange::Password("new".into())).await);
    assert!(update(UserChange::Role(role.clone())).await);
    let reason = "it's \"spam\"; -- ñ".to_string();
    assert!(update(UserChange::Block { at: time, until: Some(time + HOUR), reason: Some(reason.clone()) }).await);
    let user = find().await;
    assert_eq!((user.password_hash.as_deref(), &user.role), (Some("new"), &role));
    assert_eq!(
        (user.blocked_at, user.blocked_until, &user.blocked_reason),
        (Some(time), Some(time + HOUR), &Some(reason))
    );
    assert!(user.is_blocked() && user.updated_at > ana.updated_at);
    assert_eq!((&user.username, &user.email), (&ana.username, &ana.email));
    let with_role = store.find_by_role(&role).await.unwrap();
    assert_eq!(with_role.iter().map(|user| &user.id).collect::<Vec<_>>(), [&ana.id]);

    assert!(update(UserChange::Unblock).await);
    let user = find().await;
    assert!(user.blocked_at.is_none() && user.blocked_until.is_none() && user.blocked_reason.is_none());
    assert!(update(UserChange::Username(None)).await);
    assert!(find().await.username.is_none());

    let bob_now = store.find_by_id(&bob.id).await.unwrap().unwrap();
    assert_eq!((bob_now.password_hash, bob_now.role, bob_now.username), (bob.password_hash, bob.role, bob.username));
    for nobody in ["not an id", &Uuid::new_v4().to_string()] {
        assert!(!store.update(nobody, UserChange::Unblock).await.unwrap());
        assert!(!UserStore::delete(&store, nobody).await.unwrap());
    }
}

#[tokio::test]
#[ignore = "needs Postgres"]
async fn a_link_for_an_old_address_verifies_nothing() {
    let store = store().await;
    let ana = UserStore::create(&store, new_user(&unique("ana"))).await.unwrap();
    let verified_at = async || store.find_by_id(&ana.id).await.unwrap().unwrap().email_verified_at;
    let verify = |address: &str| {
        store.update(&ana.id, UserChange::VerifyEmail { address: address.into(), at: UNIX_EPOCH + HOUR })
    };

    assert!(!verify("old@example.com").await.unwrap());
    assert_eq!(verified_at().await, None);
    assert!(verify(ana.email.as_deref().unwrap()).await.unwrap());
    assert_eq!(verified_at().await, Some(UNIX_EPOCH + HOUR));
    // A new address has to be verified again.
    let address = format!("{}@example.com", unique("new"));
    assert!(store.update(&ana.id, UserChange::Email { address, verified_at: None }).await.unwrap());
    assert_eq!(verified_at().await, None);
}

#[tokio::test]
#[ignore = "needs Postgres"]
async fn logins_can_be_renewed_and_ended() {
    let store = store().await;
    let ana = UserStore::create(&store, new_user(&unique("ana"))).await.unwrap();
    let bob = UserStore::create(&store, new_user(&unique("bob"))).await.unwrap();
    let (phone, laptop) = (session(&ana, now() + HOUR), session(&ana, now() + HOUR));
    let bobs = session(&bob, now() + HOUR);
    for session in [&phone, &laptop, &bobs] {
        SessionStore::create(&store, session.clone()).await.unwrap();
        assert_eq!(store.find(&session.id).await.unwrap().as_ref(), Some(session));
    }

    let later = now() + HOUR * 2;
    assert!(store.extend(&phone.id, later).await.unwrap());
    assert_eq!(store.find(&phone.id).await.unwrap(), Some(Session { expires_at: later, ..phone.clone() }));

    SessionStore::delete(&store, &phone.id).await.unwrap();
    assert!(!store.extend(&phone.id, later).await.unwrap(), "renewing doesn't bring it back");
    assert!(store.find(&phone.id).await.unwrap().is_none());
    assert!(store.find(&laptop.id).await.unwrap().is_some());

    SessionStore::delete_for_user(&store, &ana.id).await.unwrap();
    assert!(store.find(&laptop.id).await.unwrap().is_none());
    assert!(store.find(&bobs.id).await.unwrap().is_some());

    let jwt = Session { refresh_id: Some("a".into()), ..session(&bob, later) };
    assert!(SessionStore::create(&store, jwt).await.is_err());
}

#[tokio::test]
#[ignore = "needs Postgres"]
async fn an_expired_login_is_not_renewed_and_is_deleted_by_the_next_one() {
    let store = store().await;
    let ana = UserStore::create(&store, new_user(&unique("ana"))).await.unwrap();
    let old = session(&ana, now() + Duration::from_millis(300));
    SessionStore::create(&store, old.clone()).await.unwrap();
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(!store.extend(&old.id, now() + HOUR).await.unwrap());

    let new = session(&ana, now() + HOUR);
    SessionStore::create(&store, new.clone()).await.unwrap();
    assert!(store.find(&old.id).await.unwrap().is_none());
    assert!(store.find(&new.id).await.unwrap().is_some());
}

#[tokio::test]
#[ignore = "needs Postgres"]
async fn a_link_works_once_and_a_code_has_few_guesses() {
    let store = store().await;
    let ana = UserStore::create(&store, new_user(&unique("ana"))).await.unwrap();
    let email = ana.email.clone().unwrap();
    let token = |purpose, code: Option<&str>, expires_at| Verification {
        user_id: ana.id.clone(),
        purpose,
        email: email.clone(),
        token_hash: unique("token"),
        code_hash: code.map(String::from),
        code_attempts: 0,
        sent_at: now(),
        expires_at,
    };
    let verify = token(Purpose::VerifyEmail, Some("code"), now() + HOUR);
    let reset = token(Purpose::ResetPassword, None, now() + HOUR);
    for new in [&verify, &reset] {
        VerificationStore::create(&store, new.clone()).await.unwrap();
        let found = store.find_by_token(&new.token_hash).await.unwrap().unwrap();
        assert_eq!((&found.user_id, found.purpose, &found.code_hash), (&new.user_id, new.purpose, &new.code_hash));
        assert_eq!((found.sent_at, found.expires_at, found.email), (new.sent_at, new.expires_at, email.clone()));
        let sent = VerificationStore::find_by_email(&store, &email, new.purpose).await.unwrap();
        assert_eq!(sent.iter().map(|sent| &sent.token_hash).collect::<Vec<_>>(), [&new.token_hash]);
    }

    let guesses = join_all((0..10).map(|_| store.count_attempt(&verify.token_hash, 5))).await;
    assert_eq!(guesses.into_iter().filter(|counted| *counted.as_ref().unwrap()).count(), 5);
    let clicks = join_all((0..10).map(|_| store.take(&reset.token_hash))).await;
    assert_eq!(clicks.into_iter().filter(|taken| *taken.as_ref().unwrap()).count(), 1);

    let old = token(Purpose::Invitation, None, now() - HOUR);
    VerificationStore::create(&store, old.clone()).await.unwrap();
    VerificationStore::create(&store, token(Purpose::ResetPassword, None, now() + HOUR)).await.unwrap();
    assert!(store.find_by_token(&old.token_hash).await.unwrap().is_none(), "the next one deletes it");
    VerificationStore::delete_for_user(&store, &ana.id).await.unwrap();
    assert!(store.find_by_token(&verify.token_hash).await.unwrap().is_none());
}

/// `smith-auth` itself on our tables, from registering to deleting the account.
#[tokio::test]
#[ignore = "needs Postgres"]
async fn smith_auth_works_on_these_tables() {
    let store = store().await;
    let accounts = Accounts::new(store.clone(), store.clone());
    let name = unique("ana");
    let registration = || Registration {
        username: Some(name.to_uppercase()),
        email: Some(format!("{name}@example.com")),
        password: PASSWORD.into(),
        profile: None,
    };
    let ana = accounts.register(registration(), None).await.unwrap().unwrap();
    assert_eq!(ana.username.as_ref(), Some(&name), "in lowercase");
    assert!(matches!(accounts.register(registration(), None).await, Err(AuthError::UsernameTaken)));

    assert!(accounts.login(&name, "wrong password", None).await.is_err());
    let log_in = async |password: &str| {
        let user = accounts.login(&name, password, None).await.unwrap().into_user().unwrap();
        accounts.start_session(&user, HOUR).await.unwrap()
    };
    let logged_in = async |cookie: &str| accounts.session_user(cookie).await.unwrap().map(|user| user.id);

    let (phone, laptop) = (log_in(PASSWORD).await, log_in(PASSWORD).await);
    assert_eq!(logged_in(&phone).await.as_ref(), Some(&ana.id));
    assert!(logged_in("forged").await.is_none());
    let current = accounts.session_user(&phone).await.unwrap().unwrap();
    accounts.logout(&current).await.unwrap();
    assert!(logged_in(&phone).await.is_none());
    assert!(logged_in(&laptop).await.is_some());

    // A new password ends every login.
    accounts.change_password(&ana.id, PASSWORD, "battery staple").await.unwrap();
    assert!(logged_in(&laptop).await.is_none());
    assert!(accounts.login(&name, PASSWORD, None).await.is_err());

    let cookie = log_in("battery staple").await;
    assert!(accounts.as_system().delete_user(&ana.id).await.unwrap());
    assert!(logged_in(&cookie).await.is_none());
    assert!(accounts.find_user(&name).await.unwrap().is_none());
}

/// A server that restarts finds its tables, and two that start together don't collide.
#[tokio::test]
#[ignore = "needs Postgres"]
async fn the_tables_are_created_once() {
    let ana = UserStore::create(&store().await, new_user(&unique("ana"))).await.unwrap();
    let stores = join_all((0..3).map(|_| store())).await;
    assert!(stores[2].find_by_id(&ana.id).await.unwrap().is_some());
}

#[tokio::test]
#[ignore = "needs Postgres"]
async fn deleting_a_user_deletes_their_logins() {
    let store = store().await;
    let ana = UserStore::create(&store, new_user(&unique("ana"))).await.unwrap();
    let login = session(&ana, now() + HOUR);
    SessionStore::create(&store, login.clone()).await.unwrap();
    assert!(UserStore::delete(&store, &ana.id).await.unwrap());
    assert!(store.find(&login.id).await.unwrap().is_none());
    assert!(SessionStore::create(&store, session(&ana, now() + HOUR)).await.is_err(), "nobody to log in");
}
