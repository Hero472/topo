// The folder is about this type, so its file has the same name.
#[allow(clippy::module_inception)]
pub mod deck;
pub mod color;

pub use deck::Deck;
pub use color::DeckColor;