# Topo notation

How a game is written down, move by move. It has two forms:

- **Text**, for people to read.
- **Bytes**, to save games in very little space. A game of 60 to 100 moves takes about 90 to 150.

One can be turned into the other, and both are enough to play the whole game again: the seed
decides every card, so the cards themselves are never written. The code is in
`src/core/game/record/`, and a test checks the example below.

## An example

```
GAME
  VERSION: 1
  P1: pedro
  P2: ana
  STARTS: P1
  SEED: 327778

MOVES
  P1:
    H2 -> E1 (24s)
  P2:
    P  -> S1
    H5 -> S2
    H2 -> E3 (31s)
  P1:
    E1 -> S1
    TIMEOUT AFTER DRAWING (60s)

FINAL
  WINNER: P1
  REASON: opponent_left
```

The same game in 19 bytes, in hex:

```
01 01 00 00 00 00 00 05 00 62
2B 18
A1 52 2D 1F
B1 F1 3C
```

The names and the `FINAL` part are not in the bytes. They are saved next to them, in the same row
of the `games` table.

## Places

- `H1`, `H2`, `H3`… the cards in the hand, by position. When one leaves, those after it move
  one place down; new cards go at the end.
- `P`: the top card of the personal pile.
- `E1` to `E4`: the top card of each side stack.
- `S1` to `S8`: the scales, which both players share.

The hand, the pile and the side stacks are always of the player whose turn it is.

## Moves

- `H2 -> S3`: a card goes from one place to another. An Ace on a free scale opens it.
- `H1 -> E1 (12s)`: a hand card to a side stack ends the turn, which took 12 seconds.
- `TIMEOUT (60s)`: the time ran out before the player drew.
- `TIMEOUT AFTER DRAWING (60s)`: the same, after they drew.
- `STUCK`: the player could do nothing at all, so their turn was skipped. If both are stuck,
  the game is a draw.
- `DREW`: only at the end. The player drew, and the game ended before they did anything else.

The third turn in a row that a player lets run out ends the game, so it is not written as a
timeout: the reason, `missed_turns`, says it.

Every turn starts by drawing, so it is not written. Time is in whole seconds, and the longest
is `(255s or more)`.

## Bytes

**Header, 10 bytes:**

- The version, now `01`. It also says how the game was dealt: 13 pile cards and 5 hand cards.
- Who started: `01` for P1, `02` for P2.
- The seed, 8 bytes, the biggest part first.

**Each move, 1 byte.** The first hex digit says where the card was, the second where it went:

- From: `1` to `9` are `H1` to `H9`, `A` is `P`, and `B` to `E` are `E1` to `E4`.
- To: `1` to `8` are `S1` to `S8`, and `B` to `E` are `E1` to `E4`.
- So `A2` is `P -> S2`, and `1B` is `H1 -> E1`.
- Turns lost after drawing make a hand grow, so it can have 10 cards or more. From `H10` on,
  the first digit is `0` and one more byte has the position: `0E 0C` is `H12 -> E4`.

**Each turn, 1 more byte:** its seconds, after the move that ended it. `FF` is 255 or more.

**Special bytes:**

- `F0` is `TIMEOUT` and `F1` is `TIMEOUT AFTER DRAWING`. Both end the turn, so the seconds follow.
- `F2` is `DREW`.

Whose turn it was and who was `STUCK` are not in the bytes: playing the moves again tells.

## Changing it

Saved games stay as they are for ever. If the bytes, the deal, the shuffle or a rule changes,
give it a new version and keep reading and replaying the old ones as before.
