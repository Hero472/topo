use super::*;

// ── Playing: moves ──

#[tokio::test(start_paused = true)]
async fn draw_refills_only_the_drawers_hand() {
    let (room, mut alice, mut bob) = playing(false).await;

    room.act(&alice, Action::Draw);
    settle().await;

    let alice_saw = dealt(&alice.events());
    let bob_saw = dealt(&bob.events());
    assert!(!alice_saw.is_empty());
    assert!(alice_saw.iter().all(|c| !is_back(c)), "the drawer sees the cards");
    assert_eq!(bob_saw.len(), alice_saw.len());
    assert!(bob_saw.iter().all(is_back), "the opponent sees backs");
}

#[tokio::test(start_paused = true)]
async fn action_out_of_turn_is_rejected() {
    let (room, _alice, mut bob) = playing(false).await;

    room.act(&bob, Action::Draw);
    settle().await;

    assert_eq!(bob.rejection(), Some(ErrorCode::NotYourTurn));
}

#[tokio::test(start_paused = true)]
async fn second_draw_in_a_turn_is_rejected() {
    let (room, mut alice, _bob) = playing(false).await;

    room.act(&alice, Action::Draw);
    room.act(&alice, Action::Draw);
    settle().await;

    let events = alice.events();
    assert_eq!(events.iter().filter(|e| matches!(e, ServerEvent::DealerUpdated { .. })).count(), 1);
    assert_eq!(alice.rejection(), Some(ErrorCode::InvalidMove));
}

#[tokio::test(start_paused = true)]
async fn move_with_a_bad_index_is_rejected() {
    let (room, mut alice, _bob) = playing(false).await;

    room.act(&alice, Action::Draw);
    room.act(&alice, Action::MoveToSide { hand_idx: HandIdx(0), stack_idx: StackIdx(10) });
    settle().await;

    assert_eq!(alice.rejection(), Some(ErrorCode::CardNotFound));
}

#[tokio::test(start_paused = true)]
async fn turns_alternate_with_move_to_side() {
    let (room, mut alice, mut bob) = playing(false).await;

    room.act(&alice, Action::Draw);
    room.act(&alice, Action::MoveToSide { hand_idx: HandIdx(0), stack_idx: StackIdx(3) });
    settle().await;
    for events in [alice.events(), bob.events()] {
        assert!(has(&events, |e| matches!(
            e,
            ServerEvent::Turn { seat: PlayerIdx(1), number: 2, ended_by: TurnEnd::Move, .. }
        )));
        let to_side = |e: &ServerEvent| {
            matches!(
                e,
                ServerEvent::CardMoved {
                    from: Zone::Hand { seat: PlayerIdx(0), index: 0 },
                    to: Zone::Side { seat: PlayerIdx(0), stack: StackIdx(3) },
                    card: CardView::Face(_),
                }
            )
        };
        assert!(has(&events, to_side));
    }

    room.act(&bob, Action::Draw);
    room.act(&bob, Action::MoveToSide { hand_idx: HandIdx(2), stack_idx: StackIdx(0) });
    settle().await;
    for events in [alice.events(), bob.events()] {
        assert_eq!(turn_started(&events), Some(PlayerIdx(0)));
    }
}

#[tokio::test(start_paused = true)]
async fn a_closed_connection_does_not_break_the_room() {
    let (room, mut alice, bob) = playing(false).await;
    drop(bob); // Bob's socket is gone, but the room has not heard about it yet

    room.act(&alice, Action::Draw);
    settle().await;

    assert!(!dealt(&alice.events()).is_empty());
}

// ── Playing: turn clock ──

#[tokio::test(start_paused = true)]
async fn turn_times_out_and_passes_to_the_other_player() {
    let (_room, mut alice, mut bob) = playing(false).await;

    sleep(Duration::from_secs(TURN - 1)).await;
    assert_eq!(timed_out(&alice.events()), None);

    sleep(Duration::from_secs(2)).await;
    for events in [alice.events(), bob.events()] {
        assert_eq!(turn_started(&events), Some(PlayerIdx(1)));
        assert_eq!(timed_out(&events), Some(PlayerIdx(0)));
    }

    sleep(Duration::from_secs(TURN)).await;
    let events = alice.events();
    assert_eq!(turn_started(&events), Some(PlayerIdx(0)));
    assert_eq!(timed_out(&events), Some(PlayerIdx(1)));
}

#[tokio::test(start_paused = true)]
async fn turn_still_times_out_after_a_move() {
    let (room, mut alice, _bob) = playing(false).await;

    room.act(&alice, Action::Draw);
    sleep(Duration::from_secs(TURN - 1)).await;
    assert_eq!(timed_out(&alice.events()), None);

    sleep(Duration::from_secs(2)).await;
    assert_eq!(timed_out(&alice.events()), Some(PlayerIdx(0)));
}

#[tokio::test(start_paused = true)]
async fn turn_clock_keeps_running_while_disconnected() {
    let (room, alice, mut bob) = playing(false).await;

    room.disconnect(&alice);
    sleep(Duration::from_secs(30)).await;
    let mut alice = room.reconnect(alice.id, 50).await;

    let (_, view) = welcome(&alice.events()).expect("welcome");
    assert_eq!(turn_seconds_remaining(&view), Some(Seconds(30)));
    assert!(has(&bob.events(), |e| matches!(e, ServerEvent::Connection { seat: PlayerIdx(0), connected: true, .. })));

    // 60 s after the turn started, not 60 s after the reconnect.
    sleep(Duration::from_secs(31)).await;
    assert_eq!(timed_out(&bob.events()), Some(PlayerIdx(0)));
}

#[tokio::test(start_paused = true)]
async fn clock_resets_for_the_turn_after_a_timeout() {
    let (room, alice, _bob) = playing(false).await;

    sleep(Duration::from_secs(TURN + 10)).await; // 10 s into the second turn
    let mut alice = room.reconnect(alice.id, 60).await;

    let (_, view) = welcome(&alice.events()).expect("welcome");
    assert_eq!(turn_seconds_remaining(&view), Some(Seconds(TURN - 10)));
}

// ── Playing: disconnects and leaving ──

#[tokio::test(start_paused = true)]
async fn dropping_out_before_the_game_takes_back_ready_and_stops_the_countdown() {
    let (room, alice, mut bob) = lobby(false).await;
    room.ready(&alice, &bob).await;
    room.disconnect(&alice);
    settle().await;
    assert!(bob.events().contains(&ServerEvent::PlayerReady { seat: PlayerIdx(0), ready: false }));

    sleep(Duration::from_secs(10)).await;
    assert!(!has(&bob.events(), |e| matches!(e, ServerEvent::GameStarted { .. })), "no game without Alice");
}

#[tokio::test(start_paused = true)]
async fn disconnect_from_an_old_connection_is_ignored() {
    let (room, alice, mut bob) = lobby(false).await;
    let _alice_new = room.connect(alice.id, 10);
    room.disconnect(&alice); // the old socket (conn 1) closes after the new one opened
    settle().await;
    assert!(!has(&bob.events(), |e| matches!(e, ServerEvent::Connection { connected: false, .. })));

    room.send(RoomCommand::NetworkDisconnect { player_id: alice.id, conn_id: ConnId(10) });
    settle().await;
    assert!(has(&bob.events(), |e| matches!(e, ServerEvent::Connection { connected: false, .. })));
}

#[tokio::test(start_paused = true)]
async fn reconnecting_within_the_grace_period_keeps_the_seat() {
    let (room, mut alice, bob) = playing(false).await;

    room.disconnect(&bob);
    sleep(Duration::from_secs(GRACE / 2)).await;
    let _bob = room.reconnect(bob.id, 20).await;
    sleep(Duration::from_secs(GRACE)).await;

    assert_eq!(game_over(&alice.events()), None);
}

#[tokio::test(start_paused = true)]
async fn grace_period_running_out_forfeits_the_game() {
    let (room, mut alice, bob) = playing(false).await;

    room.disconnect(&bob);
    sleep(Duration::from_secs(GRACE - 1)).await;
    let events = alice.events();
    let grace_until = events.iter().find_map(|e| match e {
        ServerEvent::Connection { seat: PlayerIdx(1), connected: false, grace_until } => *grace_until,
        _ => None,
    });
    // The paused test clock doesn't move the wall clock, so it still reads the disconnect time.
    let expected = crate::infrastructure::clock::now_ms() + GRACE * 1000;
    assert!(grace_until.is_some_and(|at| at.abs_diff(expected) < 50), "the seat is kept for {GRACE} s");
    assert_eq!(game_over(&events), None);

    sleep(Duration::from_secs(2)).await;
    assert_eq!(game_over(&alice.events()), Some((Some(PlayerIdx(0)), EndReason::OpponentGone)));
}

#[tokio::test(start_paused = true)]
async fn leaving_mid_game_gives_the_opponent_the_win() {
    let (room, alice, mut bob) = playing(false).await;

    room.leave(alice.id);
    settle().await;

    let events = bob.events();
    assert!(has(&events, |e| matches!(e, ServerEvent::PlayerLeft { seat: PlayerIdx(0) })));
    assert_eq!(game_over(&events), Some((Some(PlayerIdx(1)), EndReason::OpponentLeft)));
}

#[tokio::test(start_paused = true)]
async fn the_result_shows_the_final_board_face_up_and_each_players_cards() {
    let (room, mut alice, bob) = playing(false).await;
    sleep(Duration::from_secs(TURN)).await; // Alice's turn times out
    room.act(&bob, Action::Draw);
    settle().await;
    room.leave(bob.id);
    settle().await;

    let result = result(&alice.events()).expect("a game_over");
    assert_eq!(result.turns, 2);
    assert!(result.duration_ms >= TURN * 1000);
    for board in &result.board.boards {
        assert!(board.hand.iter().all(|card| !is_back(card)), "every hand is face up");
        let left = result.players[board.seat.as_usize()].cards_left;
        assert_eq!(left, board.hand.len() + board.personal.count);
    }
    assert_eq!(result.players.map(|p| p.cards_played), [0, 0], "nobody put a card on a scale");
}
