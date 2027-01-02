//! Commands to a room, and the requests of its players: each goes to the module that knows it.

use log::debug;

use crate::core::player::PlayerId;
use crate::infrastructure::protocol::{
    error::ErrorCode,
    message::{ReplyError, ReqId, ServerMsg, close_code},
};

use super::{
    bot, chat,
    command::{LobbyAction, Request, RoomCommand},
    connections::LeaveReason,
    listing,
    phase::{Phase, lobby, playing},
    removal,
    room::Room,
    seat::Conn,
    seat_requests, settings,
};

impl Room {
    pub fn handle(&mut self, phase: &mut Phase, cmd: RoomCommand) {
        debug!("room={} handling {cmd:?}", self.game_id.short());

        let next = match cmd {
            RoomCommand::Attach { player_id, username, account, key, conn_id, sender } => {
                if account {
                    self.accounts.insert(player_id);
                }
                self.attach(phase, player_id, username, key.as_deref(), Conn { id: conn_id, tx: sender });
                None
            }
            RoomCommand::Preview { player_id, key, reply } => {
                let _ = reply.send(listing::preview(self, phase, player_id, key.as_deref()));
                None
            }
            RoomCommand::Rename { player_id, name } => {
                self.rename(player_id, name);
                None
            }
            RoomCommand::NetworkDisconnect { player_id, conn_id } => self.network_disconnect(phase, player_id, conn_id),
            RoomCommand::SetSeed(seed) => {
                self.seed = Some(seed);
                None
            }
            RoomCommand::Request { player_id, req_id, request } => self.request(phase, player_id, req_id, request),
            RoomCommand::BotAction { ticket, answer } => match phase {
                Phase::Playing(playing) => bot::answer(self, playing, ticket, answer),
                Phase::Lobby | Phase::Countdown(_) => None, // The game ended while it thought
            },
            RoomCommand::Shutdown => None, // Handled by the actor loop
        };

        if let Some(next) = next {
            self.enter(phase, next);
        }
        self.bot_step(phase);
    }

    /// Carries out a client request and sends its one reply, after the events it caused.
    fn request(
        &mut self,
        phase: &mut Phase,
        player_id: PlayerId,
        req_id: Option<ReqId>,
        request: Request,
    ) -> Option<Phase> {
        if self.knocking.contains_key(&player_id) && request != Request::Lobby(LobbyAction::Leave) {
            self.reply(
                player_id,
                req_id,
                Err(ReplyError::new(ErrorCode::NotAPlayer, "Wait for the host to let you in")),
            );
            return None;
        }
        let result = match request {
            Request::Lobby(LobbyAction::Leave) => {
                // Answered first: once gone, the player has no socket here to answer on.
                self.reply(player_id, req_id, Ok(()));
                self.send_msg(player_id, ServerMsg::Close { code: close_code::LEFT, reason: "Left the room" });
                return self.leave(phase, player_id, LeaveReason::Left);
            }
            Request::Lobby(LobbyAction::Resync) => {
                self.welcome(phase, player_id);
                Ok(None)
            }
            Request::Lobby(LobbyAction::PlayerReady | LobbyAction::PlayAgain) => lobby::ready(self, phase, player_id),
            Request::Lobby(LobbyAction::NotReady) => lobby::not_ready(self, phase, player_id),
            Request::Lobby(LobbyAction::Chat { text }) => chat::say(self, player_id, &text),
            Request::Lobby(LobbyAction::React { reaction }) => chat::react(self, player_id, reaction),
            Request::Lobby(LobbyAction::UpdateSettings { settings: new }) => {
                settings::update(self, phase, player_id, new)
            }
            Request::Lobby(LobbyAction::NewInviteLink) if self.is_host(player_id) => {
                self.new_invite_key();
                Ok(None)
            }
            Request::Lobby(LobbyAction::NewInviteLink) => {
                Err(ReplyError::new(ErrorCode::NotHost, "Only the host can make a new link"))
            }
            Request::Lobby(LobbyAction::Remove { player_id: target }) => {
                removal::remove(self, phase, player_id, target)
            }
            Request::Lobby(LobbyAction::RequestSeat) => seat_requests::request(self, phase, player_id),
            Request::Lobby(LobbyAction::AnswerSeatRequest { player_id: requester, accept }) => {
                seat_requests::answer(self, phase, player_id, requester, accept)
            }
            Request::Game(action) => match phase {
                Phase::Playing(playing) => playing::action(self, playing, player_id, action),
                Phase::Lobby | Phase::Countdown(_) => {
                    Err(ReplyError::new(ErrorCode::WrongPhase, "The game has not started"))
                }
            },
        };
        match result {
            Ok(next) => {
                self.reply(player_id, req_id, Ok(()));
                next
            }
            Err(error) => {
                self.reply(player_id, req_id, Err(error));
                None
            }
        }
    }
}
