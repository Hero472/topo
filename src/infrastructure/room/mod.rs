pub mod actor;
pub mod bot;
pub mod chat;
pub mod command;
pub mod connections;
pub mod deadlines;
pub mod finished;
pub mod handle;
pub mod listing;
pub mod moves;
pub mod phase;
pub mod registry;
pub mod removal;
pub mod requests;
pub mod result;
// `Room` is what this folder is about, so its file has the same name.
#[allow(clippy::module_inception)]
pub mod room;
pub mod seat;
pub mod seat_requests;
pub mod sending;
pub mod settings;
pub mod thinkers;
pub mod view;

#[cfg(test)]
mod tests;
