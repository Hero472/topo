use std::collections::{HashMap, HashSet};

use log::info;
use tokio::{sync::mpsc, time::Instant};

use crate::ai::ladder::BotChoice;
use crate::core::{
    game::state::state_types::Seed,
    game_id::GameId,
    player::{PlayerId, PlayerIdx},
};
use crate::infrastructure::protocol::{
    message::{ServerMsg, close_code},
    server_event::ServerEvent,
};
use crate::utils::invite_code;

use super::{
    chat::Chat,
    command::RoomCommand,
    deadlines::EMPTY_TTL,
    finished::{Contestant, FinishedGames},
    phase::Phase,
    result::{GameResult, Score},
    seat::{Seat, Watcher},
    settings::{RoomSettings, Visibility},
    thinkers::Thinkers,
};

/// Most connections without a seat a room accepts.
const MAX_SPECTATORS: usize = 20;

/// Everything a room owns except its phase. This file is about who is in it. The rest of what it
/// does is in `connections`, `requests`, `sending`, `view` and `deadlines`; the phase modules only
/// hold the game rules.
pub struct Room {
    pub game_id: GameId,
    pub settings: RoomSettings,
    /// Who created the room. They host it while seated; see `host`.
    pub creator: Option<PlayerId>,
    /// Seat `i` holds the player with `PlayerIdx(i)`.
    pub seats: [Option<Seat>; 2],
    /// Who came here with an account. The id of an account is never a guest's, so they stay.
    pub(super) accounts: HashSet<PlayerId>,
    /// Connections without a seat.
    pub spectators: HashMap<PlayerId, Watcher>,
    /// Visitors with only the code, waiting for the host to let them into a private lobby.
    pub knocking: HashMap<PlayerId, Watcher>,
    /// Spectators and knocking visitors asking for the free seat, oldest first. The seated player decides.
    pub seat_requests: Vec<PlayerId>,
    /// The invite link's secret. It seats its holder in a private lobby without knocking,
    /// once: it changes when used.
    pub(super) invite_key: String,
    /// Sessions the host removed. They can't come back.
    pub removed: HashSet<PlayerId>,
    /// How the last game ended, until the next one starts.
    pub last_result: Option<GameResult>,
    pub score: Score,
    /// Who started the last game; the other player starts the next one.
    pub last_starter: Option<PlayerIdx>,
    pub chat: Chat,
    /// Seed for the next game, if one was set (tests). Otherwise a random seed is used.
    pub seed: Option<Seed>,
    pub cmd_tx: mpsc::UnboundedSender<RoomCommand>,
    /// When each disconnected player loses their seat.
    pub(super) grace_deadlines: HashMap<PlayerId, Instant>,
    /// When the room closes if it is still in this phase. None while a game runs.
    pub(super) expires_at: Option<Instant>,
    /// Where the bot waits for its turn to think.
    pub thinkers: Thinkers,
    /// Where its finished games go to be saved.
    pub finished: FinishedGames,
    /// Numbers the bot's answers, so the room knows the one it waits for.
    bot_tickets: u64,
}

impl Room {
    pub fn new(
        game_id: GameId,
        settings: RoomSettings,
        creator: Option<PlayerId>,
        cmd_tx: mpsc::UnboundedSender<RoomCommand>,
        thinkers: Thinkers,
        finished: FinishedGames,
    ) -> Self {
        // A bot takes the second seat at once, and the creator gets the first.
        let seats = [None, settings.bot.map(BotChoice::seat)];
        Self {
            game_id,
            settings,
            creator,
            seats,
            accounts: HashSet::new(),
            spectators: HashMap::new(),
            knocking: HashMap::new(),
            seat_requests: Vec::new(),
            invite_key: invite_code::invite_key(),
            removed: HashSet::new(),
            last_result: None,
            score: Score::default(),
            last_starter: None,
            chat: Chat::default(),
            seed: None,
            cmd_tx,
            grace_deadlines: HashMap::new(),
            expires_at: Some(Instant::now() + EMPTY_TTL),
            thinkers,
            finished,
            bot_tickets: 0,
        }
    }

    pub fn seat_idx(&self, player_id: PlayerId) -> Option<PlayerIdx> {
        self.seats.iter().position(|seat| seat.as_ref().is_some_and(|s| s.player_id == player_id)).map(PlayerIdx)
    }

    pub fn seat(&self, player_id: PlayerId) -> Option<&Seat> {
        self.seats.iter().flatten().find(|s| s.player_id == player_id)
    }

    pub fn seat_mut(&mut self, player_id: PlayerId) -> Option<&mut Seat> {
        self.seats.iter_mut().flatten().find(|s| s.player_id == player_id)
    }

    pub fn player_at(&self, idx: PlayerIdx) -> Option<PlayerId> {
        self.seats.get(idx.as_usize())?.as_ref().map(|s| s.player_id)
    }

    /// Who plays in a seat.
    pub(super) fn contestant(&self, idx: PlayerIdx) -> Option<Contestant> {
        let seat = self.seats.get(idx.as_usize())?.as_ref()?;
        Some(match seat.bot {
            Some(choice) => Contestant::Bot(choice),
            None if self.accounts.contains(&seat.player_id) => Contestant::Account(seat.player_id),
            None => Contestant::Guest(seat.username.clone()),
        })
    }

    pub fn seated_count(&self) -> usize {
        self.seats.iter().flatten().count()
    }

    /// Whether a bot sits in one of the seats.
    pub fn has_bot(&self) -> bool {
        self.seats.iter().flatten().any(|seat| seat.bot.is_some())
    }

    /// Seated people, bots left out.
    pub(super) fn people_seated(&self) -> usize {
        self.seats.iter().flatten().filter(|seat| seat.bot.is_none()).count()
    }

    /// The seat that may change the settings: the creator's, or if the creator has no
    /// seat, whichever person is seated, so a room is never left without a host.
    pub fn host(&self) -> Option<PlayerIdx> {
        self.creator.and_then(|creator| self.seat_idx(creator)).or_else(|| {
            self.seats.iter().position(|seat| seat.as_ref().is_some_and(|s| s.bot.is_none())).map(PlayerIdx)
        })
    }

    /// Takes back everyone's ready, after a game or a change of settings. A bot is ready again at once.
    pub fn unready_people(&mut self) {
        for seat in self.seats.iter_mut().flatten() {
            seat.ready = seat.bot.is_some();
        }
    }

    /// Puts the bot of the settings in its seat, after the setting changed between games:
    /// the old bot, if any, goes, and the new one takes its seat or the free one. It is a new
    /// pair, so the score starts over. Everyone gets the room again, as on a resync.
    pub fn seat_bot(&mut self, phase: &Phase) {
        let old = self.seats.iter().position(|seat| seat.as_ref().is_some_and(|s| s.bot.is_some()));
        if let Some(old) = old {
            self.seats[old] = None;
        }
        if let Some(choice) = self.settings.bot {
            let free =
                old.or_else(|| self.seats.iter().rposition(Option::is_none)).expect("checked: a seat for the bot");
            self.seats[free] = Some(choice.seat());
            self.turn_away_knockers();
        }
        info!("room={} bot={}", self.game_id.short(), self.settings.bot.map_or("none", BotChoice::name));
        self.score = Score::default();
        self.last_starter = None;
        let everyone: Vec<PlayerId> = self.conns().map(|(id, _, _)| id).collect();
        for player_id in everyone {
            self.welcome(phase, player_id);
        }
    }

    pub(super) fn next_bot_ticket(&mut self) -> u64 {
        self.bot_tickets += 1;
        self.bot_tickets
    }

    /// Closes every spectator's socket and forgets them. Knocking visitors keep their requests.
    pub fn dismiss_spectators(&mut self, reason: &'static str) {
        for watcher in self.spectators.values() {
            let _ = watcher.conn.tx.try_send(ServerMsg::Close { code: close_code::ROOM_CLOSED, reason });
        }
        self.spectators.clear();
        let knocking = &self.knocking;
        self.seat_requests.retain(|id| knocking.contains_key(id));
    }

    /// A spectator or a knocking visitor.
    pub(super) fn visitor(&self, player_id: PlayerId) -> Option<&Watcher> {
        self.spectators.get(&player_id).or_else(|| self.knocking.get(&player_id))
    }

    /// Removes a spectator or knocking visitor and any seat request of theirs.
    pub fn remove_visitor(&mut self, player_id: PlayerId) -> Option<Watcher> {
        self.seat_requests.retain(|&id| id != player_id);
        self.spectators.remove(&player_id).or_else(|| self.knocking.remove(&player_id))
    }

    /// Both seats are taken: closes the door on everyone still knocking.
    pub fn turn_away_knockers(&mut self) {
        for watcher in self.knocking.values() {
            let _ = watcher
                .conn
                .tx
                .try_send(ServerMsg::Close { code: close_code::ROOM_FULL, reason: "The room filled up" });
        }
        self.knocking.clear();
        let spectators = &self.spectators;
        self.seat_requests.retain(|id| spectators.contains_key(id));
    }

    pub fn is_host(&self, player_id: PlayerId) -> bool {
        self.host().is_some_and(|host| self.player_at(host) == Some(player_id))
    }

    /// Whether a visitor may take a free lobby seat without knocking: the room is public,
    /// they created it, or they hold the invite link.
    pub(super) fn may_sit(&self, player_id: Option<PlayerId>, key: Option<&str>) -> bool {
        self.settings.visibility == Visibility::Public
            || player_id.is_some_and(|id| self.creator == Some(id))
            || key == Some(self.invite_key.as_str())
    }

    /// Replaces the invite link, so the old one stops working, and gives the new one to the host.
    pub(super) fn new_invite_key(&mut self) {
        self.invite_key = invite_code::invite_key();
        if let Some(host) = self.host().and_then(|idx| self.player_at(idx)) {
            self.send_to(host, ServerEvent::InviteLink { key: self.invite_key.clone() });
        }
    }

    /// Nobody is left to keep the room open. A bot alone doesn't, and in a room with a bot,
    /// spectators don't either: they came to watch the person play.
    pub(super) fn is_empty(&self) -> bool {
        self.people_seated() == 0 && (self.spectators.is_empty() || self.has_bot())
    }

    /// Whether an unseated visitor can watch right now.
    pub(super) fn can_spectate(&self) -> bool {
        self.settings.allow_spectators && self.seated_count() == 2 && self.spectators.len() < MAX_SPECTATORS
    }

    /// Closes every socket with `reason`, then stops the room.
    pub fn shutdown(&self, reason: &'static str) {
        info!("room={} closing: {reason}", self.game_id.short());
        self.close_all(reason);
        let _ = self.cmd_tx.send(RoomCommand::Shutdown);
    }
}
