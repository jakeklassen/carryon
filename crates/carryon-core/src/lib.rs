//! Carryon's core: which copy of a session is newer, which folder it belongs
//! in on each host, and how the vault stores it. No UI and no network.
//!
//! Transcripts are copied byte for byte and never edited. See
//! `docs/DESIGN.md`.

pub mod claude;
mod error;
pub mod path;
pub mod session;
pub mod store;
pub mod sync;
pub mod transcript;
pub mod vault;

pub use error::{Error, Result};
