//! Running a program with a time limit, and without a console window.

use std::{
    io::{self, Read, Write},
    process::{Child, Command, ExitStatus, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

#[derive(Debug)]
pub struct Output {
    pub status: ExitStatus,
    pub stdout: String,
    pub stderr: String,
}

/// Starts `command` with a pipe for each of its streams.
pub(crate) fn spawn(mut command: Command) -> io::Result<Child> {
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        std::os::windows::process::CommandExt::creation_flags(&mut command, CREATE_NO_WINDOW);
    }
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
}

/// Runs `command`, giving it `input`. It is killed after `limit`, which is an
/// error of kind [`io::ErrorKind::TimedOut`].
pub fn run(command: Command, input: impl Into<Vec<u8>>, limit: Duration) -> io::Result<Output> {
    let mut child = spawn(command)?;
    let deadline = Instant::now() + limit;

    // The pipes are served by threads so that neither side can block the
    // other. The threads end when the program does.
    if let Some(mut stdin) = child.stdin.take() {
        let input = input.into();
        // A program that exits without reading its input isn't an error here;
        // its status says what went wrong.
        thread::spawn(move || drop(stdin.write_all(&input)));
    }
    let stdout = read_all(child.stdout.take());
    let stderr = read_all(child.stderr.take());

    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            child.kill()?;
            child.wait()?;
            return Err(io::ErrorKind::TimedOut.into());
        }
        thread::sleep(Duration::from_millis(15));
    };
    // A program left behind by this one can hold the pipes open.
    let rest = || deadline.saturating_duration_since(Instant::now()) + Duration::from_secs(1);
    let timed_out = |_| io::Error::from(io::ErrorKind::TimedOut);
    Ok(Output {
        status,
        stdout: stdout.recv_timeout(rest()).map_err(timed_out)?,
        stderr: stderr.recv_timeout(rest()).map_err(timed_out)?,
    })
}

pub(crate) fn read_all(pipe: Option<impl Read + Send + 'static>) -> mpsc::Receiver<String> {
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(mut pipe) = pipe {
            // Whatever arrived before an error is still worth showing.
            let _ = pipe.read_to_end(&mut bytes);
        }
        let _ = sender.send(String::from_utf8_lossy(&bytes).into_owned());
    });
    receiver
}
