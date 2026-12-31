//! One example of every message, as it goes over the wire. The snapshots in `snapshots/`
//! are the protocol's reference examples (see docs/PROTOCOL.md): a change to any message
//! shape fails here until the snapshot is reviewed and accepted.

use serde_json::{Value, json};
use uuid::Uuid;

use crate::ai::ladder::BotChoice;
use crate::core::{
    game::{
        actions::Action,
        card::{Card, Suit},
        deck::DeckColor,
        state::{GameState, Seconds, state_types::Seed},
    },
    game_id::GameId,
    game_index::{HandIdx, ScaleIdx, StackIdx},
    player::{PlayerId, PlayerIdx},
};
use crate::infrastructure::{
    protocol::{
        error::ErrorCode,
        message::{ClientMsg, Envelope, ReplyError, ServerMsg},
        server_event::{ServerEvent, TurnEnd},
        views::{
            CardView, ChatLine, DealerView, PersonalPileView, PhaseView, RoomView, SeatView, TurnView, You, Zone,
            dealer_view, final_view, game_view,
        },
    },
    room::{
        chat::Reaction,
        command::{LobbyAction, Request},
        result::{EndReason, GameResult, PlayerStats, Score},
        settings::RoomSettings,
    },
};

const NOW: u64 = 1_800_000_000_000;
const ALICE: PlayerIdx = PlayerIdx(0);
const BOB: PlayerIdx = PlayerIdx(1);

fn player_id(n: u128) -> PlayerId {
    PlayerId(Uuid::from_u128(n))
}

fn card(value: u8, suit: Suit, deck: DeckColor) -> Card {
    Card { value, suit, deck }
}

fn game() -> GameState {
    let mut game = GameState::new(GameId("example".into()), Seed(42), 13, 5, Seconds(60));
    game.start_game();
    game.assign_player(ALICE, player_id(1), "Alice".into());
    game.assign_player(BOB, player_id(2), "Bob".into());
    game
}

fn seat(n: u128, name: &str) -> Option<SeatView> {
    Some(SeatView {
        player_id: player_id(n),
        name: name.into(),
        ready: true,
        connected: true,
        grace_until: None,
        bot: None,
    })
}

/// A room where Alice plays the search bot, between games.
fn bot_room() -> Box<RoomView> {
    let bot = SeatView {
        player_id: player_id(9),
        name: "Lenora".into(),
        ready: true,
        connected: true,
        grace_until: None,
        bot: Some(BotChoice::Lenora),
    };
    Box::new(RoomView {
        settings: RoomSettings { bot: Some(BotChoice::Lenora), ..RoomSettings::default() },
        seats: [seat(1, "Alice"), Some(bot)],
        spectators: 0,
        chat: vec![],
        score: Score { wins: [1, 2], draws: 0 },
        ..*room(PhaseView::Lobby)
    })
}

fn room(phase: PhaseView) -> Box<RoomView> {
    Box::new(RoomView {
        settings: RoomSettings { allow_spectators: true, ..RoomSettings::default() },
        host: Some(ALICE),
        seats: [seat(1, "Alice"), seat(2, "Bob")],
        spectators: 1,
        seat_requests: vec![],
        invite_key: None,
        watchers: vec![],
        last_result: None,
        score: Score { wins: [2, 1], draws: 0 },
        chat: vec![ChatLine { seat: Some(ALICE), name: "Alice".into(), text: "good luck!".into(), at: NOW - 5_000 }],
        phase,
    })
}

fn server_messages() -> Vec<(&'static str, ServerMsg)> {
    let game = game();
    let turn = TurnView { seat: ALICE, number: 1, ends_at: NOW + 60_000 };
    let dealt = card(9, Suit::Spades, DeckColor::Blue);
    let event = |name, event| (name, ServerMsg::event(event));
    vec![
        event(
            "welcome, to a player mid-game",
            ServerEvent::Welcome {
                protocol: 1,
                server_now: NOW,
                you: You { player_id: player_id(1), seat: Some(ALICE) },
                room: room(PhaseView::Playing { game: game_view(&game, Some(ALICE), turn) }),
            },
        ),
        event(
            "welcome, to a spectator in the lobby",
            ServerEvent::Welcome {
                protocol: 1,
                server_now: NOW,
                you: You { player_id: player_id(3), seat: None },
                room: room(PhaseView::Lobby),
            },
        ),
        event(
            "welcome, to a player in a room with a bot",
            ServerEvent::Welcome {
                protocol: 1,
                server_now: NOW,
                you: You { player_id: player_id(1), seat: Some(ALICE) },
                room: bot_room(),
            },
        ),
        event("player_joined", ServerEvent::PlayerJoined { seat: BOB, name: "Bob".into() }),
        event("player_left", ServerEvent::PlayerLeft { seat: BOB }),
        event("player_ready", ServerEvent::PlayerReady { seat: ALICE, ready: true }),
        event(
            "connection, lost",
            ServerEvent::Connection { seat: BOB, connected: false, grace_until: Some(NOW + 120_000) },
        ),
        event("connection, back", ServerEvent::Connection { seat: BOB, connected: true, grace_until: None }),
        event("countdown", ServerEvent::Countdown { starts_at: NOW + 3_000 }),
        event("game_started, as Bob sees it", ServerEvent::GameStarted { game: game_view(&game, Some(BOB), turn) }),
        event(
            "card_moved, a card Alice drew, as Alice sees it",
            ServerEvent::CardMoved {
                from: Zone::Dealer,
                to: Zone::Hand { seat: ALICE, index: 5 },
                card: CardView::Face(dealt),
            },
        ),
        event(
            "card_moved, the same card as everyone else sees it",
            ServerEvent::CardMoved {
                from: Zone::Dealer,
                to: Zone::Hand { seat: ALICE, index: 5 },
                card: CardView::back(&dealt),
            },
        ),
        event(
            "card_moved, a card played onto a scale",
            ServerEvent::CardMoved {
                from: Zone::Hand { seat: ALICE, index: 0 },
                to: Zone::Scale { scale: ScaleIdx(2) },
                card: CardView::Face(card(4, Suit::Hearts, DeckColor::Red)),
            },
        ),
        event(
            "card_moved, from a personal pile to a side stack",
            ServerEvent::CardMoved {
                from: Zone::Personal { seat: BOB },
                to: Zone::Side { seat: BOB, stack: StackIdx(3) },
                card: CardView::Face(card(13, Suit::Clubs, DeckColor::Blue)),
            },
        ),
        event(
            "personal_pile_updated",
            ServerEvent::PersonalPileUpdated {
                seat: BOB,
                pile: PersonalPileView {
                    count: 11,
                    top: Some(card(6, Suit::Diamonds, DeckColor::Red)),
                    colors: vec![DeckColor::Blue, DeckColor::Red, DeckColor::Red],
                },
            },
        ),
        event("scale_completed", ServerEvent::ScaleCompleted { scale: ScaleIdx(2) }),
        event(
            "dealer_updated",
            ServerEvent::DealerUpdated {
                dealer: DealerView {
                    discard: (1..=12).map(|value| card(value, Suit::Hearts, DeckColor::Red)).collect(),
                    ..dealer_view(&game)
                },
            },
        ),
        event("turn", ServerEvent::Turn { seat: BOB, number: 2, ends_at: NOW + 60_000, ended_by: TurnEnd::Move }),
        event(
            "game_over",
            ServerEvent::GameOver {
                result: GameResult {
                    winner: Some(ALICE),
                    reason: EndReason::Cleared,
                    turns: 31,
                    duration_ms: 742_000,
                    players: [
                        PlayerStats { cards_played: 26, cards_left: 0 },
                        PlayerStats { cards_played: 19, cards_left: 8 },
                    ],
                    board: final_view(&game, turn),
                },
                score: Score { wins: [3, 1], draws: 0 },
            },
        ),
        event(
            "settings_changed",
            ServerEvent::SettingsChanged { settings: RoomSettings { chat: false, ..RoomSettings::default() } },
        ),
        event("seat_requested", ServerEvent::SeatRequested { player_id: player_id(3), name: "Carol".into() }),
        event("seat_request_declined", ServerEvent::SeatRequestDeclined),
        event("knocking", ServerEvent::Knocking),
        event(
            "player_renamed",
            ServerEvent::PlayerRenamed { player_id: player_id(2), seat: Some(BOB), name: "Roberto".into() },
        ),
        event("invite_link, to the host", ServerEvent::InviteLink { key: "q7rmx2kd9wbt4hzn8pcv3e".into() }),
        event(
            "chat",
            ServerEvent::Chat(ChatLine { seat: None, name: "Carol".into(), text: "nice move".into(), at: NOW }),
        ),
        event(
            "reaction",
            ServerEvent::Reaction { seat: Some(BOB), name: "Bob".into(), reaction: Reaction::WellPlayed },
        ),
        ("reply, ok", ServerMsg::reply(Some(4), Ok(()))),
        (
            "reply, refused",
            ServerMsg::reply(Some(5), Err(ReplyError::new(ErrorCode::NotYourTurn, "It's not your turn"))),
        ),
        ("reply, to a message without req_id", ServerMsg::reply(None, Ok(()))),
    ]
}

fn client_requests() -> Vec<Request> {
    use LobbyAction::*;
    let lobby = [
        PlayerReady,
        PlayAgain,
        NotReady,
        Leave,
        Resync,
        RequestSeat,
        AnswerSeatRequest { player_id: player_id(3), accept: true },
        Chat { text: "good game".into() },
        React { reaction: Reaction::GoodGame },
        UpdateSettings { settings: RoomSettings { turn_seconds: Seconds(90), ..RoomSettings::default() } },
        NewInviteLink,
        Remove { player_id: player_id(2) },
    ];
    let game = [
        Action::Draw,
        Action::OpenScale { hand_idx: HandIdx(0) },
        Action::PlayHand { hand_idx: HandIdx(1), scale_idx: ScaleIdx(2) },
        Action::PlayPersonal { scale_idx: ScaleIdx(0) },
        Action::PlaySide { stack_idx: StackIdx(3), scale_idx: ScaleIdx(1) },
        Action::MoveToSide { hand_idx: HandIdx(4), stack_idx: StackIdx(0) },
        Action::MovePersonalToSide { stack_idx: StackIdx(2) },
    ];
    lobby.into_iter().map(Request::Lobby).chain(game.into_iter().map(Request::Game)).collect()
}

#[test]
fn server_messages_on_the_wire() {
    let wire: Vec<Value> = server_messages()
        .iter()
        .enumerate()
        .map(|(i, (name, msg))| json!({ "example": name, "json": Envelope { seq: i as u64 + 1, msg } }))
        .collect();
    insta::assert_json_snapshot!(wire);
}

#[test]
fn client_requests_on_the_wire() {
    let wire: Vec<Value> = client_requests()
        .into_iter()
        .enumerate()
        .map(|(i, request)| {
            let mut msg = serde_json::to_value(&request).unwrap();
            msg["req_id"] = json!(i + 1);
            // Every example must read back as the request it shows.
            let parsed: ClientMsg<Request> = serde_json::from_value(msg.clone()).unwrap();
            assert_eq!((parsed.req_id, parsed.body), (Some(i as u64 + 1), request));
            msg
        })
        .collect();
    insta::assert_json_snapshot!(wire);
}
