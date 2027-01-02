use super::*;
use crate::ai::ladder::BotChoice;
use crate::infrastructure::room::bot::{BotAnswer, PAUSE};

// ── Rooms with a bot ──

/// A room with `bot`, its creator Alice seated. Her inbox is emptied.
pub async fn bot_room(bot: BotChoice) -> (TestRoom, Client) {
    let room = TestRoom::with(RoomSettings { turn_seconds: Seconds(TURN), bot: Some(bot), ..RoomSettings::default() });
    let mut alice = room.join(1, "Alice").await;
    alice.events();
    (room, alice)
}

/// Alice gets ready, and after the countdown the game starts on her turn.
pub async fn start(room: &TestRoom, alice: &mut Client) {
    room.ready_one(alice.id);
    sleep(Duration::from_secs(3)).await;
    settle().await;
    assert!(
        alice.events().iter().any(|e| matches!(e, ServerEvent::GameStarted { game } if game.turn.seat == PlayerIdx(0)))
    );
}

/// Cards the bot moved, among `events`.
fn bot_moves(events: &[ServerEvent]) -> usize {
    events
        .iter()
        .filter(|e| matches!(e, ServerEvent::CardMoved { from, .. } if from_seat(from) == Some(PlayerIdx(1))))
        .count()
}

fn from_seat(zone: &Zone) -> Option<PlayerIdx> {
    match zone {
        Zone::Hand { seat, .. } | Zone::Personal { seat } | Zone::Side { seat, .. } => Some(*seat),
        _ => None,
    }
}

/// Alice ends her turn at once: she draws and puts her first card on a side stack. (With an
/// empty hand the move is refused and the turn runs out.)
fn pass(room: &TestRoom, alice: &Client) {
    room.act(alice, Action::Draw);
    room.act(alice, Action::MoveToSide { hand_idx: HandIdx(0), stack_idx: StackIdx(0) });
}

/// Plays a game to its end, Alice passing each turn, and returns what Alice saw.
pub async fn play_out(room: &TestRoom, alice: &mut Client) -> Vec<ServerEvent> {
    let mut seen = vec![];
    let mut passed_turn = 0;
    for _ in 0..20_000 {
        seen.extend(alice.events());
        if game_over(&seen).is_some() {
            return seen;
        }
        let turn = seen.iter().rev().find_map(|e| match e {
            ServerEvent::Turn { seat, number, .. } => Some((*seat, *number)),
            ServerEvent::GameStarted { game } => Some((game.turn.seat, game.turn.number)),
            _ => None,
        });
        match turn {
            Some((PlayerIdx(0), number)) if number != passed_turn => {
                pass(room, alice);
                passed_turn = number;
                settle().await;
            }
            _ => sleep(PAUSE).await,
        }
    }
    panic!("the game never ended");
}

#[tokio::test(start_paused = true)]
async fn the_bot_sits_in_the_second_seat_ready_and_connected() {
    let room = TestRoom::with(RoomSettings { bot: Some(BotChoice::Lenora), ..RoomSettings::default() });
    let mut alice = room.join(1, "Alice").await;
    let (you, view) = welcome(&alice.events()).expect("a welcome");
    assert_eq!(you.seat, Some(PlayerIdx(0)));
    assert_eq!(view.host, Some(PlayerIdx(0)));
    let bot = view.seats[1].as_ref().expect("the bot's seat");
    assert_eq!((bot.bot, bot.ready, bot.connected, bot.name.as_str()), (Some(BotChoice::Lenora), true, true, "Lenora"));
}

#[tokio::test(start_paused = true)]
async fn the_game_starts_when_the_person_is_ready() {
    let (room, mut alice) = bot_room(BotChoice::Rex).await;
    start(&room, &mut alice).await;
}

#[tokio::test(start_paused = true)]
async fn the_bot_draws_at_once_then_moves_after_a_pause() {
    let (room, mut alice) = bot_room(BotChoice::Rex).await;
    start(&room, &mut alice).await;
    pass(&room, &alice);
    settle().await;
    let events = alice.events();
    assert_eq!(turn_started(&events), Some(PlayerIdx(1)));
    assert!(
        has(&events, |e| matches!(
            e,
            ServerEvent::CardMoved { from: Zone::Dealer, to: Zone::Hand { seat: PlayerIdx(1), .. }, .. }
        )),
        "the bot drew"
    );
    assert_eq!(bot_moves(&events), 0, "nothing before the pause");

    sleep(PAUSE).await;
    settle().await;
    assert_eq!(bot_moves(&alice.events()), 1, "one action after the pause");
}

#[tokio::test(start_paused = true)]
async fn a_whole_game_against_each_bot_ends_and_a_rematch_starts() {
    for bot in BotChoice::ALL {
        let (room, mut alice) = bot_room(bot).await;
        start(&room, &mut alice).await;
        let events = play_out(&room, &mut alice).await;
        let result = result(&events).expect("a result");
        // Alice only ever moves her first card aside, so once her hand is empty she misses turns.
        assert!(
            matches!(result.reason, EndReason::Cleared | EndReason::NoMovesLeft | EndReason::MissedTurns),
            "{bot:?}: {:?}",
            result.reason
        );
        assert!(result.players[1].cards_played > 0, "{bot:?} played");
        assert!(
            has(&events, |e| matches!(e, ServerEvent::PlayerReady { seat: PlayerIdx(1), ready: true })),
            "the bot wants a rematch"
        );

        room.request(alice.id, None, Request::Lobby(LobbyAction::PlayAgain));
        sleep(Duration::from_secs(3)).await;
        settle().await;
        assert!(has(&alice.events(), |e| matches!(e, ServerEvent::GameStarted { .. })), "{bot:?} rematch");
    }
}

#[tokio::test(start_paused = true)]
async fn an_answer_the_room_is_not_waiting_for_is_ignored() {
    let (room, mut alice) = bot_room(BotChoice::Rex).await;
    room.send(RoomCommand::BotAction { ticket: 99, answer: Some(BotAnswer { action: Action::Draw, micros: 0 }) });
    settle().await;
    start(&room, &mut alice).await;
    room.send(RoomCommand::BotAction { ticket: 99, answer: Some(BotAnswer { action: Action::Draw, micros: 0 }) });
    settle().await;
    assert!(alice.events().is_empty(), "nothing happened");
    // Alice can still play her turn.
    room.act(&alice, Action::Draw);
    settle().await;
    assert_eq!(alice.rejection(), None);
}

/// The room hears that the bot crashed while thinking about `ticket`.
async fn crash(room: &TestRoom, ticket: u64) {
    room.send(RoomCommand::BotAction { ticket, answer: None });
    settle().await;
}

#[tokio::test(start_paused = true)]
async fn when_the_bot_crashes_a_legal_action_is_played_for_it() {
    let (room, mut alice) = bot_room(BotChoice::Rex).await;
    start(&room, &mut alice).await;
    let _nobody_thinks = room.thinkers.hold_all();
    pass(&room, &alice);
    sleep(PAUSE).await;
    settle().await;
    assert_eq!(bot_moves(&alice.events()), 0, "it waits for a place to think");

    crash(&room, 1).await;
    assert_eq!(bot_moves(&alice.events()), 1);
}

#[tokio::test(start_paused = true)]
async fn a_bot_that_never_answered_plays_again_on_its_next_turn() {
    let (room, mut alice) = bot_room(BotChoice::Rex).await;
    start(&room, &mut alice).await;
    let _nobody_thinks = room.thinkers.hold_all();
    pass(&room, &alice);
    sleep(Duration::from_secs(TURN)).await;
    settle().await;
    assert_eq!(timed_out(&alice.events()), Some(PlayerIdx(1)));

    pass(&room, &alice);
    sleep(PAUSE).await;
    settle().await;
    alice.events();
    crash(&room, 1).await;
    assert_eq!(bot_moves(&alice.events()), 0, "the answer to its last turn is too late");
    crash(&room, 2).await;
    assert_eq!(bot_moves(&alice.events()), 1, "the room asked again");
}

#[tokio::test(start_paused = true)]
async fn leaving_mid_game_closes_the_room() {
    let (mut room, mut alice) = bot_room(BotChoice::Lenora).await;
    start(&room, &mut alice).await;
    room.leave(alice.id);
    assert!(room.is_shut_down().await);
}

#[tokio::test(start_paused = true)]
async fn leaving_between_games_closes_the_room() {
    let (mut room, alice) = bot_room(BotChoice::Rex).await;
    room.leave(alice.id);
    assert!(room.is_shut_down().await);
}

#[tokio::test(start_paused = true)]
async fn nobody_else_can_sit_and_the_bot_lets_nobody_in() {
    let room = TestRoom::with(RoomSettings { bot: Some(BotChoice::Rex), ..RoomSettings::default() });
    // Only the bot is seated: it can't open the door.
    assert_eq!(room.check_join(id(2)).await, JoinStatus::NoHost);
    let mut bob = room.join(2, "Bob").await;
    bob.events();
    assert_eq!(bob.closed, Some(close_code::NO_HOST));

    let _alice = room.join(1, "Alice").await;
    assert_eq!(room.check_join(id(3)).await, JoinStatus::Full);
}

#[tokio::test(start_paused = true)]
async fn the_bot_cant_be_removed() {
    let (room, mut alice) = bot_room(BotChoice::Rex).await;
    room.request(alice.id, None, Request::Lobby(LobbyAction::Resync));
    settle().await;
    let (_, view) = welcome(&alice.events()).unwrap();
    let bot = view.seats[1].as_ref().unwrap().player_id;
    room.request(alice.id, None, Request::Lobby(LobbyAction::Remove { player_id: bot }));
    settle().await;
    assert_eq!(alice.rejection(), Some(ErrorCode::NotAPlayer));
}

#[tokio::test(start_paused = true)]
async fn changing_the_setting_swaps_or_removes_the_bot() {
    let (room, mut alice) = bot_room(BotChoice::Rex).await;
    update_settings(&room, &alice, RoomSettings { bot: Some(BotChoice::Lenora), ..RoomSettings::default() });
    settle().await;
    let (_, view) = welcome(&alice.events()).expect("the room again");
    assert_eq!(view.seats[1].as_ref().and_then(|seat| seat.bot), Some(BotChoice::Lenora));

    update_settings(&room, &alice, RoomSettings::default());
    settle().await;
    let (_, view) = welcome(&alice.events()).expect("the room again");
    assert!(view.seats[1].is_none(), "the seat is free for a friend");
}

#[tokio::test(start_paused = true)]
async fn a_bot_needs_a_free_seat() {
    let (room, mut alice, _bob) = lobby(false).await;
    update_settings(&room, &alice, RoomSettings { bot: Some(BotChoice::Rex), ..RoomSettings::default() });
    settle().await;
    assert_eq!(alice.rejection(), Some(ErrorCode::NoFreeSeat));
}

#[tokio::test(start_paused = true)]
async fn a_room_with_a_bot_is_never_listed() {
    let (room, _alice) = bot_room(BotChoice::Rex).await;
    assert_eq!(*room.listed.open.lock().unwrap(), None);
    assert!(!room.listed.is_public());
}

#[test]
fn a_room_with_a_bot_must_be_private() {
    let settings =
        RoomSettings { bot: Some(BotChoice::Lenora), visibility: Visibility::Public, ..RoomSettings::default() };
    assert_eq!(settings.validate(), Err("a room with a bot must be private"));
}
