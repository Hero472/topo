//! What accounts read from the environment, besides the database.

use smith_auth::{AppMailer, AuthError, Google, Provider, SmtpSender, SmtpSettings, Theme};

/// Our pages, which the links in emails open. Without a slash at the end.
const SITE: &str = if cfg!(debug_assertions) { "http://localhost:5173" } else { "https://playtopo.cl" };

/// What may be turned on. Everything else works without it.
#[derive(Default)]
pub struct Extras {
    /// Verifying emails and resetting passwords.
    pub mailer: Option<AppMailer>,
    /// "Log in with Google".
    pub google: Option<Box<dyn Provider>>,
}

impl Extras {
    /// A mistake in one turns off only that one, and says so in the log.
    pub fn from_env() -> Self {
        let site = var("SITE_URL").unwrap_or_else(|| SITE.into());
        let mailer = or_off("emails", smtp(&site));
        if mailer.is_none() {
            log::warn!("no emails: nobody can verify theirs or reset a forgotten password");
        }
        Self { mailer, google: or_off("logins with Google", google(&site)) }
    }
}

/// `None` if a variable is not set, or empty.
fn var(name: &str) -> Option<String> {
    std::env::var(name).ok().map(|value| value.trim().to_string()).filter(|value| !value.is_empty())
}

fn or_off<T>(what: &str, setting: Result<Option<T>, AuthError>) -> Option<T> {
    setting.unwrap_or_else(|error| {
        log::error!("{what} are off, a setting is wrong: {error}");
        None
    })
}

fn google(site: &str) -> Result<Option<Box<dyn Provider>>, AuthError> {
    let (Some(id), Some(secret)) = (var("GOOGLE_CLIENT_ID"), var("GOOGLE_CLIENT_SECRET")) else { return Ok(None) };
    // Exactly this address has to be in the Google Cloud Console.
    let return_url = format!("{}/api/auth/providers/google/callback", site.trim_end_matches('/'));
    Ok(Some(Box::new(Google::new(&id, &secret, &return_url)?)))
}

fn smtp(site: &str) -> Result<Option<AppMailer>, AuthError> {
    let Some(host) = var("SMTP_HOST") else { return Ok(None) };
    let port = var("SMTP_PORT").unwrap_or_else(|| "587".into());
    let sender = SmtpSender::new(SmtpSettings {
        host: &host,
        port: port.parse().map_err(|_| AuthError::Internal("SMTP_PORT is not a port".into()))?,
        username: &var("SMTP_USERNAME").unwrap_or_default(),
        password: &var("SMTP_PASSWORD").unwrap_or_default(),
        sender: &var("SMTP_SENDER").unwrap_or_default(),
    })?;
    AppMailer::new(Theme::new("Topo"), site, sender).map(Some)
}
