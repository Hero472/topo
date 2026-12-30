-- Which Google account belongs to whom.
CREATE TABLE identities (
    provider     TEXT NOT NULL,         -- google
    subject      TEXT NOT NULL,         -- their id at Google, which never changes, unlike an email
    user_id      UUID NOT NULL REFERENCES users ON DELETE CASCADE,
    connected_at TIMESTAMPTZ NOT NULL,
    PRIMARY KEY (provider, subject),
    CONSTRAINT identities_user_provider_key UNIQUE (user_id, provider)
);

-- Logins with Google that have not come back yet. Only the browser that started one can finish it.
CREATE TABLE login_attempts (
    state_hash   TEXT PRIMARY KEY,
    browser_hash TEXT NOT NULL,
    provider     TEXT NOT NULL,
    session_id   TEXT REFERENCES sessions ON DELETE CASCADE, -- of someone adding Google to their account
    expires_at   TIMESTAMPTZ NOT NULL
);
CREATE INDEX login_attempts_session_id ON login_attempts (session_id);
