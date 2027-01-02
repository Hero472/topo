-- Everyone with enough rated games is on the leaderboard, unless they ask not to be.
ALTER TABLE users ADD COLUMN leaderboard_hidden BOOLEAN NOT NULL DEFAULT false;
