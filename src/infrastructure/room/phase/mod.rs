pub mod lobby;
pub mod playing;

pub use lobby::Countdown;
pub use playing::PlayingState;

/// Where the room is in its life. Connections are handled by `Room`;
/// a phase only holds what its game rules need.
#[allow(clippy::large_enum_variant)] // One per room and rarely moved, so its size costs nothing.
pub enum Phase {
    /// Waiting for two players to join and get ready.
    Lobby,
    /// Both players are ready; the start countdown is running.
    Countdown(Countdown),
    /// A game is on. When it ends, the room goes back to the lobby with its result.
    Playing(PlayingState),
}
