# Topo protocol (version 1)

How a client talks to the server. The exact types are generated as TypeScript in
[`bindings/`](../bindings) and an example of every message is in the snapshots
[server messages](../src/infrastructure/protocol/snapshots/topo__infrastructure__protocol__examples__server_messages_on_the_wire.snap)
and [client requests](../src/infrastructure/protocol/snapshots/topo__infrastructure__protocol__examples__client_requests_on_the_wire.snap).
`cargo test` keeps both up to date and fails when a message changes without them.

## Connecting

```
POST /api/session  { name? }       → { token, player_id, name, account }
PUT  /api/session/name { name } (Bearer token) → { name }
POST /api/games   (Bearer token)   → { invite_code, ... }
GET  /api/games/{invite_code}?key=…  → { host_name, host_online, seats_free, join, settings }
GET  /api/rooms                    → [ { invite_code, host_name, settings, created_at } ]
POST /api/quick-match (Bearer token) → { invite_code, created }
WS   /ws/{invite_code}?token=…&v=1&key=…
```

- `POST /api/games` takes `{ "settings": { "name": "", "turn_seconds": 60, "allow_spectators": false, "chat": true, "visibility": "private", "bot": null } }`.
  Any field left out (or the whole `settings`) keeps the default shown. `turn_seconds` is 30–300;
  a bad value gets a 400 that says which field is wrong. `name` (at most 40 characters,
  cleaned like a player's name) shows in the room list and the preview; empty means
  none, so show something like "Alice's room". `bot` (weakest first:
  `"rex"`, `"lenora"`, `"joule"` or `"winston"`) puts a bot in the second seat to play
  alone; a room with a bot must be `private`.
- `GET /api/games/{invite_code}` previews an invite before joining (`InvitePreview`).
  `join` is how you would join right now: `new` (a free seat), `knock` (a private room
  without a valid link: the host must let you in), `no_host` (the same, but nobody is in
  the room to let you in: ask for the invite link), `returning` (your own seat; send your
  Bearer token to be recognised), `spectator` or `full`. 404 if no open room has that code.
- **Invite link:** the host's `welcome` has `room.invite_key`. Share it as
  `/join/{invite_code}#k={invite_key}`: the part after `#` never reaches a server log or
  another site. The client sends it as `key`. In a private lobby it seats its holder at once,
  but only once: then the host gets `invite_link {key}` with a new one. The host can also
  replace it with `new_invite_link`, for example after sharing it in the wrong place.
- **Knocking:** in a private lobby, someone with only the code (or an old link) knocks.
  Their first message is `knocking`, not a `welcome`; they see nothing of the room and can
  only `leave`. The host gets `seat_requested` and answers with `answer_seat_request`: yes
  sends them a `welcome` as a player, no closes them out with 4006. When the room fills
  up, everyone still knocking is closed with 4005. Public rooms never knock.
- Invite codes ignore case, spaces and dashes: `XK7 M2P` opens `xk7m2p`.
- Wrong codes are limited per IP: 20, then one every 30 s. Past that, every code lookup
  from that IP is refused, right or wrong (429, or close 1008 on the WebSocket).
- `GET /api/rooms` lists up to 50 rooms, newest first: public rooms in the lobby with one
  player waiting and online (a room drops out while its host is disconnected). Join one like any room. A room can fill before you connect (4005): refresh the list.
- `POST /api/quick-match` takes the same `{ settings }` as creating a room (always public,
  and the name is ignored).
  It returns the longest-waiting public room with exactly those settings, or opens a new one
  (`created: true`) and you wait in it for the next player. Only rooms with a player seated
  and online are matched. Your own room is never a match: asking again (even before you
  connect, or after you drop) returns it with `created: true` instead of opening another.
  Then connect with the invite code.
  On 4005 (someone else got there first), call it again.
- `token` is secret; `player_id` is public. Keep the token to come back to the same seat.
- **Names** belong to the session; rooms take them from it. Without a `name`, the server
  picks one like `guest-k3m9p`. Keep the name on the device and send it when you need a new
  session (a server restart forgets sessions). A name is 2–20 characters (400 otherwise),
  after dropping invisible characters and extra spaces. `PUT /api/session/name` renames at once, in every
  room you are in (`player_renamed`): 3 renames, then one every 5 minutes (429).
  In a room, a name equal to a seated player's (ignoring case) is shown with " (2)".
- `v` must be `1`. A client built for another version is closed with 4004.
- The server speaks first: the first message on every socket is a `welcome` (or `knocking`).
- One socket per player: opening a second one (another tab) closes the first with 4003.

## Accounts

Optional: guests can do everything in a game. `/api/auth` has the ready-made cookie routes of
[`smith-auth`](https://docs.rs/smith-auth), which describes every answer. Errors there are
`{ "message", "code" }`; the `code` never changes.

```
POST /api/auth/register            { username, email, password } → { status, user }
POST /api/auth/login               { login, password }           → { status, user }
GET  /api/auth/me                                                → the user, or 401
POST /api/auth/logout
POST /api/auth/logout-everywhere
PUT  /api/auth/username            { username }
PUT  /api/auth/password            { current_password, new_password }
POST /api/auth/delete              { password }                  → 204, for good

POST /api/auth/verify/code         { code }                      the six digits in the email
POST /api/auth/verify              { token, password }           from the link in the email
POST /api/auth/verify/resend
POST /api/auth/password/forgot     { email }                     always 204
POST /api/auth/password/reset      { token, new_password }       then log in

GET  /api/auth/providers                                         → ["google"], or 404 if it is off
GET  /api/auth/providers/google/login                            a normal link, not a fetch
POST /api/auth/providers/google/connect    { password }          → { url } to open
POST /api/auth/providers/google/disconnect { password }

GET  /api/profile/stats?tz=America/Santiago                      → ProfileStats
GET  /api/profile/rivals?sort=games&page=0                       → RivalsPage
GET  /api/profile/leaderboard                                    → LeaderboardSetting
PUT  /api/profile/leaderboard      { hidden }                    → 204

GET  /api/leaderboard                                            → Leaderboard, for guests too
```

- **Get a new session after every login and logout.** `POST /api/session` looks at the login
  cookie: with one, `account` is true, `player_id` is the account's `id`, the same on every
  device, and `name` in the request is ignored unless the account has none. Tokens from before
  a login stay a guest's. Logging out, or a new password, ends the account's tokens (401, or
  close 4001): get a new session, as after a restart. A game that is open goes on.
- **Profile:** everyone sees only their own, with the login cookie (401 otherwise). Only finished games
  count, a few moments after they end. `tz` is the browser's time zone, which says when a day ends; UTC
  if it is missing or unknown. `sort` is `games` or `win_rate`, and a page has 20 rivals. Games against
  bots count only for the time and the days played. Rivals are players with an account.
- **Rating:** `rating` in `ProfileStats` is an Elo rating that starts at 1200. Only games that started in
  a public room between two accounts move it, and of those the first 3 in 24 hours between the same
  two players. With `games` at 0 the player has no real rating yet.
- **Leaderboard:** the 100 best ratings of accounts with `min_games` rated games, counted again at most
  once a minute. Only names, ratings and games. Who sets `hidden` is gone from it at once.
- The links in emails open `/verify-email?token=…` and `/reset-password?token=…` on the site.
- Playing doesn't need a verified email. Changing the username or the password does (403,
  `email_not_verified`); `next_step` of the user says so beforehand.
- The routes for emails are 404 while the server has no email service.
- **Google** comes back to `/profile#status=…`: `registered`, `logged_in`, `connected`, or
  `error&code=…`. New players have no username (`null`): ask for one with `PUT
  /api/auth/username`. `account_exists` means their email has an account here: they log in to
  it and connect Google there. It works from `playtopo.cl` only, not from `www.playtopo.cl`.
- A username has 3–20 letters, digits or `. _ - +`, in lowercase, and nobody else has it.
  `PUT /api/session/name` gives an account another name to play under, which it keeps; several
  players can have the same.
- When accounts are down these routes answer 503 with `accounts_unavailable`, and
  `POST /api/session` answers with a guest (`account: false`).

## Close codes

| Code | Meaning | The client should |
|---|---|---|
| 1000 | You left the room | go back to the menu |
| 1008 | Too many messages or connections | wait, then reconnect |
| 1013 | The socket fell behind and was dropped | reconnect; you get a fresh `welcome` |
| 4001 | Unknown or missing session | get a new session |
| 4002 | The room doesn't exist or has closed (the reason says why) | go back to the menu |
| 4003 | Opened in another tab | stop; don't reconnect |
| 4004 | Wrong protocol version | reload the page |
| 4005 | The room is full | go back to the menu |
| 4006 | The host did not let you in, or removed you | go back to the menu; don't reconnect |
| 4007 | A private room with nobody in it to let you in | ask for the invite link |
| other | The connection dropped | reconnect with backoff |

## Server → client

Every message is an envelope with a `seq` that counts from 1 on each socket:

```json
{ "seq": 7, "kind": "event", "event": { "type": "player_ready", "seat": 1, "ready": true } }
{ "seq": 8, "kind": "reply", "req_id": 4, "ok": true }
{ "seq": 9, "kind": "reply", "req_id": 5, "ok": false, "error": { "code": "not_your_turn", "message": "It's not your turn" } }
```

- An **event** says something happened.
- A **reply** answers one client message (see below).

Players are named by **seat** (0 or 1); spectators have no seat. Times are **Unix
milliseconds**: compare them with the `server_now` of your `welcome`, not with the device
clock, which may be wrong.

### The welcome

`welcome { protocol, server_now, you: { player_id, seat }, room }` is the whole room as you
may see it: settings, `host` (the seat that may change them), seats, spectator count, recent chat, and the phase (`lobby`,
`countdown`, or `playing` with the game), `last_result` (how the last game ended, until the
next one starts) and the `score`. A seated player also sees pending
`seat_requests`, and the host sees `invite_key` and `watchers` (who is watching, with their
`player_id`). Every seat shows its `player_id`. A bot's seat also has `bot` (which one); a
bot is always `connected` and `ready`, so it has no ready button and no connection dot.

Hidden cards are hidden here and in every event: you see your own hand, everyone else
sees card backs, `{ "deck": "red" }`. A face-up card is `{ "suit", "value", "deck" }`.

### Events

| Event | When |
|---|---|
| `welcome` | First on every socket, and in answer to `resync` |
| `player_joined {seat, name}` / `player_left {seat}` | A seat filled or emptied |
| `player_ready {seat, ready}` | A player got ready, or took it back (`ready: false`; also when they drop before a game, which stops a countdown) |
| `player_renamed {player_id, seat, name}` | Someone changed their name (`seat` null for a spectator) |
| `connection {seat, connected, grace_until?}` | A player's socket dropped (they keep the seat until `grace_until`) or came back |
| `countdown {starts_at}` | Both are ready; the game starts at `starts_at` |
| `game_started {game}` | A game (or rematch) began |
| `card_moved {from, to, card}` | One card moved (see below) |
| `personal_pile_updated {seat, pile}` | A personal pile lost its top card; the next one shows |
| `scale_completed {scale}` | A scale took its last card and was cleared; its cards are in the discard of the `dealer_updated` that follows |
| `dealer_updated {dealer}` | Cards were drawn or a scale was finished. `discard` holds the cards of finished scales, oldest first; a draw that finds 10 cards or fewer shuffles them back under the draw pile, so it is empty again |
| `turn {seat, number, ends_at, ended_by}` | A new turn began. `number` counts from 1; `ended_by` says how the last turn ended: `move`, `timeout` or `stuck` |
| `game_over {result, score}` | The game ended (see below); the room is back in the lobby |
| `settings_changed {settings}` | The host changed the settings; every ready flag is cleared |
| `seat_requested {player_id, name}` | To the seated player: a spectator, or someone knocking, asks for the free seat |
| `knocking` | First to someone knocking: the host was asked |
| `invite_link {key}` | To the host: the invite link changed; the old one no longer works |
| `seat_request_declined` | To that spectator: the answer was no |
| `chat {seat, name, text, at}` | A chat line (`seat` is null for a spectator) |
| `reaction {seat, name, reaction}` | A quick reaction |

`card_moved` describes every move as steps between zones:
`{"zone": "dealer"}`, `{"zone": "hand", seat, index}`, `{"zone": "personal", seat}`,
`{"zone": "side", seat, stack}` and `{"zone": "scale", scale}`. A hand `index` is the
position at the time of the move: a card taken from a hand shifts the ones after it, and
drawn cards are added at the end. A card dealt into a hand is face up only for its owner.

### The result

`game_over` carries the `result`, and the `welcome` of anyone who connects afterwards has
it as `last_result`:

```
{ winner,          // seat, or null for a draw
  reason,          // "cleared" | "opponent_left" | "opponent_gone" | "missed_turns"
                   // | "no_moves_left" (a draw)
  turns, duration_ms,
  players: [ { cards_played, cards_left }, … ],   // by seat
  board }          // the final board, every hand face up
```

`opponent_gone` means the loser's connection dropped and they did not come back in time.

## Client → server

A request is JSON with a `type` and an optional `req_id`, a number of your choice:

```json
{ "req_id": 4, "type": "play_hand", "hand_idx": 1, "scale_idx": 2 }
```

Every request gets **exactly one reply**, with its `req_id` (or `null` if it had none). The
reply comes **after** every event the request caused, so when `ok: true` arrives your state
is already up to date. Match replies by `req_id`, not by order: a message the server can't
read is answered at once, possibly before an earlier request's reply.

| Request | Who | |
|---|---|---|
| `player_ready` | seated, in the lobby | both ready starts the countdown |
| `play_again` | seated, in the lobby | the same as `player_ready` |
| `not_ready` | seated, in the lobby | takes it back; stops the countdown |
| `leave` | anyone | the socket closes with 1000 after the reply |
| `resync` | anyone | sends the `welcome` again; use it if your state looks wrong |
| `request_seat` | spectator | when a seat is free between games |
| `answer_seat_request {player_id, accept}` | seated | also answers someone knocking |
| `new_invite_link` | the host | replaces the invite link |
| `remove {player_id}` | the host | a spectator, someone knocking, or the other player between games |
| `update_settings {settings}` | the host, in the lobby or after the game | send every field: one left out goes back to its default (so keep `bot`, or the bot leaves) |
| `chat {text}` | anyone | at most 200 characters; `chat_disabled` if the room has chat off |
| `react {reaction}` | anyone | `hello`, `good_game`, `well_played`, `thanks`, `oops`, `wow`, `thinking`, `laugh` |
| `draw`, `open_scale`, `play_hand`, `play_personal`, `play_side`, `move_to_side`, `move_personal_to_side` | the player whose turn it is | game moves |

Error codes in a failed reply: `not_your_turn`, `invalid_move`, `card_not_found`,
`not_a_player`, `wrong_phase`, `no_free_seat`, `already_seated`,
`no_seat_request`, `too_fast`, `chat_disabled`, `not_host`, `invalid_settings`,
`bad_message`, `room_closed`.

## Rules worth knowing

- **Chat:** a player's line reaches everyone; a spectator's line reaches only spectators.
  5 lines or reactions at once, then one a second. The room remembers its last 50 lines.
- **Host:** the room's creator while seated; otherwise whoever is seated. Turning
  spectators off closes every spectator's socket with 4002.
- **Seats:** a spectator takes a free seat only if the seated player accepts. With nobody
  seated, the seat is theirs at once. In a private lobby, a newcomer needs the invite link,
  or the host's yes after knocking; the room's creator never knocks.
- **Removing:** whoever the host removes is closed with 4006 and can't come back with
  the same session. A removed player's seat frees as if they had left.
- **Room lifetime:** a new room closes after 5 minutes if nobody connects. Then, a room closes
  after 30 minutes in the lobby, counted again each time someone takes a seat or a game ends. A running game has no limit.
- **After a game:** the room is a lobby again. A rematch is both players getting ready,
  with the same countdown as the first game. Seats free up and fill like any lobby seat.
  The score counts wins and draws while the same two play; it starts over when someone new
  sits down. The seed picks who starts the first game; after that, the players take turns.
- **Stuck:** a player is stuck when their hand is empty, there is nothing left to draw
  (draw pile and discard both empty), and no card on top of their personal pile or side
  stacks fits a scale (a King on the personal pile can still go to a side stack). With an
  empty hand they may still play whatever fits; once nothing does, their turn is skipped
  (`turn` with `ended_by: "stuck"`), and it doesn't count as a missed turn. If the next
  player is stuck too, nothing can change any more: the game is a draw (`no_moves_left`).
- **Bots:** a room with `bot` set seats it in the second seat from the start. Its creator
  is the only person who can sit: a bot never lets anyone in, so others get `no_host` (and
  4007 if they connect) or `full`. The bot draws as soon as its turn starts, then waits
  ¾ of a second before each move, so its moves are easy to follow. It is ready again after
  every game; get ready for a rematch. Changing `bot` swaps the bot (everyone gets a new
  `welcome`, and the score starts over), and `null` frees its seat for a friend. A bot
  can't be `remove`d. The room closes when its person leaves, even mid-game: leaving loses
  that game.
- **Missed turns:** a player who lets 3 of their turns in a row run out loses the game
  (`game_over` reason `missed_turns`). Moving a card resets the count; drawing alone does not.
- **Disconnects:** a player who drops keeps the seat for the grace period (10 minutes in
  the lobby, 2 during a game). The turn clock does not stop for them.
- **Limits per IP:** 50 open rooms (429) and 200 open sockets (close 1008). An IPv6 /64 counts
  as one IP. A session may have 3 open rooms (429), and open 20 sockets, then one every 3 s
  (close 1008).
- **Behind a proxy:** the server knows a player's own IP only if the proxy sends it in
  `X-Topo-Client-IP`, with `X-Topo-Proxy-Secret` equal to the server's `PROXY_SECRET` (32 or
  more characters). Without it, everyone behind the proxy shares the limits per IP.
- **Limits:** 10 messages a second (20 at once), 4 KB per message. HTTP request bodies
  are capped at 1 KB (413). A socket that stops
  reading for too long is dropped, and can reconnect for a fresh `welcome`.
