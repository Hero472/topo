-- Links and codes sent by email, waiting to be used. Only hashes of them.
CREATE TABLE email_tokens (
    token_hash    TEXT PRIMARY KEY,
    user_id       UUID NOT NULL REFERENCES users ON DELETE CASCADE,
    purpose       TEXT NOT NULL,        -- verify_email, reset_password or invitation
    email         TEXT NOT NULL,        -- where it was sent
    code_hash     TEXT,                 -- of the six digits next to the link, if any
    code_attempts INTEGER NOT NULL,
    sent_at       TIMESTAMPTZ NOT NULL,
    expires_at    TIMESTAMPTZ NOT NULL
);
CREATE INDEX email_tokens_email ON email_tokens (email, purpose);
CREATE INDEX email_tokens_user_id ON email_tokens (user_id);
