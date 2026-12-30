# Open issues

Known gaps that need a decision or a larger change. Solved: the stuck game (stuck players
are skipped, and a game nobody can move in is a draw) and the game-over redesign (a
structured result, then back to the lobby for a rematch); see `PROTOCOL.md`.

## Game modes

Only the turn time can be chosen. Deal sizes already live in `RoomSettings.rules`, but
clients can't set them yet: a mode (classic, short, blitz…) would be a preset that fills
them in. The seed picks who starts the first game and the players then take turns; a mode
could choose differently.

## Everything is in memory

Accounts are in Postgres, but sessions, rooms and invite codes live in the server's memory. A restart or deploy ends
every game and forgets every session (the client keeps the player's name and sends it with
a new session). Persistence was left for later.

## Removing someone only bars their session

Guests are anonymous and cheap, so a removed person can come back as another one. Someone who
plays as their account stays out, unless they log out and come back as a guest.

## The host's list of spectators can go stale

No event says a spectator arrived or left, so `watchers` (and the spectator count) only
update on the next `welcome`. A `resync` refreshes them; two small events would fix it.

## A room counts against its creator after they leave

Each session may have 3 open rooms. A room the creator left still counts while others
play in it.

## Clippy warnings

`cargo clippy --all-targets` shows 19 warnings, mostly in the core game, and CI doesn't
fail on warnings.
