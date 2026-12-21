use super::*;

/// A private lobby: Alice, who created it, is seated and holds the invite link's key.
async fn private_lobby() -> (TestRoom, Client, String) {
    let room = TestRoom::with(RoomSettings::default());
    let mut alice = room.join(1, "Alice").await;
    let (_, view) = welcome(&alice.events()).unwrap();
    (room, alice, view.invite_key.expect("the host sees the link"))
}

#[tokio::test(start_paused = true)]
async fn nobody_can_knock_on_an_empty_private_room() {
    let room = TestRoom::with(RoomSettings::default());
    assert_eq!(room.check_join(id(2)).await, JoinStatus::NoHost);
    let mut bob = room.join(2, "Bob").await;
    bob.events();
    assert_eq!(bob.closed, Some(close_code::NO_HOST));
}

#[tokio::test(start_paused = true)]
async fn a_visitor_with_only_the_code_knocks_and_the_host_lets_them_in() {
    let (room, mut alice, _) = private_lobby().await;
    let mut bob = room.join(2, "Bob").await;
    assert_eq!(bob.events(), vec![ServerEvent::Knocking], "nothing of the room yet");
    assert_eq!(alice.events(), vec![ServerEvent::SeatRequested { player_id: bob.id, name: "Bob".into() }]);
    assert_eq!(room.check_join(id(3)).await, JoinStatus::Knock);

    say(&room, &bob, "let me in");
    settle().await;
    assert_eq!(bob.rejection(), Some(ErrorCode::NotAPlayer));

    answer(&room, &alice, &bob, true);
    settle().await;
    let (you, view) = welcome(&bob.events()).expect("welcomed as a player");
    assert_eq!((you.seat, view.invite_key), (Some(PlayerIdx(1)), None), "only the host sees the link");
    assert_eq!(alice.events(), vec![ServerEvent::PlayerJoined { seat: PlayerIdx(1), name: "Bob".into() }]);
}

#[tokio::test(start_paused = true)]
async fn a_knock_survives_a_settings_change() {
    let (room, alice, _) = private_lobby().await;
    let mut bob = room.join(2, "Bob").await;
    update_settings(&room, &alice, slow_turns());
    answer(&room, &alice, &bob, true);
    settle().await;
    assert_eq!(welcome(&bob.events()).expect("still let in").0.seat, Some(PlayerIdx(1)));
}

#[tokio::test(start_paused = true)]
async fn a_visitor_the_host_turns_away_is_closed_out() {
    let (mut room, alice, _) = private_lobby().await;
    let mut bob = room.join(2, "Bob").await;
    answer(&room, &alice, &bob, false);
    settle().await;

    assert_eq!(bob.events(), vec![ServerEvent::Knocking, ServerEvent::SeatRequestDeclined]);
    assert_eq!(bob.closed, Some(close_code::TURNED_AWAY));
    assert!(!room.is_shut_down().await, "a visitor leaving does not close the room");
}

#[tokio::test(start_paused = true)]
async fn the_invite_link_seats_once_and_the_host_gets_a_new_one() {
    let (room, mut alice, key) = private_lobby().await;
    let mut charlie = room.join(3, "Charlie").await; // knocks
    let mut bob = room.attach_with_key(id(2), 2, "Bob", Some(key.clone()));
    settle().await;

    assert_eq!(welcome(&bob.events()).unwrap().0.seat, Some(PlayerIdx(1)));
    let new_key = alice.events().into_iter().find_map(|e| match e {
        ServerEvent::InviteLink { key } => Some(key),
        _ => None,
    });
    assert!(new_key.is_some_and(|new_key| new_key != key), "the used link is replaced");
    charlie.events();
    assert_eq!(charlie.closed, Some(close_code::ROOM_FULL), "the room filled up");

    room.leave(bob.id);
    settle().await;
    let mut bob = room.attach_with_key(id(2), 20, "Bob", Some(key));
    settle().await;
    assert_eq!(bob.events(), vec![ServerEvent::Knocking], "the old link no longer seats");
}

#[tokio::test(start_paused = true)]
async fn only_the_host_makes_a_new_link() {
    let (room, mut alice, key) = private_lobby().await;
    let mut bob = room.attach_with_key(id(2), 2, "Bob", Some(key));
    settle().await;
    alice.events();

    room.request(bob.id, None, Request::Lobby(LobbyAction::NewInviteLink));
    room.request(alice.id, None, Request::Lobby(LobbyAction::NewInviteLink));
    settle().await;
    assert_eq!(bob.rejection(), Some(ErrorCode::NotHost));
    assert!(has(&alice.events(), |e| matches!(e, ServerEvent::InviteLink { .. })));
}
