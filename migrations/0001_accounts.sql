-- One row per account. Guests have none.
CREATE TABLE users (
    id                UUID PRIMARY KEY, -- also the game's player_id
    username          TEXT,             -- lowercase; NULL until someone who came with Google picks one
    display_name      TEXT,             -- shown in games; NULL shows the username
    email             TEXT NOT NULL,    -- lowercase
    email_verified_at TIMESTAMPTZ,
    password_hash     TEXT,             -- NULL for those who only log in with Google
    role              TEXT NOT NULL DEFAULT 'user',
    blocked_at        TIMESTAMPTZ,
    blocked_until     TIMESTAMPTZ,      -- NULL while blocked: until someone unblocks them
    blocked_reason    TEXT,
    created_at        TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at        TIMESTAMPTZ NOT NULL DEFAULT now(),
    -- The code tells a taken username from a taken email by these names.
    CONSTRAINT users_username_key UNIQUE (username),
    CONSTRAINT users_email_key UNIQUE (email)
);

-- One row per login.
CREATE TABLE sessions (
    id         TEXT PRIMARY KEY,        -- a hash of the cookie, never the cookie
    user_id    UUID NOT NULL REFERENCES users ON DELETE CASCADE,
    created_at TIMESTAMPTZ NOT NULL,
    expires_at TIMESTAMPTZ NOT NULL
);
CREATE INDEX sessions_user_id ON sessions (user_id);
CREATE INDEX sessions_expires_at ON sessions (expires_at);
