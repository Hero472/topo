pub mod actor;
pub mod bot;
pub mod chat;
pub mod command;
pub mod handle;
pub mod listing;
pub mod moves;
pub mod phase;
pub mod registry;
pub mod removal;
pub mod result;
// `Room` is what this folder is about, so its file has the same name.
#[allow(clippy::module_inception)]
pub mod room;
pub mod seat;
pub mod seat_requests;
pub mod settings;
pub mod thinkers;

#[cfg(test)]
mod tests;
