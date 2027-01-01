//! Opens Duckify when the user signs in to the computer.
//!
//! - macOS: a launch agent in `~/Library/LaunchAgents`.
//! - Windows: a value in the `Run` key of the user's registry.
//! - Linux: a file in `~/.config/autostart`.
//!
//! The entry in the system is the only record of the choice, so what Settings show is
//! always what will happen. The user can also turn it off in the system's own settings,
//! which leaves the entry in place ([`State::Blocked`]).
//!
//! Does NOT: start anything now, or decide what Duckify does when it starts this way
//! (that is up to the argument it is given).

#[cfg(any(target_os = "macos", test))]
mod agent;
#[cfg(any(target_os = "linux", test))]
mod desktop_entry;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(any(windows, test))]
mod run_value;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "linux")]
use linux as system;
#[cfg(target_os = "macos")]
use macos as system;
#[cfg(windows)]
use windows as system;

#[cfg(target_os = "macos")]
pub use macos::runs_already;

use std::io;
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum State {
    #[default]
    Off,
    On,
    /// Turned on here, but turned off in the system's settings.
    Blocked,
}

/// The entry that starts this copy of Duckify.
pub struct Autostart {
    program: PathBuf,
    argument: &'static str,
}

impl Autostart {
    /// `argument` is what Duckify gets when it is started this way. `None` = this copy
    /// cannot be started with the system. `package` is the file the user opens, if the
    /// running program is unpacked from it each time.
    pub fn new(argument: &'static str, package: Option<PathBuf>) -> Option<Self> {
        // Read now: after an update on Windows the running program has another name.
        let program = package.or_else(|| std::env::current_exe().ok())?;
        let possible =
            cfg!(any(target_os = "linux", target_os = "macos", windows)) && !temporary(&program);
        possible.then_some(Self { program, argument })
    }
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
impl Autostart {
    pub fn state(&self) -> State {
        system::state()
    }

    /// If the system's settings still say no after this, they are opened.
    pub fn set(&self, on: bool) -> io::Result<()> {
        if on {
            system::turn_on(&self.program, self.argument)
        } else {
            system::turn_off()
        }
    }

    /// Points the entry to this copy if the one it starts is gone, because the user
    /// moved Duckify. Another copy that is still there keeps it.
    pub fn repair(&self) {
        if system::state() == State::Off || system::program().is_some_and(|p| p.exists()) {
            return;
        }
        match system::write(&self.program, self.argument) {
            Ok(()) => tracing::info!("start with the system now opens this copy"),
            Err(e) => tracing::warn!(error = %e, "start with the system opens a missing copy"),
        }
    }

    /// Whether macOS may open Duckify again after a restart of the computer because it
    /// was open before. It would open it a second time, and with a window. Main thread
    /// only, once the interface runs.
    pub fn allow_relaunch(&self, allowed: bool) {
        #[cfg(target_os = "macos")]
        macos::allow_relaunch(allowed);
        #[cfg(not(target_os = "macos"))]
        let _ = allowed;
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
impl Autostart {
    pub fn state(&self) -> State {
        State::Off
    }

    pub fn set(&self, _: bool) -> io::Result<()> {
        let _ = (&self.program, self.argument);
        Err(io::ErrorKind::Unsupported.into())
    }

    pub fn repair(&self) {}

    pub fn allow_relaunch(&self, _: bool) {}
}

/// Opened straight from the DMG, or by macOS from a temporary read-only copy: the
/// program will not be there the next time.
fn temporary(program: &std::path::Path) -> bool {
    program.starts_with("/Volumes")
        || program
            .components()
            .any(|c| c.as_os_str() == "AppTranslocation")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn a_temporary_copy_is_not_offered() {
        let is = |p: &str| temporary(Path::new(p));
        assert!(!is("/Applications/Duckify.app/Contents/MacOS/Duckify"));
        assert!(is("/Volumes/Duckify/Duckify.app/Contents/MacOS/Duckify"));
        assert!(is(
            "/private/var/folders/x/AppTranslocation/1/d/Duckify.app/Contents/MacOS/Duckify"
        ));
    }
}
