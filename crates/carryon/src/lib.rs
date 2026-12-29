//! The Carryon desktop app.

pub mod backend;
pub mod instance;
pub mod main_window;
mod merged;
mod session;
mod sessions;
pub mod tray;
mod ui;
pub mod update;

/// Something asked of the app from outside its window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Request {
    /// Show the window, opening it if needed.
    Open,
    /// Look for a newer release now.
    CheckForUpdates,
    /// Restart into the release that was downloaded.
    Update,
    Quit,
}
