use super::*;

/// A finished game that Bob left, Alice still seated, and Charlie watching.
async fn free_seat_with_a_spectator() -> (TestRoom, Client, Client) {
    let (room, mut alice, bob) = playing(true).await;
    let mut charlie = room.attach(id(3), 3, "Charlie");
    settle().await;
    room.leave(bob.id);
    settle().await;
    alice.events();
    charlie.events();
    (room, alice, charlie)
}

fn ask_for_seat(room: &TestRoom, client: &Client) {
    room.request(client.id, None, Request::Lobby(LobbyAction::RequestSeat));
}

#[tokio::test(start_paused = true)]
async fn a_spectator_takes_the_free_seat_when_the_player_agrees() {
    let (room, mut alice, mut charlie) = free_seat_with_a_spectator().await;

    ask_for_seat(&room, &charlie);
    settle().await;
    let asked = ServerEvent::SeatRequested { player_id: charlie.id, name: "Charlie".into() };
    assert_eq!(alice.events(), vec![asked]);

    answer(&room, &alice, &charlie, true);
    settle().await;
    let (you, view) = welcome(&charlie.events()).expect("a new welcome as a player");
    assert_eq!(you.seat, Some(PlayerIdx(1)));
    assert_eq!(view.spectators, 0);
    assert_eq!(alice.events(), vec![ServerEvent::PlayerJoined { seat: PlayerIdx(1), name: "Charlie".into() }]);

    // The new pair can play a rematch.
    room.request(alice.id, None, Request::Lobby(LobbyAction::PlayAgain));
    room.request(charlie.id, None, Request::Lobby(LobbyAction::PlayAgain));
    sleep(Duration::from_secs(4)).await; // the start countdown
    assert!(has(&charlie.events(), |e| matches!(e, ServerEvent::GameStarted { .. })));
}

#[tokio::test(start_paused = true)]
async fn a_declined_spectator_keeps_watching() {
    let (room, mut alice, mut charlie) = free_seat_with_a_spectator().await;

    ask_for_seat(&room, &charlie);
    answer(&room, &alice, &charlie, false);
    settle().await;

    assert_eq!(charlie.events(), vec![ServerEvent::SeatRequestDeclined]);
    assert_eq!(charlie.closed, None, "still watching");

    // The request is gone: answering it again is refused.
    answer(&room, &alice, &charlie, true);
    settle().await;
    assert_eq!(alice.rejection(), Some(ErrorCode::NoSeatRequest));
}

#[tokio::test(start_paused = true)]
async fn a_seated_player_sees_waiting_requests_when_coming_back() {
    let (room, alice, charlie) = free_seat_with_a_spectator().await;
    ask_for_seat(&room, &charlie);
    settle().await;

    let mut alice = room.reconnect(alice.id, 10).await;
    let (_, view) = welcome(&alice.events()).unwrap();
    assert_eq!(view.seat_requests.iter().map(|r| r.player_id).collect::<Vec<_>>(), vec![charlie.id]);
}

#[tokio::test(start_paused = true)]
async fn there_is_no_seat_to_ask_for_during_a_game() {
    let (room, _alice, _bob) = playing(true).await;
    let mut charlie = room.attach(id(3), 3, "Charlie");

    ask_for_seat(&room, &charlie);
    settle().await;

    assert_eq!(charlie.rejection(), Some(ErrorCode::NoFreeSeat));
}

#[tokio::test(start_paused = true)]
async fn a_request_ends_when_the_spectator_leaves() {
    let (room, mut alice, charlie) = free_seat_with_a_spectator().await;
    ask_for_seat(&room, &charlie);
    room.leave(charlie.id);
    answer(&room, &alice, &charlie, true);
    settle().await;

    assert_eq!(alice.rejection(), Some(ErrorCode::NoSeatRequest));
}
