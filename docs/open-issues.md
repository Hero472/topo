# Open issues

Known problems that need a design decision before they can be fixed.

## Game can get stuck when the draw pile runs out

**Current win rule:** a player wins when their personal pile and their hand are
both empty, and the move that empties the hand is *Move to side stack*.

**How it gets stuck**

1. Cards placed on side stacks never return to the deck. Only completed scales
   go back (via the discard pile), so late in a long game the draw pile can be empty.
2. With an empty draw pile, the hand is no longer refilled after a play.
3. A player with an empty personal pile plays their last hand card onto a scale.
   Their personal pile and hand are now both empty, but no win is declared,
   because only *Move to side stack* checks for a win.
4. That player has no hand card to move to a side stack, so they cannot end
   their turn. Turns only pass on timeout, and the game never ends.

The same thing can happen to both players at once: neither has a hand card, so
nobody can ever end a turn.

**To decide**

- Who wins in this situation? Options: the player who emptied everything wins
  immediately; the game is a draw; side stacks are reshuffled into the draw pile
  when it runs out; or something else.
- Should an empty hand let the player end the turn some other way?

**Code:** `GameState::apply_move` in `src/core/game/state/game_state.rs`
(win check in `Action::MoveToSide`), and `CardDealer::maybe_recycle` in
`src/core/game/dealer/card_dealer.rs`.

## The game-over phase needs a redesign

The phase after a game ends (`src/infrastructure/room/room_phase/over.rs`) works,
but only barely. Before it is production ready:

- **It never ends on its own.** Two connected players who stop clicking keep the
  room alive forever. It needs a time limit (planned with room lifetimes, step 4).
- **Rematch is a bare "play again".** There is no way to decline, cancel a request,
  or go back to the lobby, and a request never expires.
- **A rematch request can be impossible without anyone knowing.** If the opponent
  already left, "play again" is still announced but can never start, and nothing
  tells the player.
- **A rematch starts at once**, with no ready step or countdown like the first game.
- **Rematches can't be configured.** They always use a random seed and starter; no
  alternating starter and no game-mode settings (planned with room settings, step 6).
- **The result is thin.** `GameOver` carries only the winner and a free-text reason:
  no final boards, no stats, no draws (the winner is always set, which the
  stuck-game rule above may need to change).
- **Reconnecting to it shows almost nothing.** The game-over snapshot has no board,
  only the winner and the reason.
- **A freed seat can't be filled.** A player who leaves can't come back, and a
  spectator can't take the seat (the seat-request flow is planned for step 5).
