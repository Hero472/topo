// The folder is about this type, so its file has the same name.
#[allow(clippy::module_inception)]
pub mod scale;
pub mod scale_manager;

pub use scale::Scale;
pub use scale_manager::ScaleManager;
