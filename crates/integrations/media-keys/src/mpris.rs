//! Linux: Duckify as an MPRIS player on the session D-Bus. The desktop's media controls,
//! the lock screen, media keys and `playerctl` all use it.

use crate::worker::{KeyHandler, OsControls, SystemConfig};
use duckify_domain::ports::{MediaKey, NowPlayingInfo, PlaybackStatus};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use zbus::object_server::{InterfaceRef, SignalEmitter};
use zbus::{block_on, connection, fdo, interface, Connection};
use zbus::{ObjectPath, Variant};

const PATH: &str = "/org/mpris/MediaPlayer2";
const NO_TRACK: &str = "/org/mpris/MediaPlayer2/TrackList/NoTrack";

/// Registers the player. An error if there is no session bus.
pub(crate) fn connect(config: &SystemConfig) -> Result<Mpris, String> {
    block_on(register(config)).map_err(|e| e.to_string())
}

async fn register(config: &SystemConfig) -> zbus::Result<Mpris> {
    let shared = Arc::new(Mutex::new(Shared::default()));
    let connection = connection::Builder::session()
        .serve_at(
            PATH,
            Root {
                identity: config.display_name.clone(),
                desktop_entry: config.dbus_name.clone(),
                raise: config.raise.clone(),
            },
        )
        .serve_at(PATH, Player(shared.clone()))
        .build()
        .await?;
    let name = format!("org.mpris.MediaPlayer2.{}", config.dbus_name);
    if connection.request_name(name.as_str()).await.is_err() {
        // Another copy runs (`--cli` next to the window). MPRIS names the next ones so.
        let own = format!("{name}.instance{}", std::process::id());
        connection.request_name(own).await?;
    }
    let player = connection.object_server().interface(PATH).await?;
    Ok(Mpris {
        shared,
        player,
        _connection: connection,
    })
}

pub(crate) struct Mpris {
    shared: Arc<Mutex<Shared>>,
    player: InterfaceRef<Player>,
    /// The player is on the bus while this lives.
    _connection: Connection,
}

impl OsControls for Mpris {
    fn attach(&mut self, on_key: KeyHandler) -> Result<(), String> {
        lock(&self.shared).on_key = Some(Arc::from(on_key));
        Ok(())
    }

    fn set_metadata(&mut self, info: &NowPlayingInfo) -> Result<(), String> {
        {
            let mut shared = lock(&self.shared);
            shared.song += 1;
            shared.info = Some(info.clone());
            shared.position = Duration::ZERO;
            shared.at = Instant::now();
        }
        block_on(async {
            let player = self.player.get().await;
            player.metadata_changed(self.player.signal_emitter()).await
        })
        .map_err(|e| e.to_string())
    }

    fn set_playback(&mut self, status: PlaybackStatus) -> Result<(), String> {
        let (changed, position) = {
            let mut shared = lock(&self.shared);
            let (state, position) = match status {
                PlaybackStatus::Playing { position } => (State::Playing, position),
                PlaybackStatus::Paused { position } => (State::Paused, position),
                PlaybackStatus::Stopped => (State::Stopped, Duration::ZERO),
            };
            let changed = shared.state != state;
            (shared.state, shared.position, shared.at) = (state, position, Instant::now());
            (changed, position)
        };
        block_on(async {
            let emitter = self.player.signal_emitter();
            if changed {
                let player = self.player.get().await;
                player.playback_status_changed(emitter).await?;
            }
            // Readers move the position by themselves, so they have to hear of a jump.
            Player::seeked(emitter, micros(position)).await
        })
        .map_err(|e| e.to_string())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum State {
    Playing,
    Paused,
    #[default]
    Stopped,
}

struct Shared {
    on_key: Option<Arc<dyn Fn(MediaKey) + Send + Sync>>,
    info: Option<NowPlayingInfo>,
    /// Counts songs, so that a `SetPosition` for the previous one is not used.
    song: u64,
    state: State,
    position: Duration,
    /// When `position` was right.
    at: Instant,
}

impl Default for Shared {
    fn default() -> Self {
        Self {
            on_key: None,
            info: None,
            song: 0,
            state: State::Stopped,
            position: Duration::ZERO,
            at: Instant::now(),
        }
    }
}

impl Shared {
    fn position(&self, now: Instant) -> Duration {
        let position = match self.state {
            State::Playing => self.position + now.saturating_duration_since(self.at),
            State::Paused | State::Stopped => self.position,
        };
        match self.duration() {
            Some(end) => position.min(end),
            None => position,
        }
    }

    fn duration(&self) -> Option<Duration> {
        self.info.as_ref().and_then(|i| i.duration)
    }

    fn track_id(&self) -> String {
        match self.info {
            Some(_) => format!("/org/duckify/track/{}", self.song),
            None => NO_TRACK.into(),
        }
    }

    fn metadata(&self) -> HashMap<&'static str, Variant<'static>> {
        let id = ObjectPath::try_from(self.track_id());
        let mut all: HashMap<_, Variant<'static>> = HashMap::new();
        if let Ok(id) = id {
            all.insert("mpris:trackid", id.into());
        }
        let Some(info) = &self.info else {
            return all;
        };
        all.insert("xesam:title", info.title.clone().into());
        if !info.artist.is_empty() {
            all.insert("xesam:artist", vec![info.artist.clone()].into());
        }
        if let Some(album) = &info.album {
            all.insert("xesam:album", album.clone().into());
        }
        if let Some(cover) = &info.cover_url {
            all.insert("mpris:artUrl", cover.clone().into());
        }
        if let Some(duration) = info.duration {
            all.insert("mpris:length", micros(duration).into());
        }
        all
    }
}

fn lock(shared: &Mutex<Shared>) -> MutexGuard<'_, Shared> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

fn micros(d: Duration) -> i64 {
    i64::try_from(d.as_micros()).unwrap_or(i64::MAX)
}

struct Root {
    identity: String,
    desktop_entry: String,
    raise: Option<Arc<dyn Fn() + Send + Sync>>,
}

#[interface(name = "org.mpris.MediaPlayer2")]
impl Root {
    fn raise(&self) {
        if let Some(raise) = &self.raise {
            raise();
        }
    }

    /// Nothing, as `CanQuit` says.
    fn quit(&self) {}

    #[zbus(property)]
    fn can_raise(&self) -> bool {
        self.raise.is_some()
    }

    #[zbus(property)]
    fn can_quit(&self) -> bool {
        false
    }

    #[zbus(property)]
    fn has_track_list(&self) -> bool {
        false
    }

    #[zbus(property)]
    fn identity(&self) -> &str {
        &self.identity
    }

    /// Where the desktop takes the icon from.
    #[zbus(property)]
    fn desktop_entry(&self) -> &str {
        &self.desktop_entry
    }

    #[zbus(property)]
    fn supported_uri_schemes(&self) -> Vec<String> {
        Vec::new()
    }

    #[zbus(property)]
    fn supported_mime_types(&self) -> Vec<String> {
        Vec::new()
    }
}

struct Player(Arc<Mutex<Shared>>);

impl Player {
    fn press(&self, key: MediaKey) {
        // Not called under the lock: whoever gets the key may set a new state at once.
        let on_key = lock(&self.0).on_key.clone();
        if let Some(on_key) = on_key {
            on_key(key);
        }
    }
}

#[interface(name = "org.mpris.MediaPlayer2.Player")]
impl Player {
    fn next(&self) {
        self.press(MediaKey::Next);
    }

    fn previous(&self) {
        self.press(MediaKey::Previous);
    }

    fn pause(&self) {
        self.press(MediaKey::Pause);
    }

    fn play_pause(&self) {
        self.press(MediaKey::Toggle);
    }

    fn stop(&self) {
        self.press(MediaKey::Stop);
    }

    fn play(&self) {
        self.press(MediaKey::Play);
    }

    fn seek(&self, offset: i64) {
        self.press(MediaKey::SeekBy {
            forward: offset >= 0,
            by: Duration::from_micros(offset.unsigned_abs()),
        });
    }

    fn set_position(&self, track_id: ObjectPath<'_>, position: i64) {
        let fits = {
            let shared = lock(&self.0);
            let end = shared.duration().map_or(i64::MAX, micros);
            track_id.as_str() == shared.track_id() && (0..=end).contains(&position)
        };
        if fits {
            self.press(MediaKey::SetPosition(Duration::from_micros(
                position.unsigned_abs(),
            )));
        }
    }

    fn open_uri(&self, _uri: &str) -> fdo::Result<()> {
        Err(fdo::Error::NotSupported("Duckify opens no links".into()))
    }

    #[zbus(signal)]
    async fn seeked(emitter: &SignalEmitter<'_>, position: i64) -> zbus::Result<()>;

    #[zbus(property)]
    fn playback_status(&self) -> &'static str {
        match lock(&self.0).state {
            State::Playing => "Playing",
            State::Paused => "Paused",
            State::Stopped => "Stopped",
        }
    }

    #[zbus(property)]
    fn metadata(&self) -> HashMap<&'static str, Variant<'static>> {
        lock(&self.0).metadata()
    }

    #[zbus(property(emits_changed_signal = "false"))]
    fn position(&self) -> i64 {
        micros(lock(&self.0).position(Instant::now()))
    }

    #[zbus(property)]
    fn rate(&self) -> f64 {
        1.0
    }

    #[zbus(property)]
    fn minimum_rate(&self) -> f64 {
        1.0
    }

    #[zbus(property)]
    fn maximum_rate(&self) -> f64 {
        1.0
    }

    /// Always full: the port does not tell the volume in Duckify.
    #[zbus(property)]
    fn volume(&self) -> f64 {
        1.0
    }

    #[zbus(property)]
    fn can_go_next(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn can_go_previous(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn can_play(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn can_pause(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn can_seek(&self) -> bool {
        true
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn can_control(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song(seconds: u64) -> Shared {
        Shared {
            info: Some(NowPlayingInfo {
                title: "A".into(),
                artist: "B".into(),
                duration: Some(Duration::from_secs(seconds)),
                ..Default::default()
            }),
            song: 3,
            state: State::Playing,
            ..Default::default()
        }
    }

    #[test]
    fn position_moves_only_while_playing_and_stops_at_the_end() {
        let mut s = song(100);
        s.position = Duration::from_secs(40);
        let later = s.at + Duration::from_secs(10);
        assert_eq!(s.position(later), Duration::from_secs(50));
        assert_eq!(
            s.position(s.at + Duration::from_secs(900)),
            Duration::from_secs(100)
        );
        s.state = State::Paused;
        assert_eq!(s.position(later), Duration::from_secs(40));
    }

    #[test]
    fn metadata_has_only_what_is_known() {
        let all = song(2).metadata();
        assert_eq!(all["mpris:length"], Variant::from(2_000_000i64));
        assert_eq!(
            all["mpris:trackid"],
            ObjectPath::try_from("/org/duckify/track/3").unwrap().into()
        );
        assert!(!all.contains_key("xesam:album"));
        assert_eq!(Shared::default().metadata().len(), 1);
    }

    #[test]
    fn a_position_for_another_song_is_not_used() {
        let pressed = Arc::new(Mutex::new(Vec::new()));
        let log = pressed.clone();
        let mut shared = song(100);
        shared.on_key = Some(Arc::new(move |k| log.lock().unwrap().push(k)));
        let player = Player(Arc::new(Mutex::new(shared)));
        let id = |n| ObjectPath::try_from(format!("/org/duckify/track/{n}")).unwrap();
        player.set_position(id(2), 5_000_000);
        player.set_position(id(3), 500_000_000);
        player.set_position(id(3), 5_000_000);
        player.seek(-2_000_000);
        assert_eq!(
            *pressed.lock().unwrap(),
            vec![
                MediaKey::SetPosition(Duration::from_secs(5)),
                MediaKey::SeekBy {
                    forward: false,
                    by: Duration::from_secs(2)
                }
            ]
        );
    }
}
