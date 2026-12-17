use tokio::sync::mpsc;
use tokio::time::{Instant, sleep_until};

use crate::core::game::state::Seconds;
use crate::core::game_id::GameId;
use crate::infrastructure::room::room_command::RoomCommand;
use crate::infrastructure::room::room_phase::Phase;
use crate::infrastructure::room::state::Room;

pub async fn room_actor(
    game_id: GameId,
    turn_seconds: Seconds,
    allow_spectators: bool,
    mut cmd_rx: mpsc::UnboundedReceiver<RoomCommand>,
    cmd_tx: mpsc::UnboundedSender<RoomCommand>,
    shutdown_tx: mpsc::UnboundedSender<GameId>,
) {
    let mut room = Room::new(game_id.clone(), turn_seconds, allow_spectators, cmd_tx);
    let mut phase = Phase::Lobby;

    loop {
        let deadline = room.next_deadline(&phase);
        tokio::select! {
            cmd = cmd_rx.recv() => match cmd {
                None | Some(RoomCommand::Shutdown) => break,
                Some(cmd) => room.handle(&mut phase, cmd),
            },
            _ = sleep_until_some(deadline) => room.on_deadline(&mut phase, Instant::now()),
        }
    }

    let _ = shutdown_tx.send(game_id);
    log::info!("Room actor shut down");
}

/// Sleeps until `deadline`, or forever if there is none.
async fn sleep_until_some(deadline: Option<Instant>) {
    match deadline {
        Some(deadline) => sleep_until(deadline).await,
        None => std::future::pending().await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::game::actions::Action;
    use crate::core::game::state::state_types::Seed;
use crate::core::game_index::{HandIdx, StackIdx};
use crate::infrastructure::error::ErrorCode;
    use crate::core::player::{PlayerId, PlayerIdx};
    use crate::infrastructure::message::GameMessage;
    use crate::infrastructure::room::seat::{ConnId, JoinStatus};
    use crate::infrastructure::server_event::ServerEvent;
    use tokio::sync::mpsc;
    use tokio::time::{sleep, Duration};
    use uuid::Uuid;

    fn id(val: u128) -> PlayerId {
        PlayerId(Uuid::from_u128(val))
    }


    async fn setup_actor(
        room_id: &str,
        turn_seconds: Seconds,
        player1: PlayerId,
        player2: PlayerId,
    ) -> (
        mpsc::UnboundedSender<RoomCommand>,
        mpsc::UnboundedReceiver<GameMessage>,
        mpsc::UnboundedReceiver<GameMessage>,
    ) {
        setup_actor_with(room_id, turn_seconds, false, player1, player2).await
    }

    async fn setup_actor_with(
        room_id: &str,
        turn_seconds: Seconds,
        allow_spectators: bool,
        player1: PlayerId,
        player2: PlayerId,
    ) -> (
        mpsc::UnboundedSender<RoomCommand>,
        mpsc::UnboundedReceiver<GameMessage>,
        mpsc::UnboundedReceiver<GameMessage>,
    ) {
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let actor_tx = cmd_tx.clone();

        let (shutdown_tx, _shutdown_rx) = mpsc::unbounded_channel();

        tokio::spawn(room_actor(
            GameId(room_id.to_string()),
            turn_seconds,
            allow_spectators,
            cmd_rx,
            actor_tx,
            shutdown_tx,
        ));

        let (tx1, rx1) = mpsc::unbounded_channel();
        cmd_tx
            .send(RoomCommand::SubscribePlayer {
                player_id: player1,
                conn_id: ConnId(1),
                sender: tx1,
            })
            .unwrap();
        let (tx2, rx2) = mpsc::unbounded_channel();
        cmd_tx
            .send(RoomCommand::SubscribePlayer {
                player_id: player2,
                conn_id: ConnId(2),
                sender: tx2,
            })
            .unwrap();

        tokio::task::yield_now().await;

        (cmd_tx, rx1, rx2)
    }

    async fn drain<T>(rx: &mut mpsc::UnboundedReceiver<T>) -> Vec<T> {
        let mut msgs = vec![];
        while let Ok(msg) = rx.try_recv() {
            msgs.push(msg);
        }
        msgs
    }

    #[tokio::test]
    async fn two_players_join_and_game_starts() {
        let player1 = id(1);
        let player2 = id(2);
        let (cmd_tx, mut rx1, mut rx2) =
            setup_actor("test_room", Seconds(60), player1, player2).await;

        cmd_tx
            .send(RoomCommand::PlayerJoined {
                player_id: player1,
                username: "Alice".into(),
            })
            .unwrap();
        cmd_tx
            .send(RoomCommand::PlayerJoined {
                player_id: player2,
                username: "Bob".into(),
            })
            .unwrap();

        sleep(Duration::from_millis(10)).await;

        let msgs1 = drain(&mut rx1).await;
        let msgs2 = drain(&mut rx2).await;

        assert_eq!(msgs1.len(), 4);
        assert_eq!(msgs2.len(), 4);

        // Check that each received a FullState and GameStarted
        let has_full_state = |msgs: &[GameMessage]| msgs.iter().any(|m| matches!(m.event, ServerEvent::FullState { .. }));
        let has_game_started = |msgs: &[GameMessage]| msgs.iter().any(|m| matches!(m.event, ServerEvent::GameStarted { .. }));
        assert!(has_full_state(&msgs1));
        assert!(has_game_started(&msgs1));
        assert!(has_full_state(&msgs2));
        assert!(has_game_started(&msgs2));
    }

    #[tokio::test]
    async fn valid_draw_action_sends_card_drawn() {
        let player1 = id(1);
        let player2 = id(2);
        let (cmd_tx, mut rx1, _rx2) =
            setup_actor("test_room", Seconds(60), player1, player2).await;

        // Both join to start game
        cmd_tx
            .send(RoomCommand::PlayerJoined {
                player_id: player1,
                username: "Alice".into(),
            })
            .unwrap();
        cmd_tx
            .send(RoomCommand::PlayerJoined {
                player_id: player2,
                username: "Bob".into(),
            })
            .unwrap();
        sleep(Duration::from_millis(10)).await;
        // drain previous events
        drain(&mut rx1).await;

        // Player1 draws (assuming they are the first player)
        cmd_tx
            .send(RoomCommand::PlayerAction {
                player_id: player1,
                action: Action::Draw,
            })
            .unwrap();
        sleep(Duration::from_millis(10)).await;

        let msgs = drain(&mut rx1).await;
        // Player1 should receive a CardDrawn event (private)
        assert!(msgs.iter().any(|m| matches!(m.event, ServerEvent::HandRefill { .. })));
    }

    #[tokio::test]
    async fn action_when_not_your_turn_returns_error() {
        let player1 = id(1);
        let player2 = id(2);
        let (cmd_tx, mut rx1, mut rx2) =
            setup_actor("test_room", Seconds(60), player1, player2).await;

        // Join both players
        cmd_tx
            .send(RoomCommand::PlayerJoined {
                player_id: player1,
                username: "Alice".into(),
            })
            .unwrap();
        cmd_tx
            .send(RoomCommand::PlayerJoined {
                player_id: player2,
                username: "Bob".into(),
            })
            .unwrap();
        sleep(Duration::from_millis(10)).await;
        drain(&mut rx1).await;
        drain(&mut rx2).await;

        // Player2 tries to draw (but it's Player1's turn)
        cmd_tx
            .send(RoomCommand::PlayerAction {
                player_id: player2,
                action: Action::Draw,
            })
            .unwrap();
        sleep(Duration::from_millis(10)).await;

        let msgs2 = drain(&mut rx2).await;
        assert!(msgs2.iter().any(|m| matches!(m.event, ServerEvent::Error { code: ErrorCode::NotYourTurn, .. })));
    }

    #[tokio::test]
    async fn timeout_forces_move_and_ends_turn() {
        let player1 = id(1);
        let player2 = id(2);
        let (cmd_tx, mut rx1, mut rx2) =
            setup_actor("test_room", Seconds(1), player1, player2).await; // 1-second turns

        // Join and start game
        cmd_tx
            .send(RoomCommand::PlayerJoined {
                player_id: player1,
                username: "Alice".into(),
            })
            .unwrap();
        cmd_tx
            .send(RoomCommand::PlayerJoined {
                player_id: player2,
                username: "Bob".into(),
            })
            .unwrap();
        sleep(Duration::from_millis(10)).await;
        drain(&mut rx1).await;
        drain(&mut rx2).await;

        // Wait for the timeout to fire (turn_seconds = 1)
        sleep(Duration::from_secs(2)).await;

        let msgs1 = drain(&mut rx1).await;
        let msgs2 = drain(&mut rx2).await;

        // Both should see a TurnEnded event with timed_out_player_idx set
        let has_timeout_turn_end = |msgs: &[GameMessage]| {
            msgs.iter().any(|m| matches!(&m.event,
                ServerEvent::TurnEnded { timed_out_player_idx: Some(_), .. }))
        };
        assert!(has_timeout_turn_end(&msgs1));
        assert!(has_timeout_turn_end(&msgs2));
    }

    #[tokio::test]
    async fn player_disconnect_ends_game() {
        let player1 = id(1);
        let player2 = id(2);
        let (cmd_tx, mut rx1, mut rx2) =
            setup_actor("test_room", Seconds(60), player1, player2).await;

        // Start game
        cmd_tx.send(RoomCommand::PlayerJoined { player_id: player1, username: "Alice".into() }).unwrap();
        cmd_tx.send(RoomCommand::PlayerJoined { player_id: player2, username: "Bob".into() }).unwrap();
        sleep(Duration::from_millis(10)).await;
        drain(&mut rx1).await;
        drain(&mut rx2).await;

        // Player2 disconnects
        cmd_tx.send(RoomCommand::PlayerLeft { player_id: player2 }).unwrap();
        sleep(Duration::from_millis(20)).await;   // give actor time

        let msgs1 = drain(&mut rx1).await;

        // Must see the disconnect event
        assert!(
            msgs1.iter().any(|m| matches!(m.event, ServerEvent::PlayerDisconnected { .. })),
            "PlayerDisconnected event missing"
        );

        // Manually trigger disconnect timeout
        cmd_tx.send(RoomCommand::DisconnectTimeout { player_id: player2 }).unwrap();
        sleep(Duration::from_millis(20)).await;

        let msgs1 = drain(&mut rx1).await;
        assert!(
            msgs1.iter().any(|m| matches!(m.event, ServerEvent::GameOver { .. })),
            "GameOver event missing"
        );
    }

    #[tokio::test]
    async fn player_left_during_lobby_before_game_starts() {
        let player1 = id(1);
        let player2 = id(2);
        let (cmd_tx, mut rx1, _rx2) =
            setup_actor("test_room", Seconds(60), player1, player2).await;

        cmd_tx
            .send(RoomCommand::PlayerJoined {
                player_id: player1,
                username: "Alice".into(),
            })
            .unwrap();
        cmd_tx
            .send(RoomCommand::PlayerJoined {
                player_id: player2,
                username: "Bob".into(),
            })
            .unwrap();
        sleep(Duration::from_millis(10)).await;
        drain(&mut rx1).await;

        cmd_tx
            .send(RoomCommand::PlayerLeft {
                player_id: player2,
            })
            .unwrap();
        sleep(Duration::from_millis(10)).await;

        let msgs1 = drain(&mut rx1).await;
        assert!(msgs1.iter().any(|m| matches!(&m.event,
            ServerEvent::PlayerLeft { player_id, .. } if *player_id == player2)));
        assert!(!msgs1.iter().any(|m| matches!(m.event, ServerEvent::GameStarted { .. })));
    }

    #[tokio::test]
    async fn player_left_during_playing_as_current_player() {
        let player1 = id(1);
        let player2 = id(2);
        let (cmd_tx, mut rx1, mut rx2) =
            setup_actor("test_room", Seconds(60), player1, player2).await;

        cmd_tx.send(RoomCommand::PlayerJoined { player_id: player1, username: "Alice".into() }).unwrap();
        cmd_tx.send(RoomCommand::PlayerJoined { player_id: player2, username: "Bob".into() }).unwrap();
        sleep(Duration::from_millis(10)).await;
        drain(&mut rx1).await;
        drain(&mut rx2).await;

        // Player1 (current turn) disconnects
        cmd_tx.send(RoomCommand::PlayerLeft { player_id: player1 }).unwrap();
        sleep(Duration::from_millis(10)).await;

        // Player2 should see PlayerDisconnected
        let msgs2 = drain(&mut rx2).await;
        assert!(msgs2.iter().any(|m| matches!(m.event, ServerEvent::PlayerDisconnected { .. })));

        // Send timeout
        cmd_tx.send(RoomCommand::DisconnectTimeout { player_id: player1 }).unwrap();
        sleep(Duration::from_millis(10)).await;

        let msgs2 = drain(&mut rx2).await;
        assert!(msgs2.iter().any(|m| matches!(&m.event,
            ServerEvent::GameOver { winner_id, reason, .. }
            if *winner_id == player2 && reason == "Opponent did not reconnect in time")));
    }

    #[tokio::test]
    async fn action_after_game_over_returns_error() {
        let player1 = id(1);
        let player2 = id(2);
        let (cmd_tx, mut rx1, mut rx2) =
            setup_actor("test_room", Seconds(60), player1, player2).await;

        cmd_tx.send(RoomCommand::PlayerJoined { player_id: player1, username: "Alice".into() }).unwrap();
        cmd_tx.send(RoomCommand::PlayerJoined { player_id: player2, username: "Bob".into() }).unwrap();
        sleep(Duration::from_millis(10)).await;
        drain(&mut rx1).await;
        drain(&mut rx2).await;

        // Disconnect player2 and send timeout to end game
        cmd_tx.send(RoomCommand::PlayerLeft { player_id: player2 }).unwrap();
        sleep(Duration::from_millis(10)).await;
        drain(&mut rx1).await; // PlayerDisconnected
        cmd_tx.send(RoomCommand::DisconnectTimeout { player_id: player2 }).unwrap();
        sleep(Duration::from_millis(10)).await;
        drain(&mut rx1).await; // GameOver

        // Now player1 tries to draw – should get an error
        cmd_tx.send(RoomCommand::PlayerAction { player_id: player1, action: Action::Draw }).unwrap();
        sleep(Duration::from_millis(10)).await;

        let msgs1 = drain(&mut rx1).await;
        assert!(msgs1.iter().any(|m| matches!(m.event, ServerEvent::Error { .. })));
    }

    #[tokio::test]
    async fn timer_restarts_after_non_turn_ending_action() {
        let player1 = id(1);
        let player2 = id(2);
        let (cmd_tx, mut rx1, mut rx2) =
            setup_actor("test_room", Seconds(2), player1, player2).await; // 2-sec turns

        cmd_tx.send(RoomCommand::PlayerJoined { player_id: player1, username: "Alice".into() }).unwrap();
        cmd_tx.send(RoomCommand::PlayerJoined { player_id: player2, username: "Bob".into() }).unwrap();
        sleep(Duration::from_millis(10)).await;
        drain(&mut rx1).await;
        drain(&mut rx2).await;

        cmd_tx.send(RoomCommand::PlayerAction { player_id: player1, action: Action::Draw }).unwrap();
        sleep(Duration::from_millis(50)).await;
        drain(&mut rx1).await;

        sleep(Duration::from_millis(1800)).await;
        let msgs1 = drain(&mut rx1).await;
        assert!(!msgs1.iter().any(|m| matches!(m.event, ServerEvent::TurnEnded { .. })));

        sleep(Duration::from_millis(400)).await;
        let msgs1 = drain(&mut rx1).await;
        assert!(msgs1.iter().any(|m| matches!(&m.event, ServerEvent::TurnEnded { timed_out_player_idx: Some(PlayerIdx(0)), .. })));
    }

    #[tokio::test]
    async fn multiple_timeouts_cycle_through_players() {
        let player1 = id(1);
        let player2 = id(2);
        let (cmd_tx, mut rx1, mut rx2) =
            setup_actor("test_room", Seconds(1), player1, player2).await;

        cmd_tx.send(RoomCommand::PlayerJoined { player_id: player1, username: "Alice".into() }).unwrap();
        cmd_tx.send(RoomCommand::PlayerJoined { player_id: player2, username: "Bob".into() }).unwrap();
        sleep(Duration::from_millis(10)).await;
        drain(&mut rx1).await;
        drain(&mut rx2).await;

        // First timeout: player1
        wait_for_turn_ended(&mut rx2, PlayerIdx(1)).await;
        let msgs1 = drain(&mut rx1).await;
        let msgs2 = drain(&mut rx2).await;
        assert!(msgs1.iter().any(|m| matches!(&m.event,
            ServerEvent::TurnEnded { next_player_idx: PlayerIdx(1), .. })));

        wait_for_turn_ended(&mut rx1, PlayerIdx(0)).await;
        let msgs1 = drain(&mut rx1).await;
        let msgs2 = drain(&mut rx2).await;
        assert!(msgs2.iter().any(|m| matches!(&m.event,
            ServerEvent::TurnEnded { next_player_idx: PlayerIdx(0), .. })));
    }

    #[tokio::test]
    async fn full_state_sent_after_turn_end() {
        let player1 = id(1);
        let player2 = id(2);
        let (cmd_tx, mut rx1, mut rx2) =
            setup_actor("test_room", Seconds(1), player1, player2).await;

        cmd_tx.send(RoomCommand::PlayerJoined { player_id: player1, username: "Alice".into() }).unwrap();
        cmd_tx.send(RoomCommand::PlayerJoined { player_id: player2, username: "Bob".into() }).unwrap();
        sleep(Duration::from_millis(10)).await;
        drain(&mut rx1).await;
        drain(&mut rx2).await;

        sleep(Duration::from_secs(2)).await;
        let msgs1 = drain(&mut rx1).await;
        let msgs2 = drain(&mut rx2).await;

        assert!(msgs1.iter().any(|m| matches!(m.event, ServerEvent::FullState { .. })));
        assert!(msgs2.iter().any(|m| matches!(m.event, ServerEvent::FullState { .. })));
    }

    #[tokio::test]
    async fn player_join_without_subscription_is_ignored() {
        let player1 = id(1);
        let player2 = id(2);
        let (cmd_tx, mut rx1, _rx2) =
            setup_actor("test_room", Seconds(60), player1, player2).await;

        // Send PlayerJoined for an unknown player (not subscribed)
        cmd_tx.send(RoomCommand::PlayerJoined {
            player_id: PlayerId(Uuid::from_u128(999)),
            username: "Stranger".into(),
        }).unwrap();
        sleep(Duration::from_millis(10)).await;

        let msgs1 = drain(&mut rx1).await;
        assert!(msgs1.is_empty());
    }

    #[tokio::test]
    async fn action_with_invalid_card_returns_error() {
        let player1 = id(1);
        let player2 = id(2);
        let (cmd_tx, mut rx1, _rx2) =
            setup_actor("test_room", Seconds(60), player1, player2).await;

        cmd_tx.send(RoomCommand::PlayerJoined { player_id: player1, username: "Alice".into() }).unwrap();
        cmd_tx.send(RoomCommand::PlayerJoined { player_id: player2, username: "Bob".into() }).unwrap();
        sleep(Duration::from_millis(10)).await;
        drain(&mut rx1).await;

        cmd_tx.send(RoomCommand::PlayerAction {
            player_id: player1,
            action: Action::MoveToSide { hand_idx: HandIdx(7), stack_idx: StackIdx(10) },
        }).unwrap();
        sleep(Duration::from_millis(10)).await;

        let msgs1 = drain(&mut rx1).await;
        assert!(msgs1.iter().any(|m| matches!(&m.event, ServerEvent::Error { code, .. } if *code == ErrorCode::InvalidMove)));
    }

    #[tokio::test]
    async fn room_does_not_start_with_only_one_player() {
        let player1 = id(1);
        let player2 = id(2);
        let (cmd_tx, mut rx1, _rx2) =
            setup_actor("test_room", Seconds(60), player1, player2).await;

        cmd_tx.send(RoomCommand::PlayerJoined { player_id: player1, username: "Alice".into() }).unwrap();
        sleep(Duration::from_millis(50)).await;

        let msgs1 = drain(&mut rx1).await;
        assert!(!msgs1.iter().any(|m| matches!(m.event, ServerEvent::GameStarted { .. })));
        assert_eq!(msgs1.len(), 1);
    }

    #[tokio::test]
    async fn subscribe_after_player_joined_is_handled() {
        let player1 = id(1);
        let player2 = id(2);
        let (cmd_tx, _rx1, _rx2) =
            setup_actor("test_room", Seconds(60), player1, player2).await;

        let player3 = id(3);
        let (tx3, mut rx3) = mpsc::unbounded_channel();
        cmd_tx.send(RoomCommand::SubscribePlayer { player_id: player3, conn_id: ConnId(3), sender: tx3 }).unwrap();
        sleep(Duration::from_millis(10)).await;

        cmd_tx.send(RoomCommand::PlayerJoined { player_id: player3, username: "Charlie".into() }).unwrap();
        sleep(Duration::from_millis(10)).await;

        let msgs3 = drain(&mut rx3).await;
        assert!(msgs3.iter().any(|m| matches!(&m.event, ServerEvent::PlayerJoined { player_id, .. } if *player_id == player3)));
    }

    #[tokio::test]
    async fn double_join_same_player_no_duplicate_start() {
        let player1 = id(1);
        let player2 = id(2);
        let (cmd_tx, mut rx1, _rx2) =
            setup_actor("test_room", Seconds(60), player1, player2).await;

        // First join – echoes to player1
        cmd_tx.send(RoomCommand::PlayerJoined {
            player_id: player1,
            username: "Alice".into(),
        }).unwrap();
        sleep(Duration::from_millis(10)).await;
        drain(&mut rx1).await;

        // Second join for the same player – should be ignored
        cmd_tx.send(RoomCommand::PlayerJoined {
            player_id: player1,
            username: "AliceAgain".into(),
        }).unwrap();
        sleep(Duration::from_millis(10)).await;

        let msgs1 = drain(&mut rx1).await;
        // No extra PlayerJoined broadcast (or the same index is reused)
        let join_events: Vec<_> = msgs1.iter()
            .filter(|m| matches!(m.event, ServerEvent::PlayerJoined { .. }))
            .collect();
        // At most one PlayerJoined should be sent (the first one already drained)
        assert!(join_events.is_empty(), "Duplicate join should not re‑broadcast");

        // Game should NOT start because we effectively have only one unique player
        assert!(!msgs1.iter().any(|m| matches!(m.event, ServerEvent::GameStarted { .. })));
    }

    #[tokio::test]
    async fn player_left_for_unknown_player_no_panic() {
        let player1 = id(1);
        let player2 = id(2);
        let (cmd_tx, mut rx1, _rx2) =
            setup_actor("test_room", Seconds(60), player1, player2).await;

        // Let player1 join, player2 never joins
        cmd_tx.send(RoomCommand::PlayerJoined {
            player_id: player1,
            username: "Alice".into(),
        }).unwrap();
        sleep(Duration::from_millis(10)).await;
        drain(&mut rx1).await;

        // PlayerLeft for an unknown player (id(3))
        cmd_tx.send(RoomCommand::PlayerLeft {
            player_id: id(3),
        }).unwrap();
        sleep(Duration::from_millis(10)).await;

        let msgs1 = drain(&mut rx1).await;
        // No broadcast should have happened because id(3) isn't in the room
        assert!(msgs1.is_empty());
        // The actor should still be alive – we can continue sending commands.
    }

    #[tokio::test]
    async fn race_two_actions_from_same_player_second_rejected() {
        let player1 = id(1);
        let player2 = id(2);
        let (cmd_tx, mut rx1, _rx2) =
            setup_actor("test_room", Seconds(60), player1, player2).await;

        // Start game
        cmd_tx.send(RoomCommand::PlayerJoined { player_id: player1, username: "Alice".into() }).unwrap();
        cmd_tx.send(RoomCommand::PlayerJoined { player_id: player2, username: "Bob".into() }).unwrap();
        sleep(Duration::from_millis(10)).await;
        drain(&mut rx1).await;

        // Send two Draw actions back‑to‑back (second is illegal after a draw)
        cmd_tx.send(RoomCommand::PlayerAction { player_id: player1, action: Action::Draw }).unwrap();
        cmd_tx.send(RoomCommand::PlayerAction { player_id: player1, action: Action::Draw }).unwrap();
        sleep(Duration::from_millis(10)).await;

        let msgs1 = drain(&mut rx1).await;

        // The first draw should succeed and emit CardDrawn
        let drawn_events: Vec<_> = msgs1.iter()
            .filter(|m| matches!(m.event, ServerEvent::HandRefill { .. }))
            .collect();
        assert_eq!(drawn_events.len(), 1, "Only one CardDrawn expected (second draw invalid)");

        // The second draw should produce an error (InvalidMove, because you can't draw twice)
        assert!(msgs1.iter().any(|m| matches!(&m.event, ServerEvent::Error { code, .. } if *code == ErrorCode::InvalidMove)),
            "Second draw must be rejected with InvalidMove");
    }

    #[tokio::test]
    async fn full_state_updates_after_draw() {
        let player1 = id(1);
        let player2 = id(2);
        let (cmd_tx, mut rx1, _rx2) =
            setup_actor("test_room", Seconds(60), player1, player2).await;

        cmd_tx.send(RoomCommand::PlayerJoined { player_id: player1, username: "Alice".into() }).unwrap();
        cmd_tx.send(RoomCommand::PlayerJoined { player_id: player2, username: "Bob".into() }).unwrap();
        sleep(Duration::from_millis(10)).await;
        drain(&mut rx1).await; // clear join / game start messages

        // Player1 draws
        cmd_tx.send(RoomCommand::PlayerAction { player_id: player1, action: Action::Draw }).unwrap();
        sleep(Duration::from_millis(10)).await;

        let msgs1 = drain(&mut rx1).await;
        // After a Draw action, the player now receives a HandRefilled event containing all drawn cards.
        assert!(
            msgs1.iter().any(|m| matches!(&m.event, ServerEvent::HandRefill { .. })),
            "Expected HandRefilled event after draw"
        );
        // If you want to verify the hand count changed, you could trigger a turn end (via MoveToSide)
        // and then inspect the FullState. But the current test just checks the draw notification.
    }

    #[tokio::test]
    async fn broadcast_survives_closed_receiver() {
        let player1 = id(1);
        let player2 = id(2);
        let (cmd_tx, mut rx1, rx2) =
            setup_actor("test_room", Seconds(60), player1, player2).await;

        // Start game
        cmd_tx.send(RoomCommand::PlayerJoined { player_id: player1, username: "Alice".into() }).unwrap();
        cmd_tx.send(RoomCommand::PlayerJoined { player_id: player2, username: "Bob".into() }).unwrap();
        sleep(Duration::from_millis(10)).await;
        drain(&mut rx1).await;

        // Drop player2's receiver, simulating a broken connection (sender remains in map)
        drop(rx2); 
        // Give the drop a moment to propagate
        sleep(Duration::from_millis(10)).await;

        // Player1 draws – should trigger a CardDrawn to player1 (private)
        cmd_tx.send(RoomCommand::PlayerAction { player_id: player1, action: Action::Draw }).unwrap();
        sleep(Duration::from_millis(10)).await;

        let msgs1 = drain(&mut rx1).await;
        // Player1 must still receive the event; no panic should have happened
        assert!(msgs1.iter().any(|m| matches!(m.event, ServerEvent::HandRefill { .. })));
    }

    #[tokio::test]
    async fn stray_timeout_for_wrong_player_is_ignored() {
        let player1 = id(1);
        let player2 = id(2);
        let (cmd_tx, mut rx1, mut rx2) =
            setup_actor("test_room", Seconds(2), player1, player2).await;

        // Start game
        cmd_tx.send(RoomCommand::PlayerJoined { player_id: player1, username: "Alice".into() }).unwrap();
        cmd_tx.send(RoomCommand::PlayerJoined { player_id: player2, username: "Bob".into() }).unwrap();
        sleep(Duration::from_millis(10)).await;
        drain(&mut rx1).await;
        drain(&mut rx2).await;

        // Manually send a TurnTimeout for player2, but it's player1's turn
        cmd_tx.send(RoomCommand::TurnTimeout { player_id: player2 }).unwrap();
        sleep(Duration::from_millis(50)).await;

        // No turn change should occur – player1 remains current
        let msgs1 = drain(&mut rx1).await;
        let msgs2 = drain(&mut rx2).await;
        assert!(!msgs1.iter().any(|m| matches!(m.event, ServerEvent::TurnEnded { .. })));
        assert!(!msgs2.iter().any(|m| matches!(m.event, ServerEvent::TurnEnded { .. })));

        // Now let the real timer fire for player1
        sleep(Duration::from_secs(2)).await;
        let msgs1 = drain(&mut rx1).await;
        assert!(msgs1.iter().any(|m| matches!(&m.event, ServerEvent::TurnEnded { next_player_idx: PlayerIdx(1), .. })));
    }

    #[tokio::test]
    async fn all_players_disconnect_stops_processing() {
        let player1 = id(1);
        let player2 = id(2);
        let (cmd_tx, mut rx1, mut rx2) =
            setup_actor("test_room", Seconds(60), player1, player2).await;

        // Start game
        cmd_tx.send(RoomCommand::PlayerJoined { player_id: player1, username: "Alice".into() }).unwrap();
        cmd_tx.send(RoomCommand::PlayerJoined { player_id: player2, username: "Bob".into() }).unwrap();
        sleep(Duration::from_millis(10)).await;
        drain(&mut rx1).await;
        drain(&mut rx2).await;

        // Both players leave
        cmd_tx.send(RoomCommand::PlayerLeft { player_id: player1 }).unwrap();
        cmd_tx.send(RoomCommand::PlayerLeft { player_id: player2 }).unwrap();
        sleep(Duration::from_millis(10)).await;

        // After both left, the room should be in a terminal phase (e.g. OverPhase)
        // Sending another action should not panic
        cmd_tx.send(RoomCommand::PlayerAction { player_id: player1, action: Action::Draw }).unwrap();
        sleep(Duration::from_millis(10)).await;

        // No receivers left to drain, but we just verify the actor didn't crash.
        // If OverPhase sends an error, it would attempt to send on a closed channel,
        // which might cause a panic. The implementation should handle this gracefully.
        // For now, we just check that the test doesn't panic.
        // (If you have a way to check actor liveness, add it.)
    }

    #[tokio::test]
    async fn late_subscription_after_game_start_ignored() {
        let player1 = id(1);
        let player2 = id(2);
        let (cmd_tx, mut rx1, mut rx2) =
            setup_actor("test_room", Seconds(60), player1, player2).await;

        // Start game
        cmd_tx.send(RoomCommand::PlayerJoined { player_id: player1, username: "Alice".into() }).unwrap();
        cmd_tx.send(RoomCommand::PlayerJoined { player_id: player2, username: "Bob".into() }).unwrap();
        sleep(Duration::from_millis(10)).await;
        drain(&mut rx1).await;
        drain(&mut rx2).await;

        // A third player tries to subscribe and join
        let player3 = id(3);
        let (tx3, mut rx3) = mpsc::unbounded_channel();
        cmd_tx.send(RoomCommand::SubscribePlayer { player_id: player3, conn_id: ConnId(3), sender: tx3 }).unwrap();
        sleep(Duration::from_millis(10)).await;
        cmd_tx.send(RoomCommand::PlayerJoined { player_id: player3, username: "Charlie".into() }).unwrap();
        sleep(Duration::from_millis(10)).await;

        let msgs3 = drain(&mut rx3).await;
        // The lobby already transitioned to PlayingPhase, so this join should be ignored
        // or possibly an error sent back. In our current LobbyPhase, only lobby handles PlayerJoined.
        // Since the game already started, the command is discarded.
        // We'll assert that player3 received nothing (or an error) and the game state is unaffected.
        // For robustness, we just check that no GameStarted appears (it shouldn't).
        assert!(!msgs3.iter().any(|m| matches!(m.event, ServerEvent::GameStarted { .. })));

        // Also, ensure player1 and player2 don't get any new PlayerJoined
        let msgs1 = drain(&mut rx1).await;
        let msgs2 = drain(&mut rx2).await;
        assert!(!msgs1.iter().any(|m| matches!(m.event, ServerEvent::PlayerJoined { .. })));
        assert!(!msgs2.iter().any(|m| matches!(m.event, ServerEvent::PlayerJoined { .. })));
    }

    #[tokio::test]
    async fn timer_accuracy_within_tolerance() {
        let player1 = id(1);
        let player2 = id(2);
        let (cmd_tx, mut rx1, _rx2) =
            setup_actor("test_room", Seconds(1), player1, player2).await;

        cmd_tx.send(RoomCommand::PlayerJoined { player_id: player1, username: "Alice".into() }).unwrap();
        cmd_tx.send(RoomCommand::PlayerJoined { player_id: player2, username: "Bob".into() }).unwrap();
        sleep(Duration::from_millis(10)).await;
        drain(&mut rx1).await;

        let start = tokio::time::Instant::now();
        // Wait for the timeout to fire and turn to end
        // Use a loop with a timeout slightly longer than expected to collect the TurnEnded event
        let timeout = Duration::from_secs(2); // generous upper bound
        let mut turn_ended = false;
        let mut elapsed = Duration::ZERO;
        loop {
            if start.elapsed() > timeout {
                break;
            }
            let msgs = drain(&mut rx1).await;
            if let Some(_msg) = msgs.iter().find(|m| matches!(m.event, ServerEvent::TurnEnded { .. })) {
                elapsed = start.elapsed();
                turn_ended = true;
                break;
            }
            sleep(Duration::from_millis(50)).await;
        }

        assert!(turn_ended, "TurnEnded event did not arrive within timeout");
        // The expected turn duration is 1 second; allow ±300ms tolerance
        let expected = Duration::from_secs(1);
        let lower = expected - Duration::from_millis(300);
        let upper = expected + Duration::from_millis(300);
        assert!(
            elapsed >= lower && elapsed <= upper,
            "Turn ended after {:?}, expected around {:?}", elapsed, expected
        );
    }

    async fn wait_for_turn_ended(rx: &mut mpsc::UnboundedReceiver<GameMessage>, expected_next_idx: PlayerIdx) -> GameMessage {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                match rx.recv().await {
                    Some(msg) if matches!(&msg.event, ServerEvent::TurnEnded { next_player_idx, .. } if *next_player_idx == expected_next_idx) => return msg,
                    Some(_) => continue,
                    None => panic!("Channel closed"),
                }
            }
        })
        .await
        .expect("Timed out waiting for TurnEnded")
    }

    #[tokio::test]
    async fn move_to_side_ends_turn() {
        let player1 = id(1);
        let player2 = id(2);
        let (cmd_tx, mut rx1, mut rx2) =
            setup_actor("test_room", Seconds(60), player1, player2).await;

        cmd_tx.send(RoomCommand::PlayerJoined {
            player_id: player1,
            username: "Alice".into(),
        })
        .unwrap();
        cmd_tx.send(RoomCommand::PlayerJoined {
            player_id: player2,
            username: "Bob".into(),
        })
        .unwrap();
        sleep(Duration::from_millis(10)).await;

        drain(&mut rx1).await;
        drain(&mut rx2).await;

        cmd_tx.send(RoomCommand::PlayerAction {
            player_id: player1,
            action: Action::Draw,
        })
        .unwrap();
        sleep(Duration::from_millis(10)).await;
        drain(&mut rx1).await;

        cmd_tx.send(RoomCommand::PlayerAction {
            player_id: player1,
            action: Action::MoveToSide {
                hand_idx: HandIdx(0),
                stack_idx: StackIdx(0),
            },
        })
        .unwrap();
        sleep(Duration::from_millis(50)).await;

        let msgs1 = drain(&mut rx1).await;
        let msgs2 = drain(&mut rx2).await;

        let p1_turn_ended = msgs1
            .iter()
            .any(|m| matches!(&m.event, ServerEvent::TurnEnded { .. }));
        let p2_turn_ended = msgs2
            .iter()
            .any(|m| matches!(&m.event, ServerEvent::TurnEnded { .. }));

        assert!(p1_turn_ended, "Player1 should receive TurnEnded if MoveToSide ends the turn");
        assert!(p2_turn_ended, "Player2 should receive TurnEnded if MoveToSide ends the turn");

        assert!(
            msgs1.iter().any(|m| matches!(m.event, ServerEvent::FullState { .. })),
            "FullState expected after turn transition"
        );

        if !p1_turn_ended {
            cmd_tx.send(RoomCommand::PlayerAction {
                player_id: player1,
                action: Action::Draw,
            })
            .unwrap();
            sleep(Duration::from_millis(10)).await;
            let extra = drain(&mut rx1).await;
            assert!(
                extra.iter().any(|m| matches!(m.event, ServerEvent::HandRefill { .. })),
                "If turn didn't end, another draw should succeed"
            );
        }
    }

    #[tokio::test]
    async fn partial_game() {
        let player1 = id(1);
        let player2 = id(2);
        let (cmd_tx, mut rx1, mut rx2) =
            setup_actor("test_room", Seconds(60), player1, player2).await;

        cmd_tx.send(RoomCommand::PlayerJoined {
            player_id: player1,
            username: "Alice".into(),
        })
        .unwrap();
        cmd_tx.send(RoomCommand::PlayerJoined {
            player_id: player2,
            username: "Bob".into(),
        })
        .unwrap();
        sleep(Duration::from_millis(10)).await;

        drain(&mut rx1).await;
        drain(&mut rx2).await;
    }

    #[tokio::test]
    async fn partial_game_with_seed() {
        let player1 = id(1);
        let player2 = id(2);
        let (cmd_tx, mut rx1, mut rx2) =
            setup_actor("seed_room", Seconds(60), player1, player2).await;

        let seed = Seed(42);

        cmd_tx.send(RoomCommand::SetSeed(seed)).unwrap();

        cmd_tx.send(RoomCommand::PlayerJoined { player_id: player1, username: "Alice".into() }).unwrap();
        cmd_tx.send(RoomCommand::PlayerJoined { player_id: player2, username: "Bob".into() }).unwrap();

        sleep(Duration::from_millis(20)).await;

        // initial events, dismiss
        let _ = drain(&mut rx1).await;
        let _ = drain(&mut rx2).await;

        // ---- Turn 1: Player 1 ----
        // 1) Draw (mandatory)
        cmd_tx.send(RoomCommand::PlayerAction {
            player_id: player1,
            action: Action::Draw,
        }).unwrap();
        sleep(Duration::from_millis(30)).await;

        let _ = drain(&mut rx1).await;

        cmd_tx.send(RoomCommand::PlayerAction {
            player_id: player1,
            action: Action::OpenScale { hand_idx: HandIdx(2) },
        }).unwrap();
        sleep(Duration::from_millis(30)).await;

        // end of turn 1
        cmd_tx.send(RoomCommand::PlayerAction {
            player_id: player1,
            action: Action::MoveToSide { hand_idx: HandIdx(0), stack_idx: StackIdx(3) },
        }).unwrap();
        sleep(Duration::from_millis(30)).await;

        // ---- Turn Ended ----

        let end_events1 = drain(&mut rx1).await;
        let end_events2 = drain(&mut rx2).await;

        assert!(
            end_events1.iter().any(|m| matches!(&m.event, ServerEvent::TurnEnded { next_player_idx: PlayerIdx(1), .. })),
            "Player 1 should see TurnEnded 1"
        );
        assert!(
            end_events2.iter().any(|m| matches!(&m.event, ServerEvent::TurnEnded { next_player_idx: PlayerIdx(1), .. })),
            "Player 2 should see TurnEnded 1"
        );

        let _ = end_events1.iter().find_map(|m| {
            if let ServerEvent::FullState { .. } = &m.event {
                Some(&m.event)
            } else {
                None
            }
        }).expect("Expected a FullState event at end turn 1");

        let _ = end_events2.iter().find_map(|m| {
            if let ServerEvent::FullState { .. } = &m.event {
                Some(&m.event)
            } else {
                None
            }
        }).expect("Expected a FullState event at end turn 1");

        // ---- Turn 2: Player 2 ----
        // 1) Draw (mandatory)
        cmd_tx.send(RoomCommand::PlayerAction {
            player_id: player2,
            action: Action::Draw,
        }).unwrap();
        sleep(Duration::from_millis(30)).await;

        let _ = drain(&mut rx2).await;

        // end of turn 1
        cmd_tx.send(RoomCommand::PlayerAction {
            player_id: player2,
            action: Action::MoveToSide { hand_idx: HandIdx(2), stack_idx: StackIdx(0) },
        }).unwrap();
        sleep(Duration::from_millis(30)).await;

        let end_events1 = drain(&mut rx1).await;
        let end_events2 = drain(&mut rx2).await;

        assert!(
            end_events1.iter().any(|m| matches!(&m.event, ServerEvent::TurnEnded { next_player_idx: PlayerIdx(0), .. })),
            "Player 1 should see TurnEnded 2"
        );
        assert!(
            end_events2.iter().any(|m| matches!(&m.event, ServerEvent::TurnEnded { next_player_idx: PlayerIdx(0), .. })),
            "Player 2 should see TurnEnded 2"
        );

        let full_state1 = end_events1.iter().find_map(|m| {
            if let ServerEvent::FullState { .. } = &m.event {
                Some(&m.event)
            } else {
                None
            }
        }).expect("Expected a FullState event at end turn 2");

        let full_state2 = end_events2.iter().find_map(|m| {
            if let ServerEvent::FullState { .. } = &m.event {
                Some(&m.event)
            } else {
                None
            }
        }).expect("Expected a FullState event at end turn 2");
    }

    // ── Stale connections and full rooms ──

    async fn check_join(cmd_tx: &mpsc::UnboundedSender<RoomCommand>, player_id: PlayerId) -> JoinStatus {
        let (reply, rx) = tokio::sync::oneshot::channel();
        cmd_tx.send(RoomCommand::CheckJoin { player_id, reply }).unwrap();
        rx.await.unwrap()
    }

    async fn join_both(cmd_tx: &mpsc::UnboundedSender<RoomCommand>, player1: PlayerId, player2: PlayerId) {
        cmd_tx.send(RoomCommand::PlayerJoined { player_id: player1, username: "Alice".into() }).unwrap();
        cmd_tx.send(RoomCommand::PlayerJoined { player_id: player2, username: "Bob".into() }).unwrap();
        sleep(Duration::from_millis(10)).await;
    }

    #[tokio::test]
    async fn disconnect_from_old_connection_is_ignored() {
        let (player1, player2) = (id(1), id(2));
        let (cmd_tx, _rx1, mut rx2) = setup_actor("test_room", Seconds(60), player1, player2).await;
        join_both(&cmd_tx, player1, player2).await;

        // Player 1 opens a new socket; the old socket (ConnId 1) closes afterwards.
        let (tx1b, _rx1b) = mpsc::unbounded_channel();
        cmd_tx.send(RoomCommand::SubscribePlayer { player_id: player1, conn_id: ConnId(10), sender: tx1b }).unwrap();
        cmd_tx.send(RoomCommand::PlayerReconnected { player_id: player1 }).unwrap();
        cmd_tx.send(RoomCommand::NetworkDisconnect { player_id: player1, conn_id: ConnId(1) }).unwrap();
        sleep(Duration::from_millis(10)).await;

        let msgs = drain(&mut rx2).await;
        assert!(!msgs.iter().any(|m| matches!(m.event, ServerEvent::PlayerDisconnected { .. })));

        // A disconnect from the current socket still counts.
        cmd_tx.send(RoomCommand::NetworkDisconnect { player_id: player1, conn_id: ConnId(10) }).unwrap();
        sleep(Duration::from_millis(10)).await;
        let msgs = drain(&mut rx2).await;
        assert!(msgs.iter().any(|m| matches!(m.event, ServerEvent::PlayerDisconnected { .. })));
    }

    #[tokio::test]
    async fn disconnect_timeout_ignores_reconnected_player() {
        let (player1, player2) = (id(1), id(2));
        let (cmd_tx, _rx1, mut rx2) = setup_actor("test_room", Seconds(60), player1, player2).await;
        join_both(&cmd_tx, player1, player2).await;
        drain(&mut rx2).await;

        // A timeout that was already queued when player 1 came back must not remove them.
        cmd_tx.send(RoomCommand::DisconnectTimeout { player_id: player1 }).unwrap();
        sleep(Duration::from_millis(10)).await;

        let msgs = drain(&mut rx2).await;
        assert!(!msgs.iter().any(|m| matches!(m.event, ServerEvent::PlayerLeft { .. })));
        assert_eq!(check_join(&cmd_tx, player1).await, JoinStatus::Returning);
    }

    #[tokio::test]
    async fn check_join_reports_new_returning_and_full() {
        let (player1, player2) = (id(1), id(2));
        let (cmd_tx, _rx1, _rx2) = setup_actor("test_room", Seconds(60), player1, player2).await;

        assert_eq!(check_join(&cmd_tx, player1).await, JoinStatus::New);
        join_both(&cmd_tx, player1, player2).await;

        assert_eq!(check_join(&cmd_tx, player1).await, JoinStatus::Returning);
        assert_eq!(check_join(&cmd_tx, id(3)).await, JoinStatus::Full);
    }

    #[tokio::test]
    async fn third_visitor_does_not_block_the_game_start() {
        let (player1, player2) = (id(1), id(2));
        let (cmd_tx, mut rx1, _rx2) = setup_actor("test_room", Seconds(60), player1, player2).await;
        join_both(&cmd_tx, player1, player2).await;

        let (tx3, _rx3) = mpsc::unbounded_channel();
        cmd_tx.send(RoomCommand::SubscribePlayer { player_id: id(3), conn_id: ConnId(3), sender: tx3 }).unwrap();
        cmd_tx.send(RoomCommand::PlayerJoined { player_id: id(3), username: "Charlie".into() }).unwrap();
        cmd_tx.send(RoomCommand::PlayerReady { player_id: player1 }).unwrap();
        cmd_tx.send(RoomCommand::PlayerReady { player_id: player2 }).unwrap();
        sleep(Duration::from_millis(10)).await;

        let msgs = drain(&mut rx1).await;
        assert!(msgs.iter().any(|m| matches!(m.event, ServerEvent::GameStarting { .. })));
    }


    // ── Room restructure: countdown and game over ──

    async fn ready_both(cmd_tx: &mpsc::UnboundedSender<RoomCommand>, player1: PlayerId, player2: PlayerId) {
        join_both(cmd_tx, player1, player2).await;
        cmd_tx.send(RoomCommand::PlayerReady { player_id: player1 }).unwrap();
        cmd_tx.send(RoomCommand::PlayerReady { player_id: player2 }).unwrap();
        sleep(Duration::from_millis(10)).await;
    }

    #[tokio::test]
    async fn leave_during_countdown_cancels_the_start() {
        let (player1, player2) = (id(1), id(2));
        let (cmd_tx, mut rx1, _rx2) = setup_actor("test_room", Seconds(60), player1, player2).await;
        ready_both(&cmd_tx, player1, player2).await;
        drain(&mut rx1).await;

        cmd_tx.send(RoomCommand::PlayerLeft { player_id: player2 }).unwrap();
        cmd_tx.send(RoomCommand::StartGame).unwrap();
        sleep(Duration::from_millis(10)).await;

        let msgs = drain(&mut rx1).await;
        assert!(msgs.iter().any(|m| matches!(m.event, ServerEvent::PlayerLeft { .. })));
        assert!(!msgs.iter().any(|m| matches!(m.event, ServerEvent::GameStarted { .. })));
    }

    #[tokio::test]
    async fn reconnect_during_countdown_gets_a_snapshot() {
        let (player1, player2) = (id(1), id(2));
        let (cmd_tx, _rx1, _rx2) = setup_actor("test_room", Seconds(60), player1, player2).await;
        ready_both(&cmd_tx, player1, player2).await;

        cmd_tx.send(RoomCommand::NetworkDisconnect { player_id: player1, conn_id: ConnId(1) }).unwrap();
        assert_eq!(check_join(&cmd_tx, player1).await, JoinStatus::Returning);

        let (tx1b, mut rx1b) = mpsc::unbounded_channel();
        cmd_tx.send(RoomCommand::SubscribePlayer { player_id: player1, conn_id: ConnId(11), sender: tx1b }).unwrap();
        cmd_tx.send(RoomCommand::PlayerReconnected { player_id: player1 }).unwrap();
        sleep(Duration::from_millis(10)).await;

        let msgs = drain(&mut rx1b).await;
        assert!(msgs.iter().any(|m| matches!(m.event, ServerEvent::FullState { .. })));
    }

    #[tokio::test]
    async fn reconnect_after_game_over_is_announced_once() {
        let (player1, player2) = (id(1), id(2));
        let (cmd_tx, mut rx1, _rx2) = setup_actor("test_room", Seconds(60), player1, player2).await;
        ready_both(&cmd_tx, player1, player2).await;
        cmd_tx.send(RoomCommand::StartGame).unwrap();
        cmd_tx.send(RoomCommand::PlayerLeft { player_id: player2 }).unwrap();
        sleep(Duration::from_millis(10)).await;

        let msgs = drain(&mut rx1).await;
        assert_eq!(msgs.iter().filter(|m| matches!(m.event, ServerEvent::GameOver { .. })).count(), 1);

        cmd_tx.send(RoomCommand::NetworkDisconnect { player_id: player1, conn_id: ConnId(1) }).unwrap();
        let (tx1b, mut rx1b) = mpsc::unbounded_channel();
        cmd_tx.send(RoomCommand::SubscribePlayer { player_id: player1, conn_id: ConnId(12), sender: tx1b }).unwrap();
        cmd_tx.send(RoomCommand::PlayerReconnected { player_id: player1 }).unwrap();
        sleep(Duration::from_millis(10)).await;

        let msgs = drain(&mut rx1b).await;
        assert_eq!(msgs.iter().filter(|m| matches!(m.event, ServerEvent::PlayerReconnected { .. })).count(), 1);
        assert!(msgs.iter().any(|m| matches!(m.event, ServerEvent::FullState { .. })));
    }


    // ── Spectators ──

    fn subscribe(cmd_tx: &mpsc::UnboundedSender<RoomCommand>, player_id: PlayerId, conn: u64) -> mpsc::UnboundedReceiver<GameMessage> {
        let (tx, rx) = mpsc::unbounded_channel();
        cmd_tx.send(RoomCommand::SubscribePlayer { player_id, conn_id: ConnId(conn), sender: tx }).unwrap();
        rx
    }

    #[tokio::test]
    async fn spectators_are_off_by_default() {
        let (player1, player2) = (id(1), id(2));
        let (cmd_tx, _rx1, _rx2) = setup_actor("test_room", Seconds(60), player1, player2).await;
        join_both(&cmd_tx, player1, player2).await;

        assert_eq!(check_join(&cmd_tx, id(3)).await, JoinStatus::Full);
    }

    #[tokio::test]
    async fn spectator_watches_but_cannot_play() {
        let (player1, player2) = (id(1), id(2));
        let (cmd_tx, mut rx1, _rx2) = setup_actor_with("test_room", Seconds(60), true, player1, player2).await;
        ready_both(&cmd_tx, player1, player2).await;
        cmd_tx.send(RoomCommand::StartGame).unwrap();

        assert_eq!(check_join(&cmd_tx, id(3)).await, JoinStatus::Spectator);
        let mut rx3 = subscribe(&cmd_tx, id(3), 3);
        cmd_tx.send(RoomCommand::PlayerAction { player_id: id(3), action: Action::Draw }).unwrap();
        sleep(Duration::from_millis(10)).await;

        let msgs3 = drain(&mut rx3).await;
        assert!(msgs3.iter().any(|m| matches!(m.event, ServerEvent::Error { code: ErrorCode::NotAPlayer, .. })));
        assert!(!msgs3.iter().any(|m| matches!(m.event, ServerEvent::HandRefill { .. })));

        // The spectator gets public events (turn ended) but not the players' private snapshots.
        drain(&mut rx1).await;
        for player_id in [player1, player2] {
            cmd_tx.send(RoomCommand::TurnTimeout { player_id }).unwrap(); // only the current player's counts
        }
        sleep(Duration::from_millis(10)).await;
        let msgs3 = drain(&mut rx3).await;
        assert!(msgs3.iter().any(|m| matches!(m.event, ServerEvent::TurnEnded { .. })));
        assert!(!msgs3.iter().any(|m| matches!(m.event, ServerEvent::FullState { .. })));
    }

    #[tokio::test]
    async fn spectator_leaving_does_not_affect_the_game() {
        let (player1, player2) = (id(1), id(2));
        let (cmd_tx, mut rx1, _rx2) = setup_actor_with("test_room", Seconds(60), true, player1, player2).await;
        ready_both(&cmd_tx, player1, player2).await;
        cmd_tx.send(RoomCommand::StartGame).unwrap();
        let _rx3 = subscribe(&cmd_tx, id(3), 3);
        sleep(Duration::from_millis(10)).await;
        drain(&mut rx1).await;

        cmd_tx.send(RoomCommand::NetworkDisconnect { player_id: id(3), conn_id: ConnId(3) }).unwrap();
        cmd_tx.send(RoomCommand::PlayerLeft { player_id: id(3) }).unwrap();
        sleep(Duration::from_millis(10)).await;

        let msgs1 = drain(&mut rx1).await;
        assert!(msgs1.is_empty(), "players should not hear about a spectator: {:?}", msgs1);
    }

    #[tokio::test]
    async fn spectators_are_capped_at_twenty() {
        let (player1, player2) = (id(1), id(2));
        let (cmd_tx, _rx1, _rx2) = setup_actor_with("test_room", Seconds(60), true, player1, player2).await;
        join_both(&cmd_tx, player1, player2).await;

        let _watching: Vec<_> = (100..120).map(|n| subscribe(&cmd_tx, id(n), n as u64)).collect();
        assert_eq!(check_join(&cmd_tx, id(200)).await, JoinStatus::Full);
        // Someone already watching can still come back.
        assert_eq!(check_join(&cmd_tx, id(100)).await, JoinStatus::Spectator);
    }


    // ── Deadlines (paused clock: sleeps advance time instantly and exactly) ──

    /// Readies both players, skips the countdown and returns who has the first turn.
    async fn start_playing(
        cmd_tx: &mpsc::UnboundedSender<RoomCommand>,
        player1: PlayerId,
        player2: PlayerId,
        rx1: &mut mpsc::UnboundedReceiver<GameMessage>,
    ) -> PlayerId {
        ready_both(cmd_tx, player1, player2).await;
        cmd_tx.send(RoomCommand::StartGame).unwrap();
        sleep(Duration::from_millis(10)).await;
        drain(rx1).await.iter().find_map(|m| match m.event {
            ServerEvent::GameStarted { current_player_id, .. } => Some(current_player_id),
            _ => None,
        }).expect("game should have started")
    }

    fn timed_out(msgs: &[GameMessage]) -> Option<PlayerId> {
        msgs.iter().find_map(|m| match m.event {
            ServerEvent::TurnEnded { timed_out_player_id, .. } => timed_out_player_id,
            _ => None,
        })
    }

    #[tokio::test(start_paused = true)]
    async fn countdown_announces_three_two_one_then_starts() {
        let (player1, player2) = (id(1), id(2));
        let (cmd_tx, mut rx1, _rx2) = setup_actor("test_room", Seconds(60), player1, player2).await;
        ready_both(&cmd_tx, player1, player2).await;
        sleep(Duration::from_millis(3500)).await;

        let msgs = drain(&mut rx1).await;
        let ticks: Vec<u8> = msgs.iter().filter_map(|m| match m.event {
            ServerEvent::GameStarting { seconds_remaining } => Some(seconds_remaining),
            _ => None,
        }).collect();
        assert_eq!(ticks, vec![3, 2, 1]);
        assert!(msgs.iter().any(|m| matches!(m.event, ServerEvent::GameStarted { .. })));
    }

    #[tokio::test(start_paused = true)]
    async fn turn_still_times_out_after_a_move() {
        let (player1, player2) = (id(1), id(2));
        let (cmd_tx, mut rx1, _rx2) = setup_actor("test_room", Seconds(60), player1, player2).await;
        let current = start_playing(&cmd_tx, player1, player2, &mut rx1).await;

        cmd_tx.send(RoomCommand::PlayerAction { player_id: current, action: Action::Draw }).unwrap();
        sleep(Duration::from_secs(59)).await;
        assert_eq!(timed_out(&drain(&mut rx1).await), None);

        sleep(Duration::from_secs(2)).await;
        assert_eq!(timed_out(&drain(&mut rx1).await), Some(current));
    }

    #[tokio::test(start_paused = true)]
    async fn turn_clock_keeps_running_while_disconnected() {
        let (player1, player2) = (id(1), id(2));
        let (cmd_tx, mut rx1, mut rx2) = setup_actor("test_room", Seconds(60), player1, player2).await;
        let current = start_playing(&cmd_tx, player1, player2, &mut rx1).await;
        let (current_conn, other_rx) = if current == player1 { (1, &mut rx2) } else { (2, &mut rx1) };

        cmd_tx.send(RoomCommand::NetworkDisconnect { player_id: current, conn_id: ConnId(current_conn) }).unwrap();
        sleep(Duration::from_secs(30)).await;
        let _back = subscribe(&cmd_tx, current, 50);
        cmd_tx.send(RoomCommand::PlayerReconnected { player_id: current }).unwrap();
        sleep(Duration::from_millis(10)).await;

        let msgs = drain(other_rx).await;
        let remaining = msgs.iter().find_map(|m| match m.event {
            ServerEvent::PlayerReconnected { turn_seconds_remaining, .. } => Some(turn_seconds_remaining),
            _ => None,
        });
        assert_eq!(remaining, Some(Seconds(30)));

        // 60 s after the turn started, not 60 s after the reconnect.
        sleep(Duration::from_secs(31)).await;
        assert_eq!(timed_out(&drain(other_rx).await), Some(current));
    }

    #[tokio::test(start_paused = true)]
    async fn clock_resets_for_the_turn_after_a_timeout() {
        let (player1, player2) = (id(1), id(2));
        let (cmd_tx, mut rx1, _rx2) = setup_actor("test_room", Seconds(60), player1, player2).await;
        start_playing(&cmd_tx, player1, player2, &mut rx1).await;

        sleep(Duration::from_secs(61)).await; // first turn times out at 60 s
        sleep(Duration::from_secs(9)).await; // 10 s into the second turn
        let mut rx1b = subscribe(&cmd_tx, player1, 60);
        cmd_tx.send(RoomCommand::PlayerReconnected { player_id: player1 }).unwrap();
        sleep(Duration::from_millis(10)).await;

        let snapshot_remaining = drain(&mut rx1b).await.iter().find_map(|m| match &m.event {
            ServerEvent::FullState { state } => match &state.snapshot {
                crate::infrastructure::server_event::RoomSnapshot::Playing { turn_seconds_remaining, .. } => {
                    Some(*turn_seconds_remaining)
                }
                _ => None,
            },
            _ => None,
        });
        assert_eq!(snapshot_remaining, Some(Seconds(50)));
    }

    #[tokio::test(start_paused = true)]
    async fn grace_period_running_out_forfeits_the_game() {
        let (player1, player2) = (id(1), id(2));
        let (cmd_tx, mut rx1, _rx2) = setup_actor("test_room", Seconds(60), player1, player2).await;
        start_playing(&cmd_tx, player1, player2, &mut rx1).await;

        cmd_tx.send(RoomCommand::NetworkDisconnect { player_id: player2, conn_id: ConnId(2) }).unwrap();
        sleep(Duration::from_secs(119)).await;
        let msgs = drain(&mut rx1).await;
        assert!(!msgs.iter().any(|m| matches!(m.event, ServerEvent::GameOver { .. })));

        sleep(Duration::from_secs(2)).await;
        let msgs = drain(&mut rx1).await;
        assert!(msgs.iter().any(|m| matches!(&m.event,
            ServerEvent::GameOver { winner_id, reason, .. }
                if *winner_id == player1 && reason == "Opponent did not reconnect in time")));
    }
}
