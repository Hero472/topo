pub mod lobby;
pub mod playing;
pub mod over;

pub use lobby::Countdown;
pub use over::OverState;
pub use playing::PlayingState;

/// Where the room is in its life. Connections are handled by `Room`;
/// a phase only holds what its game rules need.
pub enum Phase {
    /// Waiting for two players to join and get ready.
    Lobby,
    /// Both players are ready; the start countdown is running.
    Countdown(Countdown),
    Playing(PlayingState),
    Over(OverState),
}
