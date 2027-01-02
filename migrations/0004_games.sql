-- One row per finished game, for both players. At least one of them had an account.
CREATE TABLE games (
    id          UUID PRIMARY KEY,     -- made by the server, so a retry can't save it twice
    player1_id  UUID REFERENCES users ON DELETE SET NULL, -- NULL for a guest, a bot or a deleted account
    player2_id  UUID REFERENCES users ON DELETE SET NULL,
    guest_name  TEXT,                 -- the guest who played, if any: only the name they had in this game
    bot         TEXT,                 -- which bot played, if any
    winner      SMALLINT CHECK (winner IN (1, 2)), -- player 1 or 2; NULL for a draw
    end_reason  TEXT NOT NULL,        -- cleared, opponent_left, opponent_gone, missed_turns or no_moves_left
    ended_at    TIMESTAMPTZ NOT NULL,
    duration_ms INTEGER NOT NULL CHECK (duration_ms >= 0),
    moves       BYTEA NOT NULL,       -- the whole game, see docs/NOTATION.md
    CONSTRAINT games_players_check CHECK (player1_id <> player2_id),
    CONSTRAINT games_opponent_check CHECK (bot IS NULL OR guest_name IS NULL),
    CONSTRAINT games_draw_check CHECK ((winner IS NULL) = (end_reason = 'no_moves_left'))
);
-- To find a player's games, whichever player they were.
CREATE INDEX games_player1 ON games (player1_id, ended_at);
CREATE INDEX games_player2 ON games (player2_id, ended_at);
