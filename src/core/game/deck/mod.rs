// The folder is about this type, so its file has the same name.
pub mod color;
#[allow(clippy::module_inception)]
pub mod deck;

pub use color::DeckColor;
pub use deck::Deck;
