//! Doing a task on a host, with the vault wherever it is. Everything between
//! the two goes through this machine, so they never have to reach each other.

use std::{
    io::{self, BufReader, BufWriter},
    process::{Child, ChildStdin, ChildStdout, ExitStatus},
    sync::mpsc::Receiver,
    thread,
    time::{Duration, Instant},
};

use carryon_core::{
    claude::ClaudeHome,
    store::{FolderStore, Store},
    sync::Progress,
};
use carryon_helper::{
    Answer, Job, OTHER_VERSION, PROTOCOL, Task, frame,
    remote_store::{RemoteStore, relay},
    work,
};

use crate::{Connection, Host, VaultPlace, command};

/// How long a helper gets to end once nobody is talking to it.
const ENDING: Duration = Duration::from_secs(5);

#[derive(Debug, thiserror::Error)]
pub enum SyncError {
    #[error("choose the code folder for {0} first")]
    NoCodeFolder(String),
    #[error("{0} doesn't have the helper. Open {0} under Hosts to install it")]
    NoHelper(String),
    /// Either may be the older one. The host's page says which.
    #[error(
        "the helper on {0} doesn't match this version of Carryon. Open {0} under Hosts to update it"
    )]
    OtherVersion(String),
    #[error("lost {name}: {reason}")]
    Lost { name: String, reason: String },
    #[error("{0}")]
    Failed(String),
}

/// Does `task` on `host`, telling `progress` how far it is. Blocks until it is
/// done.
pub fn run(
    host: &Host,
    vault: &VaultPlace,
    task: Task,
    progress: Progress<'_>,
) -> Result<Answer, SyncError> {
    if host.code.is_empty() {
        return Err(SyncError::NoCodeFolder(host.name().into()));
    }
    if vault.host == Connection::ThisMachine {
        let store = FolderStore::new(work::expand(&vault.path));
        return run_with(host, &store, task, progress);
    }
    let folder = vault.path.clone();
    let (helper, input, output) = Helper::start(&vault.host, &Job::Vault { folder })?;
    let store = RemoteStore::new(input, output);
    // Finds out here whether it works, while it is clear which host is at fault.
    if store.contains("vault.json").is_err() {
        drop(store);
        return Err(helper.why_it_ended());
    }
    run_with(host, &store, task, progress)
}

fn run_with(
    host: &Host,
    store: &dyn Store,
    task: Task,
    progress: Progress<'_>,
) -> Result<Answer, SyncError> {
    let code = host.code.clone();
    if host.connection == Connection::ThisMachine {
        let claude = ClaudeHome::find()
            .ok_or_else(|| SyncError::Failed("this user has no home folder".into()))?;
        return work::run(&claude, &code, &task, store, progress)
            .map_err(|e| SyncError::Failed(e.to_string()));
    }
    let (helper, mut input, mut output) = Helper::start(
        &host.connection,
        &Job::Work {
            code,
            task,
            progress: true,
        },
    )?;
    let result = relay(store, &mut input, &mut output, progress);
    drop((input, output));
    match result {
        Ok(result) => result.map_err(SyncError::Failed),
        Err(_) => Err(helper.why_it_ended()),
    }
}

/// A helper running on a host. It ends when its input closes, so drop its
/// pipes before this.
struct Helper {
    name: String,
    child: Child,
    errors: Receiver<String>,
}

type Pipes = (Helper, BufReader<ChildStdout>, BufWriter<ChildStdin>);

impl Helper {
    fn start(connection: &Connection, job: &Job) -> Result<Pipes, SyncError> {
        let name = connection.name().to_string();
        let lost = |e: io::Error| SyncError::Lost {
            name: connection.name().into(),
            reason: e.to_string(),
        };
        let command = format!("exec ~/.carryon/bin/carryon-helper serve {PROTOCOL}");
        let mut child = connection.start_command(&command).map_err(lost)?;
        let errors = command::read_all(child.stderr.take());
        let pipes = child.stdout.take().zip(child.stdin.take());
        let helper = Self {
            name,
            child,
            errors,
        };
        let (input, output) = pipes.ok_or_else(|| lost(io::ErrorKind::BrokenPipe.into()))?;
        let mut output = BufWriter::new(output);
        if frame::write(&mut output, job, &[]).is_err() {
            drop(output);
            return Err(helper.why_it_ended());
        }
        Ok((helper, BufReader::new(input), output))
    }

    fn why_it_ended(mut self) -> SyncError {
        let status = self.wait();
        let errors = self.errors.recv_timeout(ENDING).unwrap_or_default();
        explain(&self.name, status, &errors)
    }

    /// Its exit status, or `None` if it had to be stopped.
    fn wait(&mut self) -> Option<ExitStatus> {
        let deadline = Instant::now() + ENDING;
        while Instant::now() < deadline {
            if let Ok(Some(status)) = self.child.try_wait() {
                return Some(status);
            }
            thread::sleep(Duration::from_millis(5));
        }
        // It may have ended just now, which is as good.
        let _ = self.child.kill();
        let _ = self.child.wait();
        None
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        self.wait();
    }
}

fn explain(name: &str, status: Option<ExitStatus>, errors: &str) -> SyncError {
    // What a shell says when there is no such program.
    if status.and_then(|status| status.code()) == Some(127) {
        return SyncError::NoHelper(name.into());
    }
    if errors.contains(OTHER_VERSION) {
        return SyncError::OtherVersion(name.into());
    }
    let last = errors.trim().lines().next_back();
    SyncError::Lost {
        name: name.into(),
        reason: last.unwrap_or("the connection closed").trim().into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_helper_that_ends_early_says_what_to_do() {
        let explain = |errors: &str| explain("mini", None, errors).to_string();
        let other = explain("the helper here is for another version of Carryon\n");
        assert!(other.contains("Open mini under Hosts to update it"));
        assert_eq!(explain("Welcome\nno route\n"), "lost mini: no route");
        assert_eq!(explain(""), "lost mini: the connection closed");
    }
}
