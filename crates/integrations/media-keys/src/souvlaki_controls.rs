//! macOS i Windows preko `souvlaki`: prevođenje između domenskih i `souvlaki` tipova.

use crate::worker::{KeyHandler, OsControls, SystemConfig};
use duckify_domain::ports::{MediaKey, NowPlayingInfo, PlaybackStatus};
use souvlaki::{MediaControlEvent, MediaMetadata, MediaPlayback, MediaPosition, SeekDirection};
use std::time::Duration;

/// Korak premotavanja kad OS kaže samo "napred/nazad" bez iznosa.
pub const DEFAULT_SEEK_STEP: Duration = Duration::from_secs(10);

pub(crate) fn connect(config: &SystemConfig) -> Result<souvlaki::MediaControls, String> {
    let hwnd = config.hwnd.map(|h| h as *mut std::ffi::c_void);
    souvlaki::MediaControls::new(souvlaki::PlatformConfig {
        display_name: &config.display_name,
        dbus_name: &config.dbus_name,
        hwnd,
    })
    .map_err(|e| format!("{e:?}"))
}

impl OsControls for souvlaki::MediaControls {
    fn attach(&mut self, on_key: KeyHandler) -> Result<(), String> {
        let handler = move |event: MediaControlEvent| {
            if let Some(key) = map_event(&event) {
                on_key(key);
            } else {
                tracing::debug!(?event, "unsupported media event");
            }
        };
        souvlaki::MediaControls::attach(self, handler).map_err(|e| format!("{e:?}"))
    }

    fn set_metadata(&mut self, info: &NowPlayingInfo) -> Result<(), String> {
        souvlaki::MediaControls::set_metadata(self, to_metadata(info)).map_err(|e| format!("{e:?}"))
    }

    fn set_playback(&mut self, status: PlaybackStatus) -> Result<(), String> {
        souvlaki::MediaControls::set_playback(self, to_playback(status))
            .map_err(|e| format!("{e:?}"))
    }
}

/// Prevodi događaj iz OS-a u [`MediaKey`]. Događaji koje ne podržavamo (jačina,
/// shuffle, URI, raise, quit) daju `None`.
pub fn map_event(event: &MediaControlEvent) -> Option<MediaKey> {
    Some(match event {
        MediaControlEvent::Play => MediaKey::Play,
        MediaControlEvent::Pause => MediaKey::Pause,
        MediaControlEvent::Toggle => MediaKey::Toggle,
        MediaControlEvent::Stop => MediaKey::Stop,
        MediaControlEvent::Next => MediaKey::Next,
        MediaControlEvent::Previous => MediaKey::Previous,
        MediaControlEvent::Seek(dir) => MediaKey::SeekBy {
            forward: *dir == SeekDirection::Forward,
            by: DEFAULT_SEEK_STEP,
        },
        MediaControlEvent::SeekBy(dir, by) => MediaKey::SeekBy {
            forward: *dir == SeekDirection::Forward,
            by: *by,
        },
        MediaControlEvent::SetPosition(MediaPosition(p)) => MediaKey::SetPosition(*p),
        _ => return None,
    })
}

pub(crate) fn to_metadata(info: &NowPlayingInfo) -> MediaMetadata<'_> {
    MediaMetadata {
        title: Some(info.title.as_str()),
        artist: (!info.artist.is_empty()).then_some(info.artist.as_str()),
        album: info.album.as_deref(),
        cover_url: info.cover_url.as_deref(),
        duration: info.duration,
    }
}

pub(crate) fn to_playback(status: PlaybackStatus) -> MediaPlayback {
    match status {
        PlaybackStatus::Playing { position } => MediaPlayback::Playing {
            progress: Some(MediaPosition(position)),
        },
        PlaybackStatus::Paused { position } => MediaPlayback::Paused {
            progress: Some(MediaPosition(position)),
        },
        PlaybackStatus::Stopped => MediaPlayback::Stopped,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tasteri_se_prevode() {
        assert_eq!(
            map_event(&MediaControlEvent::Toggle),
            Some(MediaKey::Toggle)
        );
        assert_eq!(map_event(&MediaControlEvent::Next), Some(MediaKey::Next));
        assert_eq!(
            map_event(&MediaControlEvent::Seek(SeekDirection::Backward)),
            Some(MediaKey::SeekBy {
                forward: false,
                by: DEFAULT_SEEK_STEP
            })
        );
        assert_eq!(
            map_event(&MediaControlEvent::SeekBy(
                SeekDirection::Forward,
                Duration::from_secs(5)
            )),
            Some(MediaKey::SeekBy {
                forward: true,
                by: Duration::from_secs(5)
            })
        );
        assert_eq!(
            map_event(&MediaControlEvent::SetPosition(MediaPosition(
                Duration::from_secs(42)
            ))),
            Some(MediaKey::SetPosition(Duration::from_secs(42)))
        );
        assert_eq!(map_event(&MediaControlEvent::SetVolume(0.5)), None);
        assert_eq!(map_event(&MediaControlEvent::Quit), None);
    }

    #[test]
    fn metapodaci_i_status_za_os() {
        let info = NowPlayingInfo {
            title: "A".into(),
            artist: String::new(),
            album: None,
            cover_url: None,
            duration: None,
        };
        let m = to_metadata(&info);
        assert_eq!(m.title, Some("A"));
        assert_eq!(m.artist, None);
        let pos = Duration::from_secs(3);
        assert_eq!(
            to_playback(PlaybackStatus::Paused { position: pos }),
            MediaPlayback::Paused {
                progress: Some(MediaPosition(pos))
            }
        );
        assert_eq!(to_playback(PlaybackStatus::Stopped), MediaPlayback::Stopped);
    }
}
