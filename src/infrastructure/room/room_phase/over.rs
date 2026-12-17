use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant},
};
use tokio::task::JoinHandle;

use async_trait::async_trait;
use log::{debug, warn};
use rand::RngExt;

use crate::{
    core::{
        game::state::{GameState, Seconds, state_types::Seed}, game_id::GameId, player::{PlayerId, PlayerIdx},
    }, infrastructure::{
        error::ErrorCode, full_state::{build_full_state, build_game_over_full_state}, room::utils::{broadcast, send_to, start_timer}, server_event::ServerEvent,
    },
};

use super::*;

const BOARD_SIZE: usize = 13;
const HAND_SIZE: usize = 5;
const DISCONNECT_GRACE_SECONDS: u64 = 300;

pub struct OverPhase {
    pub game_id: GameId,
    pub turn_seconds: Seconds,

    pub winner_id: PlayerId,
    pub winner_idx: PlayerIdx,
    pub reason: String,

    /// Players that participated in the finished game.
    /// This survives disconnections.
    pub participants: HashMap<PlayerId, PlayerIdx>,

    /// Players that have requested a rematch.
    pub play_again: HashSet<PlayerId>,

    /// Tracks active grace period timers for disconnected players.
    pub pending_disconnects: HashMap<PlayerId, JoinHandle<()>>,
}

impl OverPhase {
    pub fn new(
        game_id: GameId,
        players: &HashMap<PlayerId, PlayerInfo>,
        participants: HashMap<PlayerId, PlayerIdx>,
        turn_seconds: Seconds,
        winner_id: PlayerId,
        winner_idx: PlayerIdx,
        reason: String,
    ) -> Self {
        // Announce the result to currently connected players.
        for player_id in players.keys() {
            send_to(
                players,
                *player_id,
                ServerEvent::GameOver {
                    winner_id,
                    winner_idx,
                    reason: reason.clone(),
                },
            );
        }

        Self {
            game_id,
            turn_seconds,
            winner_id,
            winner_idx,
            reason,
            participants,
            play_again: HashSet::new(),
            pending_disconnects: HashMap::new(),
        }
    }

    /// Builds a fresh GameState + player mappings from `self.participants` and
    /// returns the new PlayingPhase to transition into.
    fn start_rematch(
        &mut self,
        players: &mut HashMap<PlayerId, PlayerInfo>,
        state: &mut Option<GameState>,
        timer: &mut Option<CancellationToken>,
        cmd_tx: &mpsc::UnboundedSender<RoomCommand>,
    ) -> Box<dyn RoomPhase + Send> {
        let seed = Seed(rand::rng().random::<u64>());

        let mut fresh_state = GameState::new(
            self.game_id.clone(),
            seed,
            BOARD_SIZE,
            HAND_SIZE,
            self.turn_seconds,
        );

        fresh_state.start_game();

        for (&player_id, &player_idx) in &self.participants {
            let username = players.get(&player_id).map(|p| p.username.clone()).unwrap_or_default();
            fresh_state.assign_player(player_idx, player_id, username);
        }

        let starter_idx = fresh_state.current_turn();

        let starter_id = self
            .participants
            .iter()
            .find(|(_, player_idx)| **player_idx == starter_idx)
            .map(|(&player_id, _)| player_id)
            .expect("Starter must exist in participants");

        *state = Some(fresh_state);

        let game_state = state.as_ref().expect("fresh state was just inserted");

        let id_to_idx = self.participants.clone();

        let idx_to_id: HashMap<PlayerIdx, PlayerId> = self
            .participants
            .iter()
            .map(|(&player_id, &player_idx)| (player_idx, player_id))
            .collect();

        self.play_again.clear();
        self.pending_disconnects.clear();

        // Send full state to all connected players
        for &player_id in players.keys() {
            if let Some(idx) = self.participants.get(&player_id) {
                if let Some(event) = build_full_state(game_state, player_id, *idx) {
                    send_to(players, player_id, event);
                }
            }
        }

        broadcast(
            players,
            &ServerEvent::GameStarted {
                current_player_id: starter_id,
                current_player_idx: starter_idx,
                turn_seconds: self.turn_seconds,
            },
        );

        start_timer(starter_id, self.turn_seconds, timer, cmd_tx);

        Box::new(PlayingPhase {
            game_id: self.game_id.clone(),
            turn_seconds: self.turn_seconds,
            pending_disconnects: HashMap::new(),
            current_player: starter_idx,
            id_to_idx,
            idx_to_id,
            turn_started_at: Instant::now(),
        })
    }
}

#[async_trait]
impl RoomPhase for OverPhase {
    async fn handle_command(
        &mut self,
        cmd: RoomCommand,
        players: &mut HashMap<PlayerId, PlayerInfo>,
        state: &mut Option<GameState>,
        timer: &mut Option<CancellationToken>,
        cmd_tx: &mpsc::UnboundedSender<RoomCommand>,
    ) -> Option<Box<dyn RoomPhase + Send>> {
        debug!("HANDLE_OVER_CMD: {:?}", cmd);

        match cmd {
            RoomCommand::SubscribePlayer { player_id, conn_id, sender } => {
                let player_idx = match self.participants.get(&player_id) {
                    Some(&idx) => idx,
                    None => return None,
                };

                players.entry(player_id)
                    .and_modify(|info| {
                        info.tx = sender.clone();
                        info.conn_id = conn_id;
                        info.connected = true;
                    })
                    .or_insert(PlayerInfo {
                        username: String::new(),
                        tx: sender,
                        conn_id,
                        player_id,
                        player_idx,
                        connected: true,
                        is_ready: false,
                    });

                let event = build_game_over_full_state(
                    player_id,
                    player_idx,
                    self.winner_id,
                    self.winner_idx,
                    self.reason.clone(),
                );
                send_to(players, player_id, event);

                broadcast(
                    players,
                    &ServerEvent::PlayerReconnected {
                        player_id,
                        player_idx,
                        turn_seconds_remaining: Seconds::from(0),
                    },
                );
                None
            }

            RoomCommand::UnsubscribePlayer { player_id } => {
                if let Some(info) = players.get(&player_id) {
                    if info.player_idx == PlayerIdx(usize::MAX) {
                        players.remove(&player_id);
                    }
                }
                None
            }

            // Network drop (starts grace period)
            RoomCommand::NetworkDisconnect { player_id, conn_id } => {
                // A disconnect from an older socket must not touch the current one.
                let player_idx = if let Some(info) = players.get_mut(&player_id).filter(|i| i.conn_id == conn_id) {
                    info.connected = false;
                    Some(info.player_idx)
                } else {
                    None
                };

                if let Some(idx) = player_idx {
                    broadcast(
                        players,
                        &ServerEvent::PlayerDisconnected {
                            player_id,
                            player_idx: idx,
                            grace_period_seconds: DISCONNECT_GRACE_SECONDS,
                        },
                    );

                    let tx = cmd_tx.clone();
                    let handle = tokio::spawn(async move {
                        tokio::time::sleep(Duration::from_secs(DISCONNECT_GRACE_SECONDS)).await;
                        let _ = tx.send(RoomCommand::DisconnectTimeout { player_id });
                    });

                    if let Some(old) = self.pending_disconnects.insert(player_id, handle) {
                        old.abort();
                    }
                }
                None
            }

            RoomCommand::PlayerReconnected { player_id } => {
                if let Some(handle) = self.pending_disconnects.remove(&player_id) {
                    handle.abort();
                }

                let player_idx = if let Some(info) = players.get_mut(&player_id) {
                    info.connected = true;
                    Some(info.player_idx)
                } else {
                    None
                };

                if let Some(idx) = player_idx {
                    let event = build_game_over_full_state(
                        player_id,
                        idx,
                        self.winner_id,
                        self.winner_idx,
                        self.reason.clone(),
                    );
                    send_to(players, player_id, event);

                    broadcast(
                        players,
                        &ServerEvent::PlayerReconnected {
                            player_id,
                            player_idx: idx,
                            turn_seconds_remaining: Seconds::from(0),
                        },
                    );
                }
                None
            }

            RoomCommand::PlayerLeft { player_id } => {
                if let Some(handle) = self.pending_disconnects.remove(&player_id) {
                    handle.abort();
                }

                let idx = self.participants.get(&player_id).copied().unwrap_or(PlayerIdx(usize::MAX));

                players.remove(&player_id);
                self.play_again.remove(&player_id);
                self.participants.remove(&player_id);

                if players.is_empty() {
                    let _ = cmd_tx.send(RoomCommand::Shutdown);
                    return None;
                }

                broadcast(
                    players,
                    &ServerEvent::PlayerLeft {
                        player_id,
                        player_idx: idx,
                    },
                );
                None
            }

            RoomCommand::DisconnectTimeout { player_id } => {
                self.pending_disconnects.remove(&player_id);

                if let Some(info) = players.get(&player_id) {
                    if info.connected {
                        return None;
                    }
                } else {
                    return None;
                }

                let idx = self.participants.get(&player_id).copied().unwrap_or(PlayerIdx(usize::MAX));

                players.remove(&player_id);
                self.play_again.remove(&player_id);
                self.participants.remove(&player_id);

                if players.is_empty() {
                    let _ = cmd_tx.send(RoomCommand::Shutdown);
                    return None;
                }

                broadcast(
                    players,
                    &ServerEvent::PlayerLeft {
                        player_id,
                        player_idx: idx,
                    },
                );
                None
            }

            RoomCommand::PlayAgain { player_id } => {
                if !self.participants.contains_key(&player_id) {
                    return None;
                }

                if !players.contains_key(&player_id) {
                    return None;
                }

                if self.participants.len() < 2 {
                    warn!(
                        "PlayAgain from {:?} but only {} participant(s) remain - ignoring",
                        player_id,
                        self.participants.len()
                    );
                    return None;
                }

                let newly_ready = self.play_again.insert(player_id);

                if newly_ready {
                    broadcast(players, &ServerEvent::PlayAgainRequested { player_id });
                }

                let all_present = self.participants.keys().all(|id| players.contains_key(id));
                let all_agreed = self.participants.keys().all(|id| self.play_again.contains(id));

                if !all_present || !all_agreed {
                    return None;
                }

                return Some(self.start_rematch(players, state, timer, cmd_tx));
            }

            RoomCommand::PlayerAction { player_id, .. } => {
                send_to(
                    players,
                    player_id,
                    ServerEvent::Error {
                        code: ErrorCode::GameOver,
                        message: Some("Game is already over".into()),
                        details: None,
                    },
                );
                None
            }

            RoomCommand::CheckJoin { player_id, reply } => {
                let status = if self.participants.contains_key(&player_id) { JoinStatus::Returning } else { JoinStatus::Full };
                let _ = reply.send(status);
                None
            }

            _ => None,
        }
    }
}