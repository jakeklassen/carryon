//! One Carryon at a time for each settings folder. Starting it again shows
//! the one already running.

use std::{
    fs::{self, File, TryLockError},
    io,
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    path::Path,
    thread,
    time::Duration,
};

const LOCK: &str = "instance.lock";
/// Apart from the lock, since Windows lets no one else read a locked file.
const PORT: &str = "instance.port";

/// Held by the running Carryon. The OS lets go of it however the program ends.
pub struct Instance {
    _lock: File,
}

/// Becomes the running Carryon, or shows the one that is and returns `None`.
/// `show` is called each time another start asks for the window.
pub fn claim(folder: &Path, show: impl Fn() + Send + 'static) -> io::Result<Option<Instance>> {
    fs::create_dir_all(folder)?;
    let lock = File::create(folder.join(LOCK))?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => {
            show_running(folder)?;
            return Ok(None);
        }
        Err(TryLockError::Error(e)) => return Err(e),
    }
    // Only this machine can connect, and all a connection does is show the
    // window, so there is nothing to protect.
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    fs::write(folder.join(PORT), listener.local_addr()?.port().to_string())?;
    thread::spawn(move || {
        for connection in listener.incoming() {
            if connection.is_ok() {
                show();
            }
        }
    });
    Ok(Some(Instance { _lock: lock }))
}

fn show_running(folder: &Path) -> io::Result<()> {
    let port = fs::read_to_string(folder.join(PORT))?;
    let port: u16 = port.trim().parse().map_err(io::Error::other)?;
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    TcpStream::connect_timeout(&address, Duration::from_secs(2)).map(drop)
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;

    #[test]
    fn a_second_start_shows_the_first() {
        let folder = tempfile::tempdir().unwrap();
        let (sender, shown) = mpsc::channel();
        let first = claim(folder.path(), move || sender.send(()).unwrap()).unwrap();
        assert!(first.is_some());
        assert!(claim(folder.path(), || ()).unwrap().is_none());
        shown.recv_timeout(Duration::from_secs(5)).unwrap();

        drop(first);
        assert!(claim(folder.path(), || ()).unwrap().is_some());
    }
}
