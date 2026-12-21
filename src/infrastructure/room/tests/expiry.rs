use super::*;

#[tokio::test(start_paused = true)]
async fn a_room_nobody_ever_enters_expires_after_5_minutes() {
    let mut room = TestRoom::new(false);
    sleep(Duration::from_secs(4 * 60)).await;
    assert!(!room.is_shut_down().await);
    sleep(Duration::from_secs(60)).await;
    assert!(room.is_shut_down().await);
}

#[tokio::test(start_paused = true)]
async fn someone_who_sits_down_late_gets_the_full_lobby_time() {
    let mut room = TestRoom::new(false);
    sleep(Duration::from_secs(4 * 60)).await;
    let _alice = room.join(1, "Alice").await;
    sleep(Duration::from_secs(29 * 60)).await;
    assert!(!room.is_shut_down().await);
    sleep(Duration::from_secs(60)).await;
    assert!(room.is_shut_down().await);
}

#[tokio::test(start_paused = true)]
async fn a_lobby_whose_players_never_get_ready_expires() {
    let (mut room, mut alice, _bob) = lobby(false).await;
    sleep(Duration::from_secs(30 * 60)).await;
    assert!(room.is_shut_down().await);
    alice.events();
    assert_eq!(alice.closed, Some(close_code::ROOM_CLOSED), "players are told the room closed");
}

#[tokio::test(start_paused = true)]
async fn a_game_in_progress_does_not_expire() {
    let (mut room, mut alice, mut bob) = playing(false).await;
    // Each player takes most of the turn, then ends it, well past the lobby TTL.
    for turn in 0..40 {
        let player = if turn % 2 == 0 { &alice } else { &bob };
        sleep(Duration::from_secs(TURN - 1)).await;
        room.act(player, Action::Draw);
        room.act(player, Action::MoveToSide { hand_idx: HandIdx(0), stack_idx: StackIdx(0) });
        settle().await;
        assert_eq!(game_over(&alice.events()), None);
        bob.events();
    }
    assert!(!room.is_shut_down().await);
}

#[tokio::test(start_paused = true)]
async fn missing_three_turns_in_a_row_loses_the_game() {
    let (room, mut alice, bob) = playing(false).await;
    // Bob draws on each of his turns; Alice never moves.
    for turn in 0..5 {
        if turn % 2 == 1 {
            room.act(&bob, Action::Draw);
        }
        sleep(Duration::from_secs(TURN)).await;
    }
    let over = game_over(&alice.events());
    assert_eq!(over, Some((Some(PlayerIdx(1)), EndReason::MissedTurns)));
}

#[tokio::test(start_paused = true)]
async fn drawing_alone_does_not_count_as_playing() {
    let (room, mut alice, _bob) = playing(false).await;
    // Alice draws on each of her turns but never moves a card; Bob does nothing.
    for turn in 0..5 {
        if turn % 2 == 0 {
            room.act(&alice, Action::Draw);
        }
        sleep(Duration::from_secs(TURN)).await;
    }
    let over = game_over(&alice.events());
    assert_eq!(over, Some((Some(PlayerIdx(1)), EndReason::MissedTurns)));
}

#[tokio::test(start_paused = true)]
async fn a_finished_game_nobody_plays_again_expires() {
    let (mut room, _alice, bob) = playing(false).await;
    room.leave(bob.id);
    sleep(Duration::from_secs(29 * 60)).await;
    assert!(!room.is_shut_down().await);
    sleep(Duration::from_secs(60)).await;
    assert!(room.is_shut_down().await);
}
