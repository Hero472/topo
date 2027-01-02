-- Elo points player 1 gained with the game; player 2 gained the opposite. NULL if it was not rated.
-- No rating is stored: it is where everyone starts plus what they gained.
ALTER TABLE games
    ADD COLUMN rating_change SMALLINT,
    ADD CONSTRAINT games_rated_check CHECK (rating_change IS NULL OR (bot IS NULL AND guest_name IS NULL));
