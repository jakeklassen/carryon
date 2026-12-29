//! What the window asks of the machines, so tests can answer instead.

use carryon_core::sync::Progress;
use carryon_helper::{Answer, Task};
use carryon_hosts::{
    Connection, Host, Report, SyncError, VaultPlace,
    helper::{self, HelperError},
    sync, verify, wsl,
};

/// Every method blocks, so the window calls them off the main thread.
pub trait Backend: Send + Sync {
    /// The WSL distros on this machine.
    fn distros(&self) -> Vec<String>;
    /// Whether asking `on` something wouldn't start it up.
    fn is_awake(&self, on: &Connection) -> bool;
    fn verify(&self, host: &Host) -> Report;
    fn verify_vault(&self, host: &Host, path: &str) -> Report;
    fn install_helper(&self, on: &Connection, target: &'static str) -> Result<(), HelperError>;
    fn uninstall_helper(&self, from: &Connection) -> Result<(), HelperError>;
    fn sync(
        &self,
        on: &Host,
        vault: &VaultPlace,
        task: Task,
        progress: Progress<'_>,
    ) -> Result<Answer, SyncError>;
}

pub struct RealMachines;

impl Backend for RealMachines {
    fn distros(&self) -> Vec<String> {
        // Without WSL working there is nothing to suggest.
        wsl::distros().unwrap_or_default()
    }

    fn is_awake(&self, on: &Connection) -> bool {
        match on {
            Connection::Wsl { distro } => wsl::is_running(distro),
            Connection::ThisMachine | Connection::Ssh { .. } => true,
        }
    }

    fn verify(&self, host: &Host) -> Report {
        verify::verify(host)
    }

    fn verify_vault(&self, host: &Host, path: &str) -> Report {
        verify::verify_vault(host, path)
    }

    fn install_helper(&self, on: &Connection, target: &'static str) -> Result<(), HelperError> {
        helper::install(on, target)
    }

    fn uninstall_helper(&self, from: &Connection) -> Result<(), HelperError> {
        helper::uninstall(from)
    }

    fn sync(
        &self,
        on: &Host,
        vault: &VaultPlace,
        task: Task,
        progress: Progress<'_>,
    ) -> Result<Answer, SyncError> {
        sync::run(on, vault, task, progress)
    }
}
