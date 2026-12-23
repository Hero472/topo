use super::*;

fn listed(room: &TestRoom) -> Option<Listed> {
    room.listed.open.lock().unwrap().clone()
}

#[tokio::test(start_paused = true)]
async fn a_public_room_is_listed_while_one_player_waits() {
    let room = TestRoom::with(public());
    assert_eq!(listed(&room), None, "nobody to play against yet");

    let alice = room.join(1, "Alice").await;
    assert_eq!(listed(&room), Some(Listed { host_name: "Alice".into(), settings: public() }));

    room.disconnect(&alice);
    settle().await;
    assert_eq!(listed(&room), None, "the host is away");
    let alice = room.reconnect(alice.id, 10).await;
    assert!(listed(&room).is_some(), "the host is back");

    let bob = room.join(2, "Bob").await;
    assert_eq!(listed(&room), None, "full");
    assert!(room.listed.is_public(), "full, but still public");

    room.leave(bob.id);
    settle().await;
    assert!(listed(&room).is_some(), "a seat is free again");

    update_settings(&room, &alice, RoomSettings::default());
    settle().await;
    assert_eq!(listed(&room), None, "made private");
    assert!(!room.listed.is_public());
}

#[tokio::test(start_paused = true)]
async fn private_rooms_and_games_in_progress_are_never_listed() {
    let room = TestRoom::with(RoomSettings::default());
    let _alice = room.join(1, "Alice").await;
    assert_eq!(listed(&room), None);
    assert!(!room.listed.is_public());

    let room = TestRoom::with(public());
    let alice = room.join(1, "Alice").await;
    let bob = room.join(2, "Bob").await;
    room.ready(&alice, &bob).await;
    sleep(Duration::from_secs(4)).await; // past the countdown
    assert_eq!(listed(&room), None, "playing");
    assert!(room.listed.is_public(), "playing, but still public");
    room.leave(bob.id);
    settle().await;
    assert!(listed(&room).is_some(), "after the game the room is a lobby again, with a free seat");
}
