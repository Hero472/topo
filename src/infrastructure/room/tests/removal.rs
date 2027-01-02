use super::*;

fn remove(room: &TestRoom, host: &Client, target: PlayerId) {
    room.request(host.id, None, Request::Lobby(LobbyAction::Remove { player_id: target }));
}

#[tokio::test(start_paused = true)]
async fn the_host_removes_a_spectator_for_good() {
    let (room, mut alice, _bob) = lobby(true).await;
    let mut charlie = room.connect(id(3), 3);
    settle().await;
    alice.events();
    room.request(alice.id, None, Request::Lobby(LobbyAction::Resync));
    settle().await;
    let (_, view) = welcome(&alice.events()).unwrap();
    assert_eq!(
        view.watchers.iter().map(|w| w.player_id).collect::<Vec<_>>(),
        vec![charlie.id],
        "the host sees who watches"
    );

    remove(&room, &alice, charlie.id);
    settle().await;
    charlie.events();
    assert_eq!(charlie.closed, Some(close_code::TURNED_AWAY));

    let mut again = room.reconnect(charlie.id, 30).await;
    again.events();
    assert_eq!(again.closed, Some(close_code::TURNED_AWAY), "can't come back");
}

#[tokio::test(start_paused = true)]
async fn the_host_removes_the_other_player_between_games() {
    let (room, mut alice, mut bob) = lobby(false).await;
    alice.events();
    remove(&room, &alice, bob.id);
    settle().await;

    bob.events();
    assert_eq!(bob.closed, Some(close_code::TURNED_AWAY));
    assert_eq!(alice.events(), vec![ServerEvent::PlayerLeft { seat: PlayerIdx(1) }]);
    assert_eq!(room.check_join(id(3)).await, JoinStatus::New, "the seat is free for someone else");
}

#[tokio::test(start_paused = true)]
async fn only_the_host_removes_and_not_during_a_game() {
    let (room, mut alice, mut bob) = lobby(false).await;
    remove(&room, &bob, alice.id);
    remove(&room, &alice, alice.id);
    settle().await;
    assert_eq!(bob.rejection(), Some(ErrorCode::NotHost));
    assert_eq!(alice.rejection(), Some(ErrorCode::NotAPlayer));

    let (room, mut alice, bob) = playing(false).await;
    remove(&room, &alice, bob.id);
    settle().await;
    assert_eq!(alice.rejection(), Some(ErrorCode::WrongPhase));
}
