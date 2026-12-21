use super::*;

#[tokio::test(start_paused = true)]
async fn spectators_are_off_by_default() {
    let (room, mut alice, _bob) = playing(false).await;
    assert_eq!(room.check_join(id(3)).await, JoinStatus::Full);

    // Even a socket that connects anyway gets nothing but the reason it is closed.
    let mut charlie = room.connect(id(3), 3);
    sleep(Duration::from_secs(TURN + 1)).await;
    assert!(timed_out(&alice.events()).is_some());
    assert!(charlie.events().is_empty());
    assert_eq!(charlie.closed, Some(close_code::ROOM_FULL));
}

#[tokio::test(start_paused = true)]
async fn spectator_sees_public_events_but_cannot_play() {
    let (room, alice, _bob) = playing(true).await;
    assert_eq!(room.check_join(id(3)).await, JoinStatus::Spectator);
    let mut charlie = room.connect(id(3), 3);

    room.act(&charlie, Action::Draw);
    settle().await;
    assert_eq!(charlie.rejection(), Some(ErrorCode::NotAPlayer));

    room.act(&alice, Action::Draw);
    settle().await;
    let seen = dealt(&charlie.events());
    assert!(!seen.is_empty() && seen.iter().all(is_back), "a spectator sees dealt cards face down");

    sleep(Duration::from_secs(TURN + 1)).await;
    assert!(timed_out(&charlie.events()).is_some(), "public events reach spectators");
}

#[tokio::test(start_paused = true)]
async fn resync_sends_the_welcome_again() {
    let (room, mut alice, _bob) = playing(false).await;

    room.request(alice.id, Some(3), Request::Lobby(LobbyAction::Resync));
    settle().await;

    let msgs = alice.messages();
    assert!(matches!(msgs.first(), Some(ServerMsg::Event { event: ServerEvent::Welcome { .. } })));
    assert_eq!(replies(&msgs), vec![&Reply { req_id: Some(3), ok: true, error: None }]);
}

#[tokio::test(start_paused = true)]
async fn a_spectator_is_welcomed_with_every_hand_face_down() {
    let (room, _alice, _bob) = playing(true).await;
    let mut charlie = room.connect(id(3), 3);
    settle().await;

    let (you, view) = welcome(&charlie.events()).expect("welcome");
    assert_eq!(you.seat, None);
    let PhaseView::Playing { game } = view.phase else { panic!("expected a game") };
    assert!(game.boards.iter().all(|b| !b.hand.is_empty() && b.hand.iter().all(is_back)));
}

#[tokio::test(start_paused = true)]
async fn a_returning_player_sees_only_their_own_hand() {
    let (room, alice, _bob) = playing(false).await;
    let mut alice = room.reconnect(alice.id, 10).await;

    let (_, view) = welcome(&alice.events()).expect("welcome");
    let PhaseView::Playing { game } = view.phase else { panic!("expected a game") };
    assert!(game.boards[0].hand.iter().all(|c| !is_back(c)), "Alice's own hand is face up");
    assert!(game.boards[1].hand.iter().all(is_back), "Bob's is face down");
}

#[tokio::test(start_paused = true)]
async fn spectator_leaving_does_not_affect_the_game() {
    let (room, mut alice, _bob) = playing(true).await;
    let charlie = room.connect(id(3), 3);
    settle().await;

    room.disconnect(&charlie);
    room.leave(charlie.id);
    settle().await;

    assert!(alice.events().is_empty(), "players don't hear about spectators");
}

#[tokio::test(start_paused = true)]
async fn spectators_are_capped_at_twenty() {
    let (room, _alice, _bob) = lobby(true).await;

    let _watching: Vec<Client> = (100..120).map(|n| room.connect(id(n), n as u64)).collect();
    assert_eq!(room.check_join(id(200)).await, JoinStatus::Full);
    // Someone already watching can still come back.
    assert_eq!(room.check_join(id(100)).await, JoinStatus::Spectator);
}
