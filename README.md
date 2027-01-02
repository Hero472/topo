# topo

The game server for [playtopo.cl](https://playtopo.cl). Rust, actix-web and WebSockets.
The site itself lives in the `topo-frontend` repo.

Games are kept in memory: restarting the server ends every game. That also means it
runs as **one machine only**, because two players on different machines would never meet.

## Run it

```sh
cargo run                    # http://localhost:8080
cargo test                   # also rewrites bindings/, the TypeScript types the site uses
```

The tests of the accounts need a Postgres of their own:

```sh
docker run --rm -d -p 55432:5432 -e POSTGRES_PASSWORD=test postgres:17-alpine
export TEST_DATABASE_URL=postgres://postgres:test@localhost:55432/postgres
cargo test --lib accounts:: -- --include-ignored
```

Commit `bindings/` when it changes; CI refuses a PR where it is out of date.

| Variable | What it does |
| --- | --- |
| `DATABASE_URL` | The Postgres database for accounts and their finished games, by its direct address and not the pooled one. Without it everyone is a guest. |
| `SMTP_HOST`, `SMTP_PORT`, `SMTP_USERNAME`, `SMTP_PASSWORD`, `SMTP_SENDER` | The service that sends our emails, from `Topo <no-reply@example.com>`. The port is 587 if not set. Without a host, nobody can verify their email or reset a forgotten password. |
| `GOOGLE_CLIENT_ID`, `GOOGLE_CLIENT_SECRET` | For "Log in with Google", from the [Google Cloud Console](https://console.cloud.google.com/apis/credentials). Its return address there must be `SITE_URL` + `/api/auth/providers/google/callback`. |
| `SITE_URL` | Where the pages are, for the links in emails and coming back from Google. `https://playtopo.cl` if not set, or `http://localhost:5173` with `cargo run`. |
| `ALLOWED_ORIGINS` | Sites that may connect, separated by commas. Replaces the built-in list. |
| `PROXY_SECRET` | 32+ random characters, the same value as in the site's Cloudflare Worker. Without it, everyone behind the Worker shares one IP's limits. |
| `RUST_LOG` | How much to log. `info` if not set; `debug` also shows every request and message, **including players' cards**, so not in production. |

## Bots

Bots play on a computer, never on the server. There are four, weakest first:

- `random` plays any legal move.
- `scales-first` is random, but plays on the scales whenever it can.
- `rules` follows tips a good player would give, such as emptying the pile first.
- `search` tries every way to play its turn and keeps the one a formula scores best.

Trained bots come on top: `search` with a formula that learned its weights.

To see which of two is better:

```sh
cargo arena search rules --games 10000
```

Each deal is played twice, with the bots in swapped seats, and the same options always play the
same games. It shows a win share with its margin of error, so a difference that is only luck
says so. Ctrl+C stops early and shows the results so far. `cargo arena --help` lists the bots
and options.

To play against a bot, or watch two of them:

```sh
cargo play search                 # you against the search bot
cargo play search rules           # watch, one turn each time you press Enter
```

To train a bot, which learns by playing itself:

```sh
cargo train hopper                # 1,000,000 games, saved as src/ai/models/hopper_bot.bin
cargo train hopper --resume       # goes on after Ctrl+C
cargo train hopper --resume --games 2000000   # trains it further
cargo arena hopper search         # did it get better?
cargo train net-64-32 --layers 64,32   # a neural network with hidden layers of 64 and 32
cargo train net-2 --from net-64-32 --seed 1   # a new network that starts where that one got to
cargo train big --from net-64-32 --layers 128,64   # grown: plays like net-64-32, with room to learn more
```

Without `--layers` a bot learns the 15 weights of a formula. With it, it is a neural network
that reads 903 numbers about the position (both players' cards, the scales and the cards not
seen yet). `--from` with bigger `--layers` grows the network: each layer can get wider, and
more layers can go after the old ones, each at least as big as the one before (64,32 can
become 128,64 or 64,32,32, not 32,32). It plays exactly like the old one at first, and the new
neurons find their use as it trains.

Each position learns toward a mix of the positions after it and the result, set by
`--lambda` (TD(λ), 0.7 for a new bot): 0 learns only from the next position, as bots did
before, and 1 straight from who won. A higher one spreads the result back faster.

A network learns with Adam, which gives every weight its own step size, at a rate of 0.001.
`--optimizer sgd` moves every weight by the same rate instead, 0.01 unless `--rate` says
otherwise: networks trained before Adam keep learning that way with `--resume`.

The bar shows the games, how fast they go, the time left and how it does against `rules`
(`--test-games`, 400) and `search` (`--search-games`, 200), on deals it never trains on. It checks and saves every minute (`--check-every`, in minutes, so
fewer checks leave more time for training) and when stopped with Ctrl+C, and adds a line
to `src/ai/models/hopper_progress.csv` each time. The same options always train the same bot,
stopped or not, on any number of threads. It never replaces a bot it didn't create: a name
that is taken needs `--resume`. `--from` starts from another trained bot's weights, and
`cargo train --help` lists the rest. A trained bot's name works in `cargo arena` and
`cargo play` like any other.

If it stops getting better, judge it after about 100,000 games rather than by one reading, which
can be a few percent off. Then start a new bot `--from` it with another `--rate`, changing one
setting at a time: a bigger one if it climbs too slowly, a smaller one if it gets worse or
the weights blow up. A bot stuck at the same level may learn more with `--lambda` or a
bigger network, for example `cargo train net-6 --from net-5 --layers 128,64`.

The long checks: that the bots' copy of the rules matches the real ones, and that a short
training run doesn't make a bot worse:
`cargo test --release -- --ignored --nocapture engine training`.

## Where things are

```
src/
├── main.rs             starts the server
├── bin/arena.rs        `cargo arena`: plays two bots against each other
├── bin/play.rs         `cargo play`: you against a bot, or watch two
├── bin/train.rs        `cargo train`: a bot learns by playing itself
├── bin/ladder.rs       `cargo ladder`: puts a trained bot on the site
├── app_state.rs        what all requests share: rooms, sessions, limits
├── core/               the rules of the game; knows nothing about the network
│   └── game/           cards, deck, board, scales, actions, state
├── ai/                 bots, and a fast copy of the rules for them to play on
│   ├── bot.rs          the contract every bot follows
│   ├── ladder.rs       the site's opponents, level by level
│   ├── arena.rs        plays deals from both seats and keeps the score
│   ├── show.rs         positions and moves as text
│   ├── terminal.rs     a person as a bot, and bots whose moves are printed
│   ├── sim/            the copy of the rules; tests check it against core/
│   ├── eval/           scores positions for bots that look ahead
│   ├── train.rs        how a formula learns from its games
│   ├── model.rs        saving and loading trained bots
│   ├── lab.rs          what the tools in bin/ share
│   ├── models/         the trained bots, made by `cargo train`
│   └── bots/           one file per bot
└── infrastructure/     everything around the rules
    ├── background.rs   tasks that run all the time: clean-up and the status log
    ├── http/           the list of routes, their handlers, and request logs
    ├── ws/             the WebSocket route, each open connection, and their count
    ├── protocol/       the messages and views sent to clients
    │   └── snapshots/  an example of every message
    ├── room/           one task per room: seats, chat, settings
    │   ├── room.rs         who is in a room: seats, host, spectators
    │   ├── connections.rs  sockets opening and dropping, and leaving
    │   ├── requests.rs     sends each request to the module that handles it
    │   ├── sending.rs      messages to one player or everyone
    │   ├── view.rs         the room as each player sees it
    │   ├── deadlines.rs    what runs out: turns, countdowns, lost seats
    │   └── phase/      lobby, countdown and the game being played
    ├── limits/         rate limits and allowed origins
    └── stores/         sessions and invite codes, kept in memory
docs/PROTOCOL.md        the messages between the site and the server
docs/NOTATION.md        how a game is written down, as text and as bytes
bindings/               TypeScript types, generated by `cargo test`
```

## Health

`GET /health` answers 200 with the version (the commit), the uptime, how many public
rooms are in use (waiting or playing) and how many connections are open. It answers 503 if a crash left the server unable to work; restart it then.

## Logs

One line per thing that happens, with `room=` and `player=` wherever they apply. Both are the
start of the real id, so one game can be followed from start to end:

```sh
fly logs -a topo | grep room=1a2b3c4d
```

- `error`: something broke, or the server is full. Always worth a look.
- `warn`: someone hit a limit, a connection was too slow, or a message couldn't be read.
- `info`: rooms, players and games coming and going, and a `status` line every 10 minutes.

Names, chat, invite codes and session tokens are never logged at these levels. A finished game logs its `seed`,
which deals the same cards again.

## Deploy

A push to `main` runs the tests and then deploys to Fly.io (`.github/workflows/ci.yml`,
`fly.toml`). It needs `FLY_API_TOKEN` as a GitHub secret and `PROXY_SECRET` as a Fly secret.
