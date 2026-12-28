//! The places Claude runs, and whether Carryon can use them.

pub mod command;
pub mod config;
pub mod helper;
pub mod host;
pub mod sync;
pub mod verify;
pub mod wsl;

pub use config::{Config, VaultPlace};
pub use helper::{HelperState, HelperStatus};
pub use host::{Connection, Host};
pub use sync::SyncError;
pub use verify::{Check, DEFAULT_VAULT, Outcome, Report};
