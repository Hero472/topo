//! Bots that play Topo, and what they need to play each other without the server.
//!
//! Every bot implements [`Bot`]: it gets what a player can see and the legal actions, and
//! picks one. To add one, put it in `bots/` and run it through `tests/contract.rs`.
//!
//! This uses `core` and never `infrastructure`: rooms, clocks and connections are not part
//! of the game a bot plays.

pub mod arena;
pub mod bot;
pub mod bots;
pub mod eval;
#[cfg(feature = "lab")]
pub mod lab;
pub mod ladder;
pub mod live;
pub mod model;
pub mod play;
pub mod show;
pub mod sim;
pub mod terminal;
pub mod train;
pub mod view;

pub use bot::Bot;
pub use view::BotView;

#[cfg(test)]
mod tests;
