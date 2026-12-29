//! Finding this machine's WSL distros.

use std::{io, process::Command, time::Duration};

use crate::command;

pub(crate) fn command() -> Command {
    let mut command = Command::new("wsl.exe");
    // Its own messages are UTF-16 otherwise.
    command.env("WSL_UTF8", "1");
    command
}

/// The names of the installed distros. Empty where there is no WSL.
pub fn distros() -> io::Result<Vec<String>> {
    if !cfg!(windows) {
        return Ok(Vec::new());
    }
    let mut list = command();
    list.args(["--list", "--quiet"]);
    match command::run(list, "", Duration::from_secs(15)) {
        // It fails when WSL is there with no distros.
        Ok(output) if output.status.success() => Ok(parse(&output.stdout)),
        Ok(_) => Ok(Vec::new()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}

/// Whether `distro` is running. Asking doesn't start it, and almost anything
/// else would.
pub fn is_running(distro: &str) -> bool {
    let mut list = command();
    list.args(["--list", "--running", "--quiet"]);
    // It fails when none are.
    command::run(list, "", Duration::from_secs(15)).is_ok_and(|output| {
        output.status.success() && parse(&output.stdout).iter().any(|name| name == distro)
    })
}

/// Docker Desktop's distros are its own machinery, not somewhere to work.
fn parse(list: &str) -> Vec<String> {
    list.lines()
        .map(str::trim)
        .filter(|name| !name.is_empty() && !name.starts_with("docker-desktop"))
        .map(Into::into)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn docker_is_hidden() {
        let list = "Ubuntu-24.04\r\nUbuntu\r\ndocker-desktop\r\n\r\n";
        assert_eq!(parse(list), ["Ubuntu-24.04", "Ubuntu"]);
    }
}
