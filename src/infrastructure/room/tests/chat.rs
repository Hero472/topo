use super::*;

#[tokio::test(start_paused = true)]
async fn chat_can_be_turned_off() {
    let room = TestRoom::with(RoomSettings { chat: false, ..public() });
    let mut alice = room.join(1, "Alice").await;
    let mut bob = room.join(2, "Bob").await;
    bob.events();
    say(&room, &alice, "hi");
    room.request(
        alice.id,
        None,
        Request::Lobby(LobbyAction::React { reaction: crate::infrastructure::room::chat::Reaction::Hello }),
    );
    settle().await;

    assert_eq!(alice.rejection(), Some(ErrorCode::ChatDisabled));
    assert_eq!(alice.replies.len(), 2);
    assert!(alice.replies.iter().all(|r| !r.ok));
    assert!(bob.events().is_empty());
}

fn chat_texts(events: &[ServerEvent]) -> Vec<String> {
    events
        .iter()
        .filter_map(|e| match e {
            ServerEvent::Chat(line) => Some(line.text.clone()),
            _ => None,
        })
        .collect()
}

/// A game with Charlie watching. All inboxes are emptied.
async fn watched_game() -> (TestRoom, Client, Client, Client) {
    let (room, mut alice, mut bob) = playing(true).await;
    let mut charlie = room.attach(id(3), 3, "Charlie");
    settle().await;
    for client in [&mut alice, &mut bob, &mut charlie] {
        client.events();
    }
    (room, alice, bob, charlie)
}

#[tokio::test(start_paused = true)]
async fn a_players_chat_line_reaches_everyone_cleaned_up() {
    let (room, mut alice, mut bob, mut charlie) = watched_game().await;

    say(&room, &alice, "  good luck\u{7}  ");
    settle().await;

    for client in [&mut alice, &mut bob, &mut charlie] {
        let events = client.events();
        assert_eq!(chat_texts(&events), vec!["good luck"]);
        assert!(
            matches!(&events[0], ServerEvent::Chat(line) if line.seat == Some(PlayerIdx(0)) && line.name == "Alice")
        );
    }
}

#[tokio::test(start_paused = true)]
async fn a_spectators_chat_line_reaches_only_spectators() {
    let (room, mut alice, mut bob, mut charlie) = watched_game().await;

    say(&room, &charlie, "go Alice!");
    settle().await;

    assert_eq!(chat_texts(&charlie.events()), vec!["go Alice!"]);
    assert!(alice.events().is_empty());
    assert!(bob.events().is_empty());
}

#[tokio::test(start_paused = true)]
async fn empty_and_too_long_lines_are_refused() {
    let (room, mut alice, mut bob, _charlie) = watched_game().await;

    say(&room, &alice, "   ");
    say(&room, &alice, &"x".repeat(crate::infrastructure::room::chat::MAX_CHAT_CHARS + 1));
    settle().await;

    alice.events();
    let codes: Vec<_> = alice.replies.iter().filter_map(|r| r.error.as_ref().map(|e| e.code.clone())).collect();
    assert_eq!(codes, vec![ErrorCode::BadMessage, ErrorCode::BadMessage]);
    assert!(bob.events().is_empty());
}

#[tokio::test(start_paused = true)]
async fn chat_is_rate_limited() {
    let (room, mut alice, mut bob, _charlie) = watched_game().await;

    for i in 0..6 {
        say(&room, &alice, &format!("line {i}"));
    }
    settle().await;
    assert_eq!(chat_texts(&bob.events()).len(), 5);
    assert_eq!(alice.rejection(), Some(ErrorCode::TooFast));

    sleep(Duration::from_secs(1)).await;
    say(&room, &alice, "again");
    settle().await;
    assert_eq!(chat_texts(&bob.events()), vec!["again"]);
}

#[tokio::test(start_paused = true)]
async fn the_welcome_shows_recent_chat_the_viewer_may_see() {
    let (room, alice, _bob, charlie) = watched_game().await;
    say(&room, &alice, "from a player");
    say(&room, &charlie, "from a spectator");
    settle().await;

    let mut alice = room.reconnect(alice.id, 10).await;
    let (_, view) = welcome(&alice.events()).unwrap();
    assert_eq!(view.chat.iter().map(|l| l.text.as_str()).collect::<Vec<_>>(), vec!["from a player"]);

    let mut dave = room.attach(id(4), 4, "Dave");
    settle().await;
    let (_, view) = welcome(&dave.events()).unwrap();
    assert_eq!(
        view.chat.iter().map(|l| l.text.as_str()).collect::<Vec<_>>(),
        vec!["from a player", "from a spectator"]
    );
}

#[tokio::test(start_paused = true)]
async fn a_reaction_reaches_everyone() {
    let (room, alice, mut bob, mut charlie) = watched_game().await;

    let reaction = crate::infrastructure::room::chat::Reaction::GoodGame;
    room.request(alice.id, None, Request::Lobby(LobbyAction::React { reaction }));
    settle().await;

    let expected = ServerEvent::Reaction { seat: Some(PlayerIdx(0)), name: "Alice".into(), reaction };
    assert_eq!(bob.events(), vec![expected.clone()]);
    assert_eq!(charlie.events(), vec![expected]);
}
