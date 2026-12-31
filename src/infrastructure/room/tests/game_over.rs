use super::*;

// ── Game over ──

#[tokio::test(start_paused = true)]
async fn action_after_game_over_is_rejected() {
    let (room, mut alice, bob) = playing(false).await;
    room.leave(bob.id);
    settle().await;
    alice.events();

    room.act(&alice, Action::Draw);
    settle().await;

    assert_eq!(alice.rejection(), Some(ErrorCode::WrongPhase), "back in the lobby");
}

#[tokio::test(start_paused = true)]
async fn game_over_and_reconnect_are_announced_once() {
    let (room, mut alice, bob) = playing(false).await;
    room.leave(bob.id);
    settle().await;
    let events = alice.events();
    assert_eq!(events.iter().filter(|e| matches!(e, ServerEvent::GameOver { .. })).count(), 1);

    room.disconnect(&alice);
    let mut alice = room.reconnect(alice.id, 12).await;

    let events = alice.events();
    assert_eq!(events.iter().filter(|e| matches!(e, ServerEvent::Welcome { .. })).count(), 1);
    let (_, view) = welcome(&events).unwrap();
    assert_eq!(view.phase, PhaseView::Lobby);
    assert_eq!(view.last_result.map(|result| result.winner), Some(Some(PlayerIdx(0))));
    assert_eq!(view.score, Score { wins: [1, 0], draws: 0 });
}

#[tokio::test(start_paused = true)]
async fn room_shuts_down_when_both_players_are_gone() {
    let (mut room, alice, bob) = playing(false).await;

    room.leave(alice.id);
    assert!(!room.is_shut_down().await, "Bob is still on the game-over screen");

    room.leave(bob.id);
    assert!(room.is_shut_down().await);
}

#[tokio::test(start_paused = true)]
async fn a_socket_that_stops_reading_is_disconnected() {
    let (room, alice, mut bob) = playing(false).await;
    // Bob reads; Alice never does. Each rejected move queues an error for her.
    for _ in 0..OUTBOX + 1 {
        room.act(&alice, Action::Draw);
        room.act(&alice, Action::Draw);
    }
    settle().await;

    let alice_disconnected =
        |e: &ServerEvent| matches!(e, ServerEvent::Connection { seat: PlayerIdx(0), connected: false, .. });
    assert!(has(&bob.events(), alice_disconnected));
}

// ── After a game ──

/// A game Alice lost by missing three turns in a row while Bob drew on his. Both are still seated.
async fn finished_game() -> (TestRoom, Client, Client) {
    let (room, alice, bob) = playing(false).await;
    for turn in 0..5 {
        if turn % 2 == 1 {
            room.act(&bob, Action::Draw);
        }
        sleep(Duration::from_secs(TURN)).await;
    }
    (room, alice, bob)
}

fn score(events: &[ServerEvent]) -> Option<Score> {
    events.iter().find_map(|e| match e {
        ServerEvent::GameOver { score, .. } => Some(*score),
        _ => None,
    })
}

#[tokio::test(start_paused = true)]
async fn after_a_game_the_room_is_a_lobby_with_the_result_and_the_score() {
    let (room, mut alice, _bob) = finished_game().await;
    let events = alice.events();
    assert_eq!(game_over(&events), Some((Some(PlayerIdx(1)), EndReason::MissedTurns)));
    assert_eq!(score(&events), Some(Score { wins: [0, 1], draws: 0 }));

    room.request(alice.id, None, Request::Lobby(LobbyAction::Resync));
    settle().await;
    let (_, view) = welcome(&alice.events()).unwrap();
    assert_eq!(view.phase, PhaseView::Lobby);
    assert!(view.last_result.is_some());
    assert!(view.seats.iter().flatten().all(|seat| !seat.ready), "both get ready again for a rematch");
}

#[tokio::test(start_paused = true)]
async fn a_rematch_needs_both_ready_and_the_other_player_starts_it() {
    let (room, mut alice, mut bob) = finished_game().await;
    room.request(alice.id, None, Request::Lobby(LobbyAction::PlayAgain));
    room.ready_one(bob.id);
    settle().await;
    room.request(alice.id, None, Request::Lobby(LobbyAction::NotReady));
    sleep(Duration::from_secs(4)).await;
    let events = bob.events();
    assert!(has(&events, |e| *e == ServerEvent::PlayerReady { seat: PlayerIdx(0), ready: false }));
    assert!(!has(&events, |e| matches!(e, ServerEvent::GameStarted { .. })), "taking it back stopped the countdown");

    room.ready_one(alice.id);
    sleep(Duration::from_secs(4)).await;
    let started = alice.events().into_iter().find_map(|e| match e {
        ServerEvent::GameStarted { game } => Some(game.turn.seat),
        _ => None,
    });
    assert_eq!(started, Some(PlayerIdx(1)), "Alice started the first game, so Bob starts this one");
}

#[tokio::test(start_paused = true)]
async fn a_new_opponent_starts_a_new_score() {
    let (room, mut alice, bob) = finished_game().await;
    room.leave(bob.id);
    let _charlie = room.join(3, "Charlie").await;
    room.request(alice.id, None, Request::Lobby(LobbyAction::Resync));
    settle().await;
    let (_, view) = welcome(&alice.events()).unwrap();
    assert_eq!(view.score, Score::default());
}
