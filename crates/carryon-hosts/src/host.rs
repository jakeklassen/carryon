//! One place Claude runs, and how to run something there.

use std::{
    io,
    process::{Child, Command},
    time::Duration,
};

use serde::{Deserialize, Serialize};

use crate::{
    command::{self, Output},
    wsl,
};

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", tag = "type")]
pub enum Connection {
    ThisMachine,
    Wsl {
        distro: String,
    },
    /// Anything `ssh` accepts: a name from `~/.ssh/config`, a Tailscale name,
    /// or `user@host`.
    Ssh {
        destination: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Host {
    pub connection: Connection,
    /// The `code` root. `~` means the home folder on that host. Empty until the
    /// user chooses one.
    pub code: String,
}

impl Host {
    pub fn new(connection: Connection) -> Self {
        // Few people keep code in their user folder on Windows, and there is no
        // other usual place to suggest.
        let code = if connection.has_shell() { "~/code" } else { "" };
        Self {
            connection,
            code: code.into(),
        }
    }

    pub fn name(&self) -> &str {
        self.connection.name()
    }
}

impl Connection {
    /// Checks what the user typed. A name starting with `-` would be read by
    /// `ssh` as an option.
    pub fn ssh(destination: &str) -> Option<Self> {
        let destination = destination.trim();
        let good = !destination.is_empty()
            && !destination.starts_with('-')
            && !destination.contains(|c: char| c.is_whitespace() || c.is_control());
        good.then(|| Self::Ssh {
            destination: destination.into(),
        })
    }

    pub fn name(&self) -> &str {
        match self {
            Self::ThisMachine => "This machine",
            Self::Wsl { distro } => distro,
            Self::Ssh { destination } => destination,
        }
    }

    pub fn kind(&self) -> &'static str {
        match self {
            Self::ThisMachine => "Local",
            Self::Wsl { .. } => "WSL",
            Self::Ssh { .. } => "SSH",
        }
    }

    /// Whether commands there go to a POSIX shell. Everything but Windows
    /// itself.
    pub(crate) fn has_shell(&self) -> bool {
        !(cfg!(windows) && *self == Self::ThisMachine)
    }

    /// Runs a POSIX shell script there. The script goes in as input, so
    /// nothing in it needs quoting for the shells on the way.
    pub(crate) fn run_script(&self, script: &str, limit: Duration) -> io::Result<Output> {
        command::run(self.shell(), script, limit)
    }

    /// Runs a short POSIX shell command there, leaving the input for it to
    /// read. The command passes through other shells, so it must do without
    /// quotes.
    pub(crate) fn run_command(
        &self,
        shell_command: &str,
        input: impl Into<Vec<u8>>,
        limit: Duration,
    ) -> io::Result<Output> {
        command::run(self.command(shell_command), input, limit)
    }

    /// As [`Self::run_command`], but leaves the caller to talk to it.
    pub(crate) fn start_command(&self, shell_command: &str) -> io::Result<Child> {
        command::spawn(self.command(shell_command))
    }

    fn command(&self, shell_command: &str) -> Command {
        debug_assert!(!shell_command.contains(['\'', '"']), "{shell_command}");
        let mut command = self.shell();
        match self {
            // Joined into one line for the login shell there.
            Self::Ssh { .. } => command.arg(format!("-c '{shell_command}'")),
            _ => command.args(["-c", shell_command]),
        };
        command
    }

    fn shell(&self) -> Command {
        match self {
            Self::ThisMachine => Command::new("sh"),
            Self::Wsl { distro } => {
                let mut command = wsl::command();
                command.args(["--distribution", distro, "--cd", "~", "--exec", "sh"]);
                command
            }
            Self::Ssh { destination } => {
                let mut command = Command::new("ssh");
                // Fail instead of asking for a password or about a host key:
                // there is nowhere to answer.
                command
                    .args(["-T", "-o", "BatchMode=yes", "-o", "ConnectTimeout=10"])
                    // Notice a host that has gone, even in the middle of a sync.
                    .args([
                        "-o",
                        "ServerAliveInterval=15",
                        "-o",
                        "ServerAliveCountMax=4",
                    ])
                    .arg("--")
                    .args([destination, "sh"]);
                command
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ssh_names_cannot_be_options() {
        for bad in ["", "  ", "-oProxyCommand=calc", "a b", "a\nb"] {
            assert_eq!(Connection::ssh(bad), None, "{bad:?}");
        }
        assert_eq!(Connection::ssh(" you@mini ").unwrap().name(), "you@mini");
    }
}
