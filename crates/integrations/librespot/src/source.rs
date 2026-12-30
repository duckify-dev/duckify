//! `TrackSource`: od ID-ja pesme do dekodiranog toka.

use crate::config::Bitrate;
use crate::refusal::Refusals;
use crate::session::SessionManager;
use crate::stream::LibrespotPcm;
use crate::subfile::Subfile;
use duckify_domain::ports::{PcmStream, TrackSource};
use duckify_domain::{SourceError, TrackId};
use librespot_audio::{AudioDecrypt, AudioFile};
use librespot_core::audio_key::{AudioKey, AudioKeyError};
use librespot_core::{FileId, Session, SpotifyId, SpotifyUri};
use librespot_metadata::audio::{AudioFileFormat, AudioFiles, AudioItem};
use librespot_playback::decoder::{AudioDecoder, SymphoniaDecoder};
use std::sync::Arc;
use std::time::Duration;
use symphonia::core::probe::Hint;

/// Spotify Ogg fajlovi imaju sopstveno zaglavlje od ovoliko bajtova.
const SPOTIFY_OGG_HEADER_END: u64 = 0xa7;
/// Spotify sometimes refuses a key and gives it a moment later.
const KEY_RETRY_AFTER: Duration = Duration::from_secs(1);

pub struct LibrespotSource {
    sessions: Arc<SessionManager>,
    bitrate: Bitrate,
    runtime: tokio::runtime::Handle,
    refusals: Refusals,
}

impl LibrespotSource {
    pub(crate) fn new(
        sessions: Arc<SessionManager>,
        bitrate: Bitrate,
        runtime: tokio::runtime::Handle,
    ) -> Self {
        Self {
            sessions,
            bitrate,
            runtime,
            refusals: Refusals::default(),
        }
    }
}

impl TrackSource for LibrespotSource {
    fn open(&self, id: &TrackId) -> Result<Box<dyn PcmStream>, SourceError> {
        if tokio::runtime::Handle::try_current().is_ok() {
            return Err(SourceError::Other(
                "TrackSource::open ne sme da se zove iz tokio niti".into(),
            ));
        }
        let _span = tracing::info_span!("librespot_open", track = %id).entered();
        let stream =
            self.runtime
                .block_on(load(&self.sessions, &self.refusals, self.bitrate, id))?;
        Ok(Box::new(stream))
    }
}

/// Redosled formata po želji, za dati kvalitet.
fn preferred_formats(b: Bitrate) -> [AudioFileFormat; 7] {
    use AudioFileFormat as F;
    match b {
        Bitrate::B96 => [
            F::OGG_VORBIS_96,
            F::MP3_96,
            F::OGG_VORBIS_160,
            F::MP3_160,
            F::MP3_256,
            F::OGG_VORBIS_320,
            F::MP3_320,
        ],
        Bitrate::B160 => [
            F::OGG_VORBIS_160,
            F::MP3_160,
            F::OGG_VORBIS_96,
            F::MP3_96,
            F::MP3_256,
            F::OGG_VORBIS_320,
            F::MP3_320,
        ],
        Bitrate::B320 => [
            F::OGG_VORBIS_320,
            F::MP3_320,
            F::MP3_256,
            F::OGG_VORBIS_160,
            F::MP3_160,
            F::OGG_VORBIS_96,
            F::MP3_96,
        ],
    }
}

/// Opis formata za prikaz u traci.
fn quality_label(f: AudioFileFormat) -> String {
    use AudioFileFormat as F;
    let s = match f {
        F::OGG_VORBIS_96 => "Ogg Vorbis · 96 kbps",
        F::OGG_VORBIS_160 => "Ogg Vorbis · 160 kbps",
        F::OGG_VORBIS_320 => "Ogg Vorbis · 320 kbps",
        F::MP3_96 => "MP3 · 96 kbps",
        F::MP3_160 | F::MP3_160_ENC => "MP3 · 160 kbps",
        F::MP3_256 => "MP3 · 256 kbps",
        F::MP3_320 => "MP3 · 320 kbps",
        F::AAC_24 => "AAC · 24 kbps",
        F::AAC_48 => "AAC · 48 kbps",
        F::AAC_160 => "AAC · 160 kbps",
        F::AAC_320 => "AAC · 320 kbps",
        F::MP4_128 => "AAC · 128 kbps",
        F::FLAC_FLAC => "FLAC · lossless",
        _ => return format!("{f:?}"),
    };
    s.to_string()
}

/// Približan protok (bajtova u sekundi) za planiranje preuzimanja.
fn bytes_per_second(f: AudioFileFormat) -> usize {
    use AudioFileFormat as F;
    let kbps: f32 = match f {
        F::OGG_VORBIS_96 | F::MP3_96 => 12.,
        F::OGG_VORBIS_160 | F::MP3_160 | F::MP3_160_ENC | F::AAC_160 => 20.,
        F::MP3_256 => 32.,
        F::MP4_128 => 16.,
        _ => 40.,
    };
    (kbps * 1024.).ceil() as usize
}

async fn audio_item(session: &Session, uri: SpotifyUri) -> Result<AudioItem, SourceError> {
    let item = AudioItem::get_file(session, uri)
        .await
        .map_err(|e| SourceError::Network(e.to_string()))?;
    if let Err(e) = &item.availability {
        return Err(SourceError::Unavailable(e.to_string()));
    }
    if !item.files.is_empty() {
        return Ok(item);
    }
    // Pesma nije dostupna u ovoj zemlji, ali možda postoji ista sa drugim ID-jem.
    if let Some(alts) = item.alternatives.clone() {
        for alt in alts.0 {
            if let Ok(a) = AudioItem::get_file(session, alt).await {
                if a.availability.is_ok() && !a.files.is_empty() {
                    return Ok(a);
                }
            }
        }
    }
    Err(SourceError::Unavailable("no files available".into()))
}

fn is_refusal(e: &librespot_core::Error) -> bool {
    matches!(
        e.error.downcast_ref::<AudioKeyError>(),
        Some(AudioKeyError::AesKey)
    )
}

/// Asks once more after a refusal, unless this account is known to get no keys.
async fn audio_key(
    session: &Session,
    refusals: &Refusals,
    track: SpotifyId,
    file: FileId,
) -> Result<AudioKey, librespot_core::Error> {
    let first = session.audio_key().request(track, file).await;
    match first {
        Err(e) if is_refusal(&e) && !refusals.whole_account(&session.username()) => {
            tokio::time::sleep(KEY_RETRY_AFTER).await;
            session.audio_key().request(track, file).await
        }
        other => other,
    }
}

async fn load(
    sessions: &SessionManager,
    refusals: &Refusals,
    bitrate: Bitrate,
    id: &TrackId,
) -> Result<LibrespotPcm, SourceError> {
    let episode = id.is_episode();
    let bare = id.episode_id().unwrap_or(id.as_str());
    let spotify_id = SpotifyId::from_base62(bare).map_err(|_| SourceError::NotFound)?;
    let session = sessions.get().await?;
    let uri = if episode {
        SpotifyUri::Episode { id: spotify_id }
    } else {
        SpotifyUri::Track { id: spotify_id }
    };
    let item = audio_item(&session, uri).await?;
    let audio_track_id = match &item.track_id {
        SpotifyUri::Track { id } | SpotifyUri::Episode { id } => *id,
        _ => {
            return Err(SourceError::Other(
                "Spotify returned a non-track audio item for a track request".into(),
            ));
        }
    };
    if audio_track_id != spotify_id {
        tracing::info!(
            requested_track = %spotify_id,
            alternative_track = %audio_track_id,
            "using an alternative Spotify track ID"
        );
    }
    let (format, file_id) = preferred_formats(bitrate)
        .into_iter()
        .find_map(|f| item.files.get(&f).map(|fid| (f, *fid)))
        .ok_or_else(|| SourceError::Unavailable("no supported format".into()))?;

    let encrypted = AudioFile::open(&session, file_id, bytes_per_second(format))
        .await
        .map_err(|e| SourceError::Network(e.to_string()))?;
    let controller = encrypted
        .get_stream_loader_controller()
        .map_err(|e| SourceError::Other(e.to_string()))?;
    let key = match audio_key(&session, refusals, audio_track_id, file_id).await {
        Ok(key) => {
            refusals.got_key(&session.username());
            Some(key)
        }
        // Many episodes are not encrypted and have no key. The decoder refuses one that
        // is. It says nothing about the account, which may still play songs.
        Err(error) if episode && is_refusal(&error) => {
            tracing::info!(%id, "no key for the episode, opening it as it is");
            None
        }
        Err(error) => {
            if is_refusal(&error) {
                let account = session.username();
                refusals.refused(&account, id);
                let whole_account = refusals.whole_account(&account);
                tracing::error!(
                    requested_track = %spotify_id,
                    key_track = %audio_track_id,
                    format = ?format,
                    file_id = ?file_id,
                    country = %session.country(),
                    account_type = session
                        .get_user_attribute("type")
                        .unwrap_or_else(|| "unknown".to_string()),
                    whole_account,
                    error = %error,
                    "Spotify rejected the audio-key request; refusing to decode encrypted audio"
                );
                if whole_account {
                    return Err(SourceError::AccountRefused);
                }
                return Err(SourceError::AccessDenied(format!(
                    "Spotify refused the audio decryption key ({error})"
                )));
            }

            tracing::error!(
                requested_track = %spotify_id,
                key_track = %audio_track_id,
                format = ?format,
                file_id = ?file_id,
                error = %error,
                "Spotify audio-key request failed; refusing to decode encrypted audio"
            );
            return Err(SourceError::Network(format!(
                "Spotify audio-key request failed: {error}"
            )));
        }
    };
    let decrypted = AudioDecrypt::new(key, encrypted);
    let offset = if AudioFiles::is_ogg_vorbis(format) {
        SPOTIFY_OGG_HEADER_END
    } else {
        0
    };
    let len = controller.len() as u64;

    // Otvaranje dekodera čita fajl (blokirajuće): radi se van async konteksta.
    let decoder = tokio::task::spawn_blocking(move || {
        let file =
            Subfile::new(decrypted, offset, len).map_err(|e| SourceError::Decode(e.to_string()))?;
        let mut hint = Hint::new();
        if let Some(mime) = AudioFiles::mime_type(format) {
            hint.mime_type(mime);
        }
        let mut d =
            SymphoniaDecoder::new(file, hint).map_err(|e| SourceError::Decode(e.to_string()))?;
        d.seek(0).map_err(|e| SourceError::Decode(e.to_string()))?;
        Ok::<_, SourceError>(d)
    })
    .await
    .map_err(|e| SourceError::Other(e.to_string()))??;
    controller.set_stream_mode();

    tracing::info!(name = %item.name, ms = item.duration_ms, "track opened");
    Ok(LibrespotPcm::new(
        Box::new(decoder),
        controller,
        Duration::from_millis(u64::from(item.duration_ms)),
        quality_label(format),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quality_label_names_codec_and_bitrate() {
        assert_eq!(
            quality_label(AudioFileFormat::OGG_VORBIS_320),
            "Ogg Vorbis · 320 kbps"
        );
        assert_eq!(quality_label(AudioFileFormat::MP3_160), "MP3 · 160 kbps");
    }

    #[test]
    fn prefers_requested_bitrate() {
        assert_eq!(
            preferred_formats(Bitrate::B320)[0],
            AudioFileFormat::OGG_VORBIS_320
        );
        assert_eq!(
            preferred_formats(Bitrate::B96)[0],
            AudioFileFormat::OGG_VORBIS_96
        );
        assert_eq!(bytes_per_second(AudioFileFormat::OGG_VORBIS_320), 40 * 1024);
    }
}
