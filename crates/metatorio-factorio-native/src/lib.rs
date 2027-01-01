//! Rich production views for the Factorio workspace plug-in.
pub mod editor;
pub mod profiles;
pub mod project;
pub mod scenario;
pub mod session;
mod solution;
mod view;
pub use view::Projects;
#[cfg(feature = "desktop")]
pub mod desktop;
