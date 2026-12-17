use log::debug;

use crate::{
    core::{
        game::{actions::{Action, MoveSuccess}, state::{GameState, Seconds}}, player::{PlayerId, PlayerIdx}
    }, infrastructure::{
        room::{room_phase::PlayingState, state::Room}, server_event::ServerEvent, views::personal_pile_view
    }
};

/// Sends everyone the whole game as they see it, spectators included.
pub fn send_sync(room: &Room, playing: &PlayingState) {
    room.send_views(|seat| ServerEvent::Sync { game: playing.view(seat) });
}

pub fn process_action(
    room: &Room,
    state: &GameState,
    action: &Action,
    result: &MoveSuccess,
    acting_player_id: PlayerId,
    turn_seconds_remaining: Seconds
) {
    let Some(acting_player_idx) = room.seat_idx(acting_player_id) else { return };

    let events = generate_events(
        room,
        state,
        action,
        result,
        acting_player_id,
        acting_player_idx,
        turn_seconds_remaining,
    );

    for event in &events {
        match event {
            ServerEvent::OpponentUpdate { player_id, .. } => {
                room.send_to(*player_id, event.clone());
            }
            _ => room.broadcast(event),
        }
    }
}

pub fn generate_events(
    room: &Room,
    state: &GameState,
    action: &Action,
    result: &MoveSuccess,
    player_id: PlayerId,
    player_idx: PlayerIdx,
    turn_seconds_remaining: Seconds,
) -> Vec<ServerEvent> {
    use Action::*;
    let mut events = Vec::new();

    match action {
        Draw => {
            if let Some(event) = opponent_update(room, state, player_idx, turn_seconds_remaining) {
                events.push(event);
            }
        }
        OpenScale { .. } => {
            if let MoveSuccess::ScaleOpened { scale_id, placed_card } = result {
                events.push(ServerEvent::CardPlayedOnScale {
                    player_id,
                    player_idx,
                    card: *placed_card,
                    scale_idx: *scale_id,
                    completed: false,
                    turn_seconds_remaining
                });

                if let Some(event) = opponent_update(room, state, player_idx, turn_seconds_remaining) {
                    events.push(event);
                }
            }
        }
        PlayHand { .. } | PlayPersonal { .. } | PlaySide { .. } => {
            match result {
                MoveSuccess::ScalePlaced {
                    scale_id,
                    completed,
                    placed_card,
                } => {
                    events.push(ServerEvent::CardPlayedOnScale {
                        player_id,
                        player_idx,
                        card: *placed_card,
                        scale_idx: *scale_id,
                        completed: *completed,
                        turn_seconds_remaining
                    });

                    if *completed {
                        events.push(ServerEvent::ScaleCompleted {
                            scale_idx: *scale_id,
                            by_player_id: player_id,
                            by_player_idx: player_idx,
                        });
                    }
                }

                MoveSuccess::ScaleOpened {
                    scale_id,
                    placed_card,
                } => {
                    events.push(ServerEvent::CardPlayedOnScale {
                        player_id,
                        player_idx,
                        card: *placed_card,
                        scale_idx: *scale_id,
                        completed: false,
                        turn_seconds_remaining
                    });
                }
                _ => {}
            }

            if matches!(action, PlayPersonal { .. }) {
                if let Some(board) = state.player(player_idx) {
                    events.push(ServerEvent::PersonalPileUpdated {
                        player_id,
                        player_idx,
                        personal_view: personal_pile_view(board),
                    });
                }
            }

            if let Some(event) = opponent_update(room, state, player_idx, turn_seconds_remaining) {
                events.push(event);
            }
        }
        MoveToSide { stack_idx, .. } => {
            let card = state
                .player(player_idx)
                .and_then(|p| p.side.get(stack_idx.as_usize()).and_then(|s| s.last().cloned()));
            if let Some(card) = card {
                events.push(ServerEvent::CardPlacedOnSide {
                    player_id,
                    player_idx,
                    card,
                    stack_idx: *stack_idx,
                    turn_seconds_remaining
                });
            }

            if let Some(event) = opponent_update(room, state, player_idx, turn_seconds_remaining) {
                events.push(event);
            }
        }
        MovePersonalToSide { stack_idx } => {
            if matches!(result, MoveSuccess::Success) {
                let card = state
                    .player(player_idx)
                    .and_then(|p| p.side.get(stack_idx.0).and_then(|s| s.last().cloned()));
                if let Some(card) = card {
                    events.push(ServerEvent::CardPlacedOnSide {
                        player_id,
                        player_idx,
                        card,
                        stack_idx: *stack_idx,
                        turn_seconds_remaining
                    });
                }

                if let Some(board) = state.player(player_idx) {

                    events.push(ServerEvent::PersonalPileUpdated {
                        player_id,
                        player_idx,
                        personal_view: personal_pile_view(board),
                    });
                }

                if let Some(event) = opponent_update(room, state, player_idx, turn_seconds_remaining) {
                    events.push(event);
                }
            }
        }
    }

    debug!(
        "Generated {} events for player {:?} action {:?}",
        events.len(),
        player_idx,
        action
    );
    events
}

fn opponent_update(
    room: &Room,
    state: &GameState,
    acting_player_idx: PlayerIdx,
    turn_seconds_remaining: Seconds
) -> Option<ServerEvent> {
    let acting_board = state.player(acting_player_idx)?;

    let opponent_id = room.player_at(PlayerIdx(1 - acting_player_idx.as_usize()))?;

    Some(ServerEvent::OpponentUpdate {
        player_id: opponent_id,
        player_idx: acting_player_idx,
        personal_count: acting_board.personal.len(),
        hand: acting_board.hand.iter().map(|card| {card.dummy_card()}).collect(),
        personal_top: acting_board.personal_top().cloned(),
        side: acting_board.side.clone(),
        turn_seconds_remaining
    })
}
