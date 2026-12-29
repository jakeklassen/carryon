//! Carryon updates itself from the repository's GitHub Releases, through
//! [Velopack](https://velopack.io), the way Shuttercrab does.
//!
//! An installed copy checks when it starts, every few hours and when asked,
//! downloads a newer release in the background, and offers to restart into it. It never
//! restarts on its own. One that is downloaded but not restarted into is
//! applied at the next start. A copy Velopack didn't install, such as
//! `cargo run`, never checks.

use std::time::Duration;

use futures::channel::mpsc::UnboundedSender;
use gpui_kit::Global;
use velopack::{Error, UpdateCheck, UpdateInfo, UpdateManager, sources::AutoSource};

use crate::Request;

/// Where releases are published.
const RELEASES: &str = "https://github.com/jakeklassen/carryon";

/// Points an installed copy at another feed, such as a local folder of
/// packages, to try a release before publishing it.
const SOURCE_VARIABLE: &str = "CARRYON_UPDATE_SOURCE";

/// GitHub allows 60 requests an hour without a login.
pub const CHECK_EVERY: Duration = Duration::from_hours(4);

/// How this copy stands with releases, for the window to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    /// Velopack didn't install this copy, so it never gets a newer one.
    Unsupported,
    Checking,
    Downloading(String),
    UpToDate,
    /// Such as being offline.
    Failed,
    /// Downloaded, and waits for a restart.
    Ready(String),
}

pub struct Updates {
    pub state: State,
    /// Takes [`Request::CheckForUpdates`] and [`Request::Update`].
    pub requests: UnboundedSender<Request>,
}

impl Global for Updates {}

#[derive(Clone)]
pub struct Updater(UpdateManager);

impl Updater {
    /// `None` when this copy can't update itself, usually because Velopack
    /// didn't install it.
    pub fn new() -> Option<Self> {
        let source = std::env::var(SOURCE_VARIABLE).unwrap_or_else(|_| RELEASES.into());
        let manager = UpdateManager::new(AutoSource::new(&source), None, None).ok()?;
        Some(Self(manager))
    }

    /// Downloads a newer release, if there is one. Blocks until it is there,
    /// and calls `downloading` with its version before it starts.
    pub fn fetch(
        &self,
        downloading: impl FnOnce(String),
    ) -> Result<Option<Box<UpdateInfo>>, Error> {
        let UpdateCheck::UpdateAvailable(update) = self.0.check_for_updates()? else {
            return Ok(None);
        };
        downloading(update.TargetFullRelease.Version.clone());
        self.0.download_updates(&update, None)?;
        Ok(Some(update))
    }

    /// Starts the program that waits for Carryon to quit, puts the release in
    /// place and starts it. The caller then quits.
    pub fn apply_after_exit(&self, update: &UpdateInfo) -> Result<(), Error> {
        let no_args: [&str; 0] = [];
        self.0
            .wait_exit_then_apply_updates(update, true, true, no_args)
    }
}
