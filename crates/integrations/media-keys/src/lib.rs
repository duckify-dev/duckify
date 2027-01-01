//! Medijski tasteri i sistemski "Now Playing" iza `MediaControls` porta.
//!
//! Odgovornost:
//! - [`SystemMediaControls`]: `domain::ports::MediaControls` preko `souvlaki` (SMTC na
//!   Windows-u, Now Playing / Control Center na macOS-u) i preko sopstvenog MPRIS servisa
//!   na Linuxu. Sistemski objekat živi u sopstvenoj niti, pa je adapter `Send` svuda.
//! - [`NoopMediaControls`]: kad OS integracija nije dostupna ili je isključena.
//! - [`now_playing_info`]: pravi [`NowPlayingInfo`] iz domenske [`Track`].
//!
//! Šta NE radi: ne zna za plejer ni stanje aplikacije. Pritiske tastera samo prevodi u
//! [`MediaKey`] i predaje callback-u iz `attach`; aplikacioni sloj ih pretvara u komande.
//!
//! # Šta Shell mora da uradi
//!
//! - **macOS**: komande sa tastera i iz Control Center-a stižu preko `MPRemoteCommandCenter`,
//!   koji ih isporučuje na **glavnu nit**. Glavna nit mora da vrti `NSApplication` run loop
//!   (GPUI to radi čim se pokrene prozor/aplikacija). Bez toga `set_metadata` radi, ali
//!   tasteri ne stižu. Prozor ne mora da bude otvoren. Zato napravi
//!   [`SystemMediaControls`] *posle* pokretanja GPUI aplikacije (ili pre, ali pozovi
//!   `attach` tek kad run loop krene) i drži ga živog dok aplikacija radi.
//!   `hwnd` se ignoriše.
//! - **Windows**: SMTC traži prozor. Shell prosledi `HWND` glavnog prozora kao
//!   `SystemConfig::hwnd` (vrednost pokazivača kao `usize`, npr. iz `raw-window-handle`).
//!   Bez prozora pravljenje vraća grešku; tada koristi [`NoopMediaControls`].
//! - **Linux**: servis se registruje na D-Bus kao `org.mpris.MediaPlayer2.<dbus_name>`.
//!   `SystemConfig::raise` otvara prozor kad korisnik klikne na plejer u sistemskom meniju. Ako nema session bus-a, pravljenje vraća grešku.
//!
//! Callback iz `attach` se zove iz niti OS integracije (na macOS-u glavne niti): neka samo
//! pošalje poruku (npr. `AppHandle` komandu ili kanal) i odmah se vrati.

#[cfg(target_os = "linux")]
mod mpris;
#[cfg(not(target_os = "linux"))]
mod souvlaki_controls;
mod worker;

#[cfg(not(target_os = "linux"))]
pub use souvlaki_controls::{map_event, DEFAULT_SEEK_STEP};
pub use worker::{SystemConfig, SystemMediaControls};

use duckify_domain::ports::{MediaControls, MediaKey, NowPlayingInfo, PlaybackStatus};
use duckify_domain::{best_image, SystemError, Track};

/// Najmanja širina omota koju tražimo za "Now Playing".
const COVER_MIN_WIDTH: u32 = 300;

/// `MediaControls` koji ništa ne radi (platforma bez podrške, testovi, `--no-media-keys`).
#[derive(Debug, Default)]
pub struct NoopMediaControls;

impl MediaControls for NoopMediaControls {
    fn attach(&mut self, _on_key: Box<dyn Fn(MediaKey) + Send + Sync>) -> Result<(), SystemError> {
        Ok(())
    }

    fn set_metadata(&mut self, _info: &NowPlayingInfo) -> Result<(), SystemError> {
        Ok(())
    }

    fn set_status(&mut self, _status: PlaybackStatus) -> Result<(), SystemError> {
        Ok(())
    }
}

/// Pravi pravu OS integraciju, a ako ne uspe, vraća [`NoopMediaControls`] i beleži upozorenje.
pub fn system_or_noop(config: SystemConfig) -> Box<dyn MediaControls> {
    match SystemMediaControls::new(config) {
        Ok(c) => Box::new(c),
        Err(e) => {
            tracing::warn!(error = %e, "media keys unavailable");
            Box::new(NoopMediaControls)
        }
    }
}

/// Postavi metapodatke pesme na zadati `MediaControls` (skraćenica za čest slučaj).
pub fn show_track(controls: &mut dyn MediaControls, track: &Track) -> Result<(), SystemError> {
    controls.set_metadata(&now_playing_info(track))
}

/// Metapodaci za OS iz domenske pesme: naslov, izvođači ("A, B"), album, omot ≥ 300 px.
pub fn now_playing_info(track: &Track) -> NowPlayingInfo {
    NowPlayingInfo {
        title: track.name.clone(),
        artist: track.artist_names(),
        album: track.album.as_ref().map(|a| a.name.clone()),
        cover_url: track
            .album
            .as_ref()
            .and_then(|a| best_image(&a.images, COVER_MIN_WIDTH))
            .map(|i| i.url.clone()),
        duration: (!track.duration.is_zero()).then_some(track.duration),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use duckify_domain::testing::fake_track;
    use duckify_domain::Image;
    use std::time::Duration;

    #[test]
    fn pesma_u_now_playing() {
        let mut t = fake_track("t1", "Pesma", "Izvođač", "Album");
        if let Some(a) = t.album.as_mut() {
            a.images = vec![
                Image {
                    url: "mala".into(),
                    width: Some(64),
                    height: Some(64),
                },
                Image {
                    url: "srednja".into(),
                    width: Some(300),
                    height: Some(300),
                },
                Image {
                    url: "velika".into(),
                    width: Some(640),
                    height: Some(640),
                },
            ];
        }
        let info = now_playing_info(&t);
        assert_eq!(info.title, "Pesma");
        assert_eq!(info.artist, "Izvođač");
        assert_eq!(info.album.as_deref(), Some("Album"));
        assert_eq!(info.cover_url.as_deref(), Some("srednja"));
        assert_eq!(info.duration, Some(Duration::from_secs(180)));
    }
}
