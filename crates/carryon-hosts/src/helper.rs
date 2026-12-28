//! The program Carryon runs on WSL and SSH hosts: whether it is there, and
//! putting it there when the user asks.

use std::{env, fs, io, path::PathBuf, time::Duration};

use carryon_helper::{BUILD, PROTOCOL};

use crate::{command::Output, host::Connection};

const LIMIT: Duration = Duration::from_secs(120);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HelperState {
    Ready,
    /// Usable, but this app has a newer one.
    Outdated,
    Missing,
    /// This app can't talk to it.
    TooOld,
    TooNew,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HelperStatus {
    pub state: HelperState,
    /// Which build the host needs, as a Rust target. `None` when there isn't
    /// one for it.
    pub target: Option<&'static str>,
}

#[derive(Debug, thiserror::Error)]
pub enum HelperError {
    #[error("this copy of Carryon doesn't include the helper for {0}")]
    NotIncluded(&'static str),
    #[error("can't read the helper: {0}")]
    Unreadable(io::Error),
    #[error("can't run anything on the host: {0}")]
    Unreachable(io::Error),
    #[error("the host refused: {0}")]
    Refused(String),
}

impl HelperStatus {
    /// `installed` is what the helper there printed for `--version`.
    pub(crate) fn from_facts(os: &str, arch: &str, installed: Option<&str>) -> Self {
        let target = match (os, arch) {
            ("Linux", "x86_64") => Some("x86_64-unknown-linux-musl"),
            ("Linux", "aarch64") => Some("aarch64-unknown-linux-musl"),
            ("Darwin", "arm64") => Some("aarch64-apple-darwin"),
            _ => None,
        };
        let state = installed.map_or(HelperState::Missing, state);
        Self { state, target }
    }
}

/// Compares what a helper printed for `--version` with this app's own.
fn state(installed: &str) -> HelperState {
    let mut words = installed.split(' ');
    // Carryon's version comes next. It goes up with every release, most of
    // which don't change the helper, so it says nothing here.
    let (name, protocol, _) = (words.next(), words.next(), words.next());
    let protocol = protocol.and_then(|number| number.parse::<u32>().ok());
    match protocol {
        Some(protocol) if name == Some("carryon-helper") && protocol >= PROTOCOL => {
            if protocol > PROTOCOL {
                return HelperState::TooNew;
            }
        }
        // One that can't even say its version needs replacing too.
        _ => return HelperState::TooOld,
    }
    // The first helpers didn't say this. `None` sorts before any number.
    let build = words.next().and_then(|number| number.parse::<u32>().ok());
    // Another machine's Carryon may have put a newer one there. This app can
    // use it, so it doesn't offer to go back.
    if build < Some(BUILD) {
        HelperState::Outdated
    } else {
        HelperState::Ready
    }
}

/// Copies the helper for `target` to `~/.carryon/bin`, replacing any there.
pub fn install(connection: &Connection, target: &'static str) -> Result<(), HelperError> {
    let path = included(target).ok_or(HelperError::NotIncluded(target))?;
    let program = fs::read(path).map_err(HelperError::Unreadable)?;
    // It takes its place only once it is complete and has run.
    let command = format!(
        "umask 077; new=~/.carryon/bin/.new-$$; mkdir -p ~/.carryon/bin && cat > $new \
         && test $(wc -c < $new) -eq {} && chmod 700 $new && $new --version \
         && mv -f $new ~/.carryon/bin/carryon-helper || {{ rm -f $new; exit 1; }}",
        program.len()
    );
    finished(connection.run_command(&command, program, LIMIT))
}

/// Removes the helper, and its folders if nothing else is in them.
pub fn uninstall(connection: &Connection) -> Result<(), HelperError> {
    let command = "rm -f ~/.carryon/bin/carryon-helper || exit 1; \
                   rmdir ~/.carryon/bin ~/.carryon 2>/dev/null; exit 0";
    finished(connection.run_command(command, "", LIMIT))
}

fn finished(result: io::Result<Output>) -> Result<(), HelperError> {
    let output = result.map_err(HelperError::Unreachable)?;
    if output.status.success() {
        return Ok(());
    }
    let last = output.stderr.trim().lines().next_back();
    Err(HelperError::Refused(
        last.unwrap_or("it didn't say why").into(),
    ))
}

/// The helper for `target` that came with this app.
fn included(target: &str) -> Option<PathBuf> {
    let program = env::current_exe().ok()?;
    let folder = program.parent()?;
    [
        folder.join("helpers").join(target),
        // In a Mac app: Contents/Resources beside Contents/MacOS.
        folder.parent()?.join("Resources/helpers").join(target),
        // In development: target/debug beside target/<target>.
        folder.parent()?.join(target).join("helper"),
    ]
    .into_iter()
    .map(|folder| folder.join("carryon-helper"))
    .find(|path| path.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_helper_must_speak_the_apps_protocol() {
        assert_eq!(state(""), HelperState::TooOld);
        assert_eq!(state("something-else 1 0.1.0 1"), HelperState::TooOld);
        assert_eq!(state("carryon-helper 0 9.0.0 9"), HelperState::TooOld);
        let version = |protocol: u32| format!("carryon-helper {protocol} 0.1.0 {BUILD}");
        assert_eq!(state(&version(PROTOCOL)), HelperState::Ready);
        assert_eq!(state(&version(PROTOCOL + 1)), HelperState::TooNew);
    }

    #[test]
    fn only_an_older_helper_is_worth_updating() {
        let state = |rest: String| state(&format!("carryon-helper {PROTOCOL}{rest}"));
        // A release that didn't change it.
        assert_eq!(state(format!(" 0.0.9 {BUILD}")), HelperState::Ready);
        // From before helpers said their build, or their version.
        assert_eq!(state(" 0.1.0".into()), HelperState::Outdated);
        assert_eq!(state(String::new()), HelperState::Outdated);
        assert_eq!(
            state(format!(" 0.1.0 {}", BUILD - 1)),
            HelperState::Outdated
        );
        // Put there by another machine with a newer Carryon.
        assert_eq!(state(format!(" 0.1.0 {}", BUILD + 1)), HelperState::Ready);
    }

    #[test]
    fn an_intel_mac_has_no_helper() {
        let target = |arch| HelperStatus::from_facts("Darwin", arch, None).target;
        assert_eq!(target("arm64"), Some("aarch64-apple-darwin"));
        assert_eq!(target("x86_64"), None);
    }
}
