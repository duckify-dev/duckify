//! The system's own window for sharing a link.
//!
//! - macOS: the share menu (AirDrop, Messages, Mail...).
//! - Windows: the share window.
//!
//! Does NOT: decide what is shared or build the link, copy it, or know what the user
//! did with it.

#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "macos")]
use macos as system;
#[cfg(windows)]
use windows as system;

pub use raw_window_handle::RawWindowHandle;

/// Whether this system has such a window.
pub const AVAILABLE: bool = cfg!(any(target_os = "macos", windows));

#[derive(Debug, thiserror::Error)]
pub enum ShareError {
    #[error("sharing is not available on this computer")]
    Unavailable,
    #[error("{0}")]
    System(String),
}

pub struct Link<'a> {
    /// Shown above the link where the system does not read it from the page itself.
    pub title: &'a str,
    pub url: &'a str,
}

/// Opens it over `window`. `at` is the point it belongs to, in logical pixels from the
/// window's top left corner; Windows chooses the place itself.
///
/// Main thread only. The system may run its own event loop meanwhile, so nothing that
/// handling an event needs may be borrowed.
pub fn show(window: RawWindowHandle, at: (f32, f32), link: &Link) -> Result<(), ShareError> {
    #[cfg(any(target_os = "macos", windows))]
    return system::show(window, at, link);
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = (window, at, link.title, link.url);
        Err(ShareError::Unavailable)
    }
}
