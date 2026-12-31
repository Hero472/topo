use super::*;

#[tokio::test(start_paused = true)]
async fn a_request_gets_one_reply_after_its_events() {
    let (room, mut alice, _bob) = playing(false).await;

    room.request(alice.id, Some(1), Request::Game(Action::Draw));
    settle().await;

    let msgs = alice.messages();
    assert!(matches!(
        msgs.first(),
        Some(ServerMsg::Event { event: ServerEvent::CardMoved { from: Zone::Dealer, .. } })
    ));
    assert_eq!(replies(&msgs), vec![&Reply { req_id: Some(1), ok: true, error: None }]);
    assert!(matches!(msgs.last(), Some(ServerMsg::Reply(_))), "the reply comes last");
}

#[tokio::test(start_paused = true)]
async fn a_refused_request_gets_one_failed_reply_and_no_events() {
    let (room, _alice, mut bob) = playing(false).await;

    room.request(bob.id, Some(5), Request::Game(Action::Draw));
    settle().await;

    let msgs = bob.messages();
    assert_eq!(msgs.len(), 1);
    let reply = replies(&msgs)[0];
    assert_eq!((reply.req_id, reply.ok), (Some(5), false));
    assert_eq!(reply.error.as_ref().map(|e| e.code.clone()), Some(ErrorCode::NotYourTurn));
}

#[tokio::test(start_paused = true)]
async fn requests_in_the_wrong_phase_are_refused() {
    let (room, mut alice, _bob) = lobby(false).await;
    room.act(&alice, Action::Draw);
    settle().await;
    assert_eq!(alice.rejection(), Some(ErrorCode::WrongPhase));

    let (room, mut alice, _bob) = playing(false).await;
    room.request(alice.id, None, Request::Lobby(LobbyAction::NotReady));
    settle().await;
    assert_eq!(alice.rejection(), Some(ErrorCode::WrongPhase));
}

#[tokio::test(start_paused = true)]
async fn ready_twice_is_answered_ok_both_times() {
    let (room, mut alice, _bob) = lobby(false).await;
    alice.events();

    room.request(alice.id, Some(1), Request::Lobby(LobbyAction::PlayerReady));
    room.request(alice.id, Some(2), Request::Lobby(LobbyAction::PlayerReady));
    settle().await;

    let msgs = alice.messages();
    let answered: Vec<_> = replies(&msgs).iter().map(|r| (r.req_id, r.ok)).collect();
    assert_eq!(answered, vec![(Some(1), true), (Some(2), true)]);
    let readies =
        msgs.iter().filter(|m| matches!(m, ServerMsg::Event { event: ServerEvent::PlayerReady { .. } })).count();
    assert_eq!(readies, 1, "only the first one is announced");
}

#[tokio::test(start_paused = true)]
async fn leaving_is_answered_before_the_socket_is_dropped() {
    let (room, _alice, mut bob) = lobby(false).await;
    bob.events();

    room.request(bob.id, Some(9), Request::Lobby(LobbyAction::Leave));
    settle().await;

    let msgs = bob.messages();
    assert_eq!(replies(&msgs), vec![&Reply { req_id: Some(9), ok: true, error: None }]);
    assert!(matches!(msgs.last(), Some(ServerMsg::Close { code: close_code::LEFT, .. })));
    assert!(bob.rx.is_closed(), "the room let go of Bob's socket");
}
