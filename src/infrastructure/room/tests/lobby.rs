use super::*;

// ── Lobby ──

#[tokio::test(start_paused = true)]
async fn joining_announces_players_and_waits_for_the_second() {
    let room = TestRoom::new(false);
    let mut alice = room.join(1, "Alice").await;
    let (you, view) = welcome(&alice.events()).expect("welcome");
    assert_eq!(you, You { player_id: alice.id, seat: Some(PlayerIdx(0)) });
    assert_eq!(
        (view.phase, view.seats[0].as_ref().map(|s| s.name.as_str()), view.seats[1].is_none()),
        (PhaseView::Lobby, Some("Alice"), true)
    );

    let mut bob = room.join(2, "Bob").await;
    // The newcomer's welcome shows who is seated; the others hear of the newcomer.
    let (you, view) = welcome(&bob.events()).expect("welcome");
    assert_eq!(you.seat, Some(PlayerIdx(1)));
    assert_eq!(
        view.seats.each_ref().map(|s| s.as_ref().map(|s| s.name.clone())),
        [Some("Alice".into()), Some("Bob".into())]
    );
    let alice_heard = alice.events();
    assert_eq!(alice_heard, vec![ServerEvent::PlayerJoined { seat: PlayerIdx(1), name: "Bob".into() }]);

    // Two players alone don't start a game: both must be ready.
    sleep(Duration::from_secs(10)).await;
    assert!(!has(&alice.events(), |e| matches!(e, ServerEvent::Countdown { .. } | ServerEvent::GameStarted { .. })));
}

#[tokio::test(start_paused = true)]
async fn a_second_tab_takes_over_the_seat() {
    let room = TestRoom::new(false);
    let mut alice = room.join(1, "Alice").await;
    alice.events();

    let mut alice_tab = room.attach(alice.id, 10, "AliceAgain");
    settle().await;

    alice.events();
    assert_eq!(alice.closed, Some(close_code::REPLACED), "the old tab is told to close");
    assert!(has(&alice_tab.events(), |e| matches!(e, ServerEvent::Welcome { .. })));
    assert_eq!(room.check_join(id(2)).await, JoinStatus::New, "the second seat is still free");
}

#[tokio::test(start_paused = true)]
async fn the_opponent_does_not_hear_about_a_tab_switch() {
    let (room, alice, mut bob) = playing(false).await;

    let _alice_tab = room.reconnect(alice.id, 10).await;
    room.disconnect(&alice); // the old tab's socket ends after being replaced
    settle().await;

    assert!(bob.events().is_empty());
}

#[tokio::test(start_paused = true)]
async fn check_join_reports_new_returning_and_full() {
    let room = TestRoom::new(false);
    assert_eq!(room.check_join(id(1)).await, JoinStatus::New);
    let alice = room.join(1, "Alice").await;
    let _bob = room.join(2, "Bob").await;

    assert_eq!(room.check_join(alice.id).await, JoinStatus::Returning);
    assert_eq!(room.check_join(id(3)).await, JoinStatus::Full);
}

#[tokio::test(start_paused = true)]
async fn the_invite_preview_shows_the_host_and_the_free_seat() {
    let room = TestRoom::new(false);
    let alice = room.join(1, "Alice").await;
    let preview = || async {
        let (reply, rx) = tokio::sync::oneshot::channel();
        room.send(RoomCommand::Preview { player_id: None, key: None, reply });
        rx.await.unwrap()
    };

    let seen = preview().await;
    assert_eq!((seen.host_name.as_deref(), seen.host_online, seen.seats_free), (Some("Alice"), true, 1));
    assert_eq!(
        (seen.join, seen.settings),
        (
            JoinStatus::New,
            RoomSettings { turn_seconds: Seconds(TURN), visibility: Visibility::Public, ..RoomSettings::default() }
        )
    );

    room.disconnect(&alice);
    settle().await;
    assert!(!preview().await.host_online, "the seat is kept, but Alice is away");
}

#[tokio::test(start_paused = true)]
async fn third_visitor_does_not_block_the_game_start() {
    let (room, mut alice, bob) = lobby(false).await;
    let _charlie = room.join(3, "Charlie").await; // refused: the lobby is full

    room.ready(&alice, &bob).await;
    sleep(Duration::from_secs(3)).await;
    settle().await;

    assert!(has(&alice.events(), |e| matches!(e, ServerEvent::GameStarted { .. })));
}

#[tokio::test(start_paused = true)]
async fn leaving_the_lobby_frees_the_seat() {
    let (room, mut alice, bob) = lobby(false).await;
    alice.events();

    room.leave(bob.id);
    settle().await;

    assert!(has(&alice.events(), |e| matches!(e, ServerEvent::PlayerLeft { seat: PlayerIdx(1) })));
    assert_eq!(room.check_join(id(3)).await, JoinStatus::New);
}

#[tokio::test(start_paused = true)]
async fn leave_for_unknown_player_is_ignored() {
    let (room, mut alice, _bob) = lobby(false).await;
    alice.events();

    room.leave(id(3));
    settle().await;

    assert!(alice.events().is_empty());
}

#[tokio::test(start_paused = true)]
async fn empty_lobby_shuts_the_room_down() {
    let (mut room, alice, bob) = lobby(false).await;
    room.leave(alice.id);
    assert!(!room.is_shut_down().await);

    room.leave(bob.id);
    assert!(room.is_shut_down().await);
}

// ── Countdown ──

#[tokio::test(start_paused = true)]
async fn game_starts_after_both_are_ready_and_the_countdown() {
    let (room, mut alice, mut bob) = lobby(false).await;
    alice.events();
    bob.events();

    room.ready_one(alice.id);
    sleep(Duration::from_secs(5)).await;
    assert!(!has(&alice.events(), |e| matches!(e, ServerEvent::Countdown { .. })), "one ready player is not enough");

    room.ready_one(bob.id);
    settle().await;
    let countdown = alice.events().iter().find_map(|e| match e {
        ServerEvent::Countdown { starts_at } => Some(*starts_at),
        _ => None,
    });
    let in_3s = crate::infrastructure::clock::now_ms() + 3000;
    assert!(countdown.is_some_and(|at| at.abs_diff(in_3s) < 50), "starts in 3 s");

    sleep(Duration::from_millis(2900)).await;
    assert!(!has(&bob.events(), |e| matches!(e, ServerEvent::GameStarted { .. })));
    sleep(Duration::from_millis(200)).await;
    for events in [alice.events(), bob.events()] {
        assert!(has(&events, |e| matches!(e, ServerEvent::GameStarted { .. })));
    }
}

#[tokio::test(start_paused = true)]
async fn leave_during_countdown_cancels_the_start() {
    let (room, mut alice, bob) = lobby(false).await;
    room.ready(&alice, &bob).await;
    alice.events();

    room.leave(bob.id);
    sleep(Duration::from_secs(5)).await;

    let events = alice.events();
    assert!(has(&events, |e| matches!(e, ServerEvent::PlayerLeft { .. })));
    assert!(!has(&events, |e| matches!(e, ServerEvent::GameStarted { .. })));
}

#[tokio::test(start_paused = true)]
async fn reconnect_during_countdown_gets_a_snapshot() {
    let (room, alice, bob) = lobby(false).await;
    room.ready(&alice, &bob).await;

    room.disconnect(&alice);
    assert_eq!(room.check_join(alice.id).await, JoinStatus::Returning);
    let mut alice = room.reconnect(alice.id, 11).await;

    assert!(has(&alice.events(), |e| matches!(e, ServerEvent::Welcome { .. })));
}

// ── Names ──

#[tokio::test(start_paused = true)]
async fn a_rename_reaches_the_room_at_once_and_nobody_can_copy_a_players_name() {
    let (room, mut alice, mut bob) = lobby(true).await;
    alice.events();
    room.send(RoomCommand::Rename { player_id: bob.id, name: "alice".into() });
    room.send(RoomCommand::Rename { player_id: id(9), name: "Nobody".into() }); // not here: ignored
    settle().await;
    let renamed = ServerEvent::PlayerRenamed { player_id: bob.id, seat: Some(PlayerIdx(1)), name: "alice (2)".into() };
    assert_eq!(alice.events(), vec![renamed]);

    let _charlie = room.attach(id(3), 3, "ALICE");
    settle().await;
    room.request(alice.id, None, Request::Lobby(LobbyAction::Resync));
    settle().await;
    let (_, view) = welcome(&alice.events()).unwrap();
    assert_eq!(view.seats[1].as_ref().map(|seat| seat.name.as_str()), Some("alice (2)"));
    assert_eq!(view.watchers.iter().map(|w| w.name.as_str()).collect::<Vec<_>>(), vec!["ALICE (2)"]);
    bob.events();
}
