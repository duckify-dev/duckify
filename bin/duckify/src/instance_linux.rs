//! One Duckify per user on Linux: starting it again shows the window of the one that runs.

use std::io::{self, Read, Write};
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixListener, UnixStream};
use std::thread;
use std::time::Duration;
use tokio::sync::mpsc;

const SHOW: &[u8] = b"show";
/// Both sides only pass one word.
const PATIENCE: Duration = Duration::from_secs(1);

/// Asks the running Duckify to show its window.
pub(crate) type ShowWindow = mpsc::UnboundedSender<()>;

/// Returns `None` when another Duckify already runs. It is asked to show its window
/// first, if this one is to `show` it.
pub(crate) fn acquire(show: bool) -> io::Result<Option<(ShowWindow, mpsc::UnboundedReceiver<()>)>> {
    // `/run/user/<id>`, so every user has their own.
    let session = std::env::var_os("XDG_RUNTIME_DIR").unwrap_or_default();
    acquire_named(&format!("duckify{}", session.to_string_lossy()), show)
}

/// The socket has no file: its name is free as soon as the process ends, however it ends.
fn acquire_named(
    name: &str,
    show: bool,
) -> io::Result<Option<(ShowWindow, mpsc::UnboundedReceiver<()>)>> {
    let address = SocketAddr::from_abstract_name(name)?;
    let listener = match UnixListener::bind_addr(&address) {
        Ok(listener) => listener,
        Err(e) if e.kind() == io::ErrorKind::AddrInUse => {
            if show {
                let mut other = UnixStream::connect_addr(&address)?;
                other.set_write_timeout(Some(PATIENCE))?;
                other.write_all(SHOW)?;
            }
            return Ok(None);
        }
        Err(e) => return Err(e),
    };
    let (requests, receiver) = mpsc::unbounded_channel();
    let sender = requests.clone();
    thread::Builder::new()
        .name("duckify-activation".into())
        .spawn(move || {
            for other in listener.incoming() {
                let asked = other.is_ok_and(|o| asks_to_show(&o));
                if asked && sender.send(()).is_err() {
                    break;
                }
            }
        })?;
    Ok(Some((requests, receiver)))
}

fn asks_to_show(mut other: &UnixStream) -> bool {
    let mut word = [0; SHOW.len()];
    other.set_read_timeout(Some(PATIENCE)).is_ok()
        && other.read_exact(&mut word).is_ok()
        && word == SHOW
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_second_one_shows_the_window_of_the_first() {
        let name = format!("duckify-test-{}", std::process::id());
        let (_, mut requests) = acquire_named(&name, true).unwrap().unwrap();
        assert!(acquire_named(&name, false).unwrap().is_none());
        assert!(acquire_named(&name, true).unwrap().is_none());
        assert_eq!(requests.blocking_recv(), Some(()));
        assert!(requests.try_recv().is_err(), "the quiet one asked nothing");
    }
}
