use super::bots::{bot_room, play_out, start};
use super::*;
use crate::ai::ladder::BotChoice;
use crate::core::game::record::GameRecord;
use crate::infrastructure::protocol::views::final_view;

// ── Games handed over to be saved ──

/// A started game between Alice and Bob, who may have accounts.
async fn playing_as(alice_account: bool, bob_account: bool) -> (TestRoom, Client, Client) {
    let room = TestRoom::new(false);
    let mut alice = room.open(id(1), 1, "Alice", alice_account, None);
    settle().await;
    let bob = room.open(id(2), 2, "Bob", bob_account, None);
    room.ready(&alice, &bob).await;
    sleep(Duration::from_secs(3)).await;
    settle().await;
    alice.events();
    (room, alice, bob)
}

/// Draws and ends the turn with a card on a side stack.
async fn pass_after(room: &TestRoom, client: &Client, seconds: u64) {
    sleep(Duration::from_secs(seconds)).await;
    room.act(client, Action::Draw);
    room.act(client, Action::MoveToSide { hand_idx: HandIdx(0), stack_idx: StackIdx(0) });
    settle().await;
}

/// The saved moves must lead to the board the players saw at the end.
fn assert_replays(saved: &FinishedGame, seen: &GameResult) -> GameRecord {
    let record = GameRecord::from_bytes(&saved.moves).unwrap();
    let game = record.replay().unwrap();
    assert_eq!(final_view(&game, seen.board.turn), seen.board);
    assert_eq!(game.current_turn(), seen.board.turn.seat);
    record
}

#[tokio::test(start_paused = true)]
async fn a_finished_game_is_handed_over_once_with_all_its_moves() {
    let (mut room, mut alice, bob) = playing_as(true, true).await;
    pass_after(&room, &alice, 12).await;
    pass_after(&room, &bob, 7).await;
    room.act(&alice, Action::Draw);
    sleep(Duration::from_secs(TURN)).await; // Alice's turn runs out
    room.leave(bob.id);
    settle().await;

    let seen = result(&alice.events()).unwrap();
    let saved = room.finished.try_recv().unwrap();
    assert_eq!(saved.players, [Contestant::Account(alice.id), Contestant::Account(bob.id)]);
    assert_eq!((saved.winner, saved.reason), (Some(PlayerIdx(0)), EndReason::OpponentLeft));
    assert_eq!(saved.duration.as_millis() as u64, seen.duration_ms);
    let text = assert_replays(&saved, &seen).to_text().unwrap();
    for line in ["(12s)", "(7s)", "TIMEOUT AFTER DRAWING (60s)"] {
        assert!(text.contains(line), "{line} in\n{text}");
    }
    assert!(room.finished.try_recv().is_err(), "only once");
}

#[tokio::test(start_paused = true)]
async fn a_game_lost_by_missing_turns_and_its_rematch_replay() {
    let (mut room, mut alice, bob) = playing_as(true, false).await;
    for starter in 0..2 {
        for turn in 0..6 {
            if turn % 2 != starter {
                room.act(&bob, Action::Draw);
            }
            sleep(Duration::from_secs(TURN)).await;
        }
        settle().await;
        let seen = result(&alice.events()).unwrap();
        let saved = room.finished.try_recv().unwrap();
        assert_eq!(seen.reason, EndReason::MissedTurns);
        assert_eq!(saved.reason, EndReason::MissedTurns);
        assert_replays(&saved, &seen);
        room.ready(&alice, &bob).await;
        sleep(Duration::from_secs(3)).await;
        settle().await;
    }
}

#[tokio::test(start_paused = true)]
async fn a_game_against_a_bot_replays() {
    let (mut room, _) = bot_room(BotChoice::Rex).await;
    let mut alice = room.open(id(1), 9, "Alice", true, None);
    settle().await;
    alice.events();
    start(&room, &mut alice).await;
    let seen = result(&play_out(&room, &mut alice).await).unwrap();
    let saved = room.finished.try_recv().unwrap();
    assert_eq!(saved.players, [Contestant::Account(alice.id), Contestant::Bot(BotChoice::Rex)]);
    assert_replays(&saved, &seen);
}

#[tokio::test(start_paused = true)]
async fn a_guest_is_saved_by_name_and_only_against_an_account() {
    let (mut room, alice, bob) = playing_as(false, true).await;
    room.send(RoomCommand::Rename { player_id: alice.id, name: "Someone else".into() });
    room.leave(alice.id);
    settle().await;
    let saved = room.finished.try_recv().unwrap();
    assert_eq!(saved.players, [Contestant::Guest("Alice".into()), Contestant::Account(bob.id)], "as the game started");

    let (mut room, alice, _bob) = playing_as(false, false).await;
    room.leave(alice.id);
    settle().await;
    assert!(room.finished.try_recv().is_err(), "nobody to save it for");
}

#[tokio::test(start_paused = true)]
async fn only_a_public_game_between_two_accounts_is_rated() {
    for (alice_account, bob_account) in [(true, true), (true, false), (false, true)] {
        let (mut room, _alice, bob) = playing_as(alice_account, bob_account).await;
        room.leave(bob.id);
        settle().await;
        assert_eq!(room.finished.try_recv().unwrap().rated, alice_account && bob_account);
    }

    let mut room = TestRoom::new(false);
    let alice = room.open(id(1), 1, "Alice", true, None);
    settle().await;
    let bob = room.open(id(2), 2, "Bob", true, None);
    settle().await;
    update_settings(&room, &alice, RoomSettings::default());
    settle().await;
    room.ready(&alice, &bob).await;
    sleep(Duration::from_secs(3)).await;
    settle().await;
    room.leave(bob.id);
    settle().await;
    assert!(!room.finished.try_recv().unwrap().rated, "made private before it started");
}
