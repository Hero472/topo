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
