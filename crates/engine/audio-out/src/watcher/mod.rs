//! Praćenje promena izlaznog uređaja (trait `DeviceWatcher` je u domain-u).
//!
//! - macOS: CoreAudio listener na `kAudioHardwarePropertyDefaultOutputDevice`
//!   (događaj stiže odmah, bez prozivanja).
//! - Linux: the sound server tells (`crate::linux`).
//! - Ostale platforme: `PollingWatcher` proziva cpal podrazumevani uređaj.

#[cfg(target_os = "macos")]
mod macos;
mod polling;

#[cfg(target_os = "macos")]
pub use macos::CoreAudioWatcher;
#[cfg(target_os = "macos")]
pub(crate) use macos::RateWatch;
pub use polling::PollingWatcher;

use duckify_domain::ports::DeviceWatcher;

/// Najbolji watcher za trenutnu platformu.
pub fn platform_watcher() -> Box<dyn DeviceWatcher> {
    #[cfg(target_os = "macos")]
    {
        Box::new(CoreAudioWatcher::new())
    }
    #[cfg(target_os = "linux")]
    {
        Box::new(crate::linux::ServerWatcher::default())
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        Box::new(PollingWatcher::cpal_default())
    }
}
