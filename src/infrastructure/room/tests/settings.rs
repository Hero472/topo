use super::*;

#[tokio::test(start_paused = true)]
async fn the_host_changes_settings_and_both_must_ready_again() {
    let (room, mut alice, mut bob) = lobby(false).await;
    room.ready_one(bob.id);
    settle().await;
    update_settings(&room, &alice, slow_turns());
    settle().await;

    let changed = ServerEvent::SettingsChanged { settings: slow_turns() };
    assert!(alice.events().contains(&changed));
    assert!(bob.events().contains(&changed));
    assert_eq!(alice.rejection(), None);

    room.request(bob.id, None, Request::Lobby(LobbyAction::Resync));
    settle().await;
    let (_, view) = welcome(&bob.events()).unwrap();
    assert_eq!(view.settings, slow_turns());
    assert_eq!(view.host, Some(PlayerIdx(0)));
    assert!(view.seats.iter().flatten().all(|seat| !seat.ready), "bob's ready flag was cleared");
}

#[tokio::test(start_paused = true)]
async fn only_the_host_changes_settings_and_only_between_games() {
    let (room, mut alice, mut bob) = lobby(false).await;
    update_settings(&room, &bob, slow_turns());
    settle().await;
    assert_eq!(bob.rejection(), Some(ErrorCode::NotHost));

    update_settings(&room, &alice, RoomSettings { turn_seconds: Seconds(5), ..RoomSettings::default() });
    settle().await;
    assert_eq!(alice.rejection(), Some(ErrorCode::InvalidSettings));

    let (room, mut alice, _bob) = playing(false).await;
    update_settings(&room, &alice, slow_turns());
    settle().await;
    assert_eq!(alice.rejection(), Some(ErrorCode::WrongPhase));
}

#[tokio::test(start_paused = true)]
async fn the_other_player_hosts_once_the_creator_leaves() {
    let (room, alice, mut bob) = lobby(false).await;
    room.leave(alice.id);
    update_settings(&room, &bob, slow_turns());
    settle().await;

    assert!(bob.events().contains(&ServerEvent::SettingsChanged { settings: slow_turns() }));
    assert_eq!(bob.rejection(), None);
}

#[tokio::test(start_paused = true)]
async fn turning_spectators_off_sends_them_away() {
    let (room, alice, _bob) = lobby(true).await;
    let mut charlie = room.connect(id(3), 3);
    settle().await;
    update_settings(&room, &alice, RoomSettings::default());
    settle().await;

    charlie.events();
    assert_eq!(charlie.closed, Some(close_code::ROOM_CLOSED));
    assert_eq!(room.check_join(id(3)).await, JoinStatus::Full);
}
