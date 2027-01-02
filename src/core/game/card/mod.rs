// The folder is about this type, so its file has the same name.
#[allow(clippy::module_inception)]
pub mod card;
pub mod suit;

pub use card::{ACE, Card, KING};
pub use suit::Suit;
