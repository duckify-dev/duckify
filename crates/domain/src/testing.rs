//! Lažni adapteri i contract testovi (feature `fakes`).
//!
//! Ceo plejer se testira bez interneta i bez zvučne kartice.

use crate::ports::{
    AccessToken, AlbumReader, ApiKey, ArtistProfiles, ArtistReader, AudioSink, AuthProvider,
    AuthState, CatalogSearch, Collection, FollowedArtists, PcmStream, PersonalFuture,
    PersonalPlaylists, PlaylistReader, PlaylistWriter, ProfileFuture, RadioSeed,
    RecommendationRequest, RecommendationSource, Recommendations, RecommendationsFuture,
    ReleaseKind, SavedTracks, Shelf, SinkEvent, TrackReader, TrackSource,
};
use crate::{
    Album, AlbumDetails, AlbumId, AlbumKind, AlbumRef, Artist, ArtistId, ArtistProfile, ArtistRef,
    ArtistSongs, AudioFormat, AuthError, CatalogError, Image, Page, PageReq, Playlist,
    PlaylistDetails, PlaylistId, SearchKinds, SearchResults, SourceError, Track, TrackId, UserId,
    UserProfile, UserRef,
};
use std::collections::HashMap;
use std::time::Duration;

/// Izvor koji za svaku pesmu generiše sinusni ton.
///
/// Frekvencija i trajanje mogu da se podese po pesmi; podrazumevano 440 Hz, 3 s.
/// ID koji počinje sa `missing` vraća `SourceError::NotFound`.
#[derive(Clone, Debug)]
pub struct FakeTrackSource {
    pub format: AudioFormat,
    pub default_duration: Duration,
    pub tracks: HashMap<TrackId, (f32, Duration)>,
}

impl Default for FakeTrackSource {
    fn default() -> Self {
        Self {
            format: AudioFormat::CD,
            default_duration: Duration::from_secs(3),
            tracks: HashMap::new(),
        }
    }
}

impl FakeTrackSource {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_track(mut self, id: impl Into<TrackId>, freq: f32, duration: Duration) -> Self {
        self.tracks.insert(id.into(), (freq, duration));
        self
    }
}

impl TrackSource for FakeTrackSource {
    fn open(&self, id: &TrackId) -> Result<Box<dyn PcmStream>, SourceError> {
        if id.as_str().starts_with("missing") {
            return Err(SourceError::NotFound);
        }
        let (freq, dur) = self
            .tracks
            .get(id)
            .copied()
            .unwrap_or((440.0, self.default_duration));
        Ok(Box::new(SineStream::new(self.format, freq, dur)))
    }
}

/// Sinusni PCM tok zadate dužine (amplituda 0,5).
#[derive(Clone, Debug)]
pub struct SineStream {
    format: AudioFormat,
    freq: f32,
    total_frames: u64,
    frame: u64,
}

impl SineStream {
    pub fn new(format: AudioFormat, freq: f32, duration: Duration) -> Self {
        let total_frames = (duration.as_secs_f64() * f64::from(format.sample_rate.get())) as u64;
        Self {
            format,
            freq,
            total_frames,
            frame: 0,
        }
    }
}

impl PcmStream for SineStream {
    fn read(&mut self, out: &mut [f32]) -> Result<usize, SourceError> {
        let ch = usize::from(self.format.channels.get());
        let rate = self.format.sample_rate.get() as f32;
        let frames = (out.len() / ch).min((self.total_frames - self.frame) as usize);
        for f in 0..frames {
            let t = (self.frame + f as u64) as f32 / rate;
            let v = 0.5 * (std::f32::consts::TAU * self.freq * t).sin();
            out[f * ch..(f + 1) * ch].fill(v);
        }
        self.frame += frames as u64;
        Ok(frames * ch)
    }

    fn seek(&mut self, pos: Duration) -> Result<(), SourceError> {
        let f = (pos.as_secs_f64() * f64::from(self.format.sample_rate.get())) as u64;
        self.frame = f.min(self.total_frames);
        Ok(())
    }

    fn format(&self) -> AudioFormat {
        self.format
    }

    fn duration(&self) -> Option<Duration> {
        Some(Duration::from_secs_f64(
            self.total_frames as f64 / f64::from(self.format.sample_rate.get()),
        ))
    }
}

/// Sink koji sve upisuje u `Vec<f32>`; `capacity` simulira veličinu bafera.
#[derive(Debug)]
pub struct FakeSink {
    pub format: AudioFormat,
    pub written: Vec<f32>,
    /// Maksimalan broj uzoraka u "baferu"; `None` = neograničeno.
    pub capacity: Option<usize>,
    /// Uzorci u baferu koji još nisu "pušteni" (smanjuje ih `consume`).
    pub pending: usize,
    pub paused: bool,
    pub events: Vec<SinkEvent>,
    pub volume: f32,
}

impl Default for FakeSink {
    fn default() -> Self {
        Self {
            format: AudioFormat::default(),
            written: Vec::new(),
            capacity: None,
            pending: 0,
            paused: false,
            events: Vec::new(),
            volume: 1.0,
        }
    }
}

impl FakeSink {
    pub fn new(format: AudioFormat) -> Self {
        Self {
            format,
            ..Default::default()
        }
    }

    /// Simulira da je uređaj pustio `n` uzoraka.
    pub fn consume(&mut self, n: usize) {
        self.pending = self.pending.saturating_sub(n);
    }
}

impl AudioSink for FakeSink {
    fn input_format(&self) -> AudioFormat {
        self.format
    }

    fn write(&mut self, samples: &[f32]) -> usize {
        let n = samples.len().min(self.free_space());
        self.written
            .extend(samples[..n].iter().map(|sample| sample * self.volume));
        self.pending += n;
        n
    }

    fn free_space(&self) -> usize {
        self.capacity
            .map_or(usize::MAX, |c| c.saturating_sub(self.pending))
    }

    fn buffered(&self) -> usize {
        self.pending
    }

    fn clear(&mut self) {
        self.pending = 0;
    }

    fn set_volume(&mut self, volume: f32) {
        self.volume = volume.clamp(0.0, 1.0);
    }

    fn set_volume_immediately(&mut self, volume: f32) {
        self.set_volume(volume);
    }

    fn set_paused(&mut self, paused: bool) {
        self.paused = paused;
    }

    fn drain_events(&mut self) -> Vec<SinkEvent> {
        std::mem::take(&mut self.events)
    }
}

/// Contract test za `TrackSource` (Liskov): mora da prođe za svaku implementaciju.
/// `id` mora da bude pesma duža od 10 s.
pub fn track_source_contract<T: TrackSource>(src: &T, id: &TrackId) {
    let mut s = src.open(id).expect("open");
    let fmt = s.format();
    assert!(fmt.sample_rate.get() > 0, "sample rate > 0");
    assert!(fmt.channels.get() > 0, "channels > 0");
    let mut buf = vec![0.0f32; 4096];
    let n = s.read(&mut buf).expect("read");
    assert!(n > 0, "prvo čitanje vraća podatke");
    assert_eq!(n % usize::from(fmt.channels.get()), 0, "ceo broj frejmova");
    assert!(
        buf[..n].iter().all(|v| v.is_finite() && v.abs() <= 1.0),
        "uzorci u [-1, 1]"
    );
    s.seek(Duration::from_secs(10)).expect("seek");
    assert!(
        s.read(&mut buf).expect("read after seek") > 0,
        "čitanje posle seek-a"
    );
    if let Some(d) = s.duration() {
        s.seek(d + Duration::from_secs(1)).expect("seek iza kraja");
        assert_eq!(
            s.read(&mut buf).expect("read after end"),
            0,
            "posle kraja vraća 0"
        );
    }
}

/// Katalog u memoriji sa fiksnim podacima (pretraga po podnizu imena).
#[derive(Debug, Default)]
pub struct FakeCatalog {
    /// Tracks of every move to another Connect device.
    pub moved: std::sync::Mutex<Vec<Vec<TrackId>>>,
    /// What the active Connect device was told.
    pub controlled: std::sync::Mutex<Vec<crate::ports::ConnectCommand>>,
    /// The active Connect device answers every command with this.
    pub control_fails: std::sync::Mutex<Option<CatalogError>>,
    /// Connect devices of the account; `None` = one idle phone.
    pub connect: std::sync::Mutex<Option<Vec<crate::ConnectDevice>>>,
    /// What the active device plays.
    pub playback: std::sync::Mutex<Option<crate::ports::DevicePlayback>>,
    /// Its track and what follows there.
    pub device_queue: std::sync::Mutex<Option<(TrackId, Vec<TrackId>)>>,
    /// What the account heard, the last one first.
    pub heard: std::sync::Mutex<Vec<crate::ports::HeardTrack>>,
    pub tracks: Vec<Track>,
    pub albums: Vec<Album>,
    pub artists: Vec<Artist>,
    pub playlists: std::sync::Mutex<Vec<(Playlist, Vec<TrackId>)>>,
    pub saved: std::sync::Mutex<Vec<TrackId>>,
    pub saved_albums: std::sync::Mutex<Vec<AlbumId>>,
    pub saved_shows: std::sync::Mutex<Vec<AlbumId>>,
    pub followed: std::sync::Mutex<Vec<ArtistId>>,
    /// The login does not allow following artists.
    pub no_following: std::sync::atomic::AtomicBool,
    /// The login does not allow changing covers.
    pub no_covers: std::sync::atomic::AtomicBool,
    /// Saving an album fails with this.
    pub album_fails: std::sync::Mutex<Option<CatalogError>>,
    /// How many times a page of saved albums was read.
    pub album_reads: std::sync::atomic::AtomicUsize,
    /// `my_playlists` fails with this until it is taken out.
    pub playlists_fail: std::sync::Mutex<Option<CatalogError>>,
    /// A search fails with this until it is taken out.
    pub search_fails: std::sync::Mutex<Option<CatalogError>>,
    /// How many searches there were.
    pub searches: std::sync::atomic::AtomicUsize,
    /// Renaming and reordering a playlist fail with this until it is taken out.
    pub edits_fail: std::sync::Mutex<Option<CatalogError>>,
    /// Adding songs to a playlist never ends.
    pub adding_hangs: std::sync::atomic::AtomicBool,
    /// How many songs every request added to a playlist.
    pub added: std::sync::Mutex<Vec<usize>>,
}

/// Pravi pesmu sa zadatim ID-jem, imenom, izvođačem i albumom.
pub fn fake_track(id: &str, name: &str, artist: &str, album: &str) -> Track {
    Track {
        id: TrackId::new(id),
        name: name.to_string(),
        artists: vec![ArtistRef {
            id: ArtistId::new(artist),
            name: artist.to_string(),
        }],
        album: Some(AlbumRef {
            id: AlbumId::new(album),
            name: album.to_string(),
            images: vec![],
        }),
        duration: Duration::from_secs(180),
        disc_number: 1,
        track_number: 1,
        explicit: false,
        playable: true,
        added_at: None,
    }
}

/// Pravi plejlistu (bez pesama).
pub fn fake_playlist(id: &str, name: &str) -> Playlist {
    Playlist {
        id: PlaylistId::new(id),
        name: name.to_string(),
        description: None,
        owner: UserRef {
            id: UserId::new("me"),
            display_name: None,
        },
        images: vec![],
        total_tracks: 0,
        collaborative: false,
        public: Some(false),
        snapshot_id: None,
    }
}

fn paginate<T: Clone>(all: &[T], page: PageReq) -> Page<T> {
    let start = (page.offset as usize).min(all.len());
    let end = (start + page.limit as usize).min(all.len());
    Page {
        items: all[start..end].to_vec(),
        offset: page.offset,
        limit: page.limit,
        total: all.len() as u32,
    }
}

pub fn fake_device(name: &str, active: bool, volume: Option<f32>) -> crate::ConnectDevice {
    crate::ConnectDevice {
        id: Some(name.to_lowercase()),
        name: name.into(),
        kind: "Smartphone".into(),
        active,
        restricted: false,
        volume,
        own: false,
    }
}

impl FakeCatalog {
    pub fn with_tracks(tracks: Vec<Track>) -> Self {
        Self {
            tracks,
            ..Default::default()
        }
    }

    pub fn add_playlist(&self, playlist: Playlist, tracks: Vec<TrackId>) {
        self.playlists
            .lock()
            .expect("lock")
            .push((playlist, tracks));
    }

    fn resolve(&self, ids: &[TrackId]) -> Vec<Track> {
        ids.iter()
            .filter_map(|id| self.tracks.iter().find(|t| &t.id == id).cloned())
            .collect()
    }
}

impl CatalogSearch for FakeCatalog {
    async fn search(
        &self,
        query: &str,
        kinds: SearchKinds,
        page: PageReq,
    ) -> Result<SearchResults, CatalogError> {
        self.searches
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if let Some(e) = self.search_fails.lock().expect("lock").clone() {
            return Err(e);
        }
        let q = query.to_lowercase();
        let mut r = SearchResults::default();
        if kinds.tracks {
            let hits: Vec<_> = self
                .tracks
                .iter()
                .filter(|t| !t.id.is_episode() && t.name.to_lowercase().contains(&q))
                .cloned()
                .collect();
            r.tracks = paginate(&hits, page);
        }
        let albums = |shows: bool| -> Vec<_> {
            self.albums
                .iter()
                .filter(|a| a.id.is_show() == shows && a.name.to_lowercase().contains(&q))
                .cloned()
                .collect()
        };
        if kinds.albums {
            r.albums = paginate(&albums(false), page);
        }
        if kinds.shows {
            r.shows = paginate(&albums(true), page);
        }
        if kinds.artists {
            let hits: Vec<_> = self
                .artists
                .iter()
                .filter(|a| a.name.to_lowercase().contains(&q))
                .cloned()
                .collect();
            r.artists = paginate(&hits, page);
        }
        if kinds.playlists {
            let hits: Vec<_> = self
                .playlists
                .lock()
                .expect("lock")
                .iter()
                .map(|(p, _)| p.clone())
                .filter(|p| p.name.to_lowercase().contains(&q))
                .collect();
            r.playlists = paginate(&hits, page);
        }
        Ok(r)
    }
}

impl TrackReader for FakeCatalog {
    async fn tracks(&self, ids: &[TrackId]) -> Result<Vec<Track>, CatalogError> {
        Ok(self.resolve(ids))
    }
}

impl AlbumReader for FakeCatalog {
    async fn album(&self, id: &AlbumId) -> Result<AlbumDetails, CatalogError> {
        let album = self
            .albums
            .iter()
            .find(|a| &a.id == id)
            .cloned()
            .ok_or(CatalogError::NotFound)?;
        let tracks = self
            .album_tracks(&album.to_ref(), PageReq::default())
            .await?;
        Ok(AlbumDetails { album, tracks })
    }

    async fn album_tracks(
        &self,
        album: &AlbumRef,
        page: PageReq,
    ) -> Result<Page<Track>, CatalogError> {
        let hits: Vec<_> = self
            .tracks
            .iter()
            .filter(|t| t.album.as_ref().map(|a| &a.id) == Some(&album.id))
            .cloned()
            .collect();
        Ok(paginate(&hits, page))
    }
}

impl ArtistReader for FakeCatalog {
    async fn artist(&self, id: &ArtistId) -> Result<Artist, CatalogError> {
        self.artists
            .iter()
            .find(|a| &a.id == id)
            .cloned()
            .ok_or(CatalogError::NotFound)
    }

    /// Pages go over the songs of all artists, like a search does.
    async fn top_tracks(
        &self,
        artist: &Artist,
        page: PageReq,
    ) -> Result<ArtistSongs, CatalogError> {
        let page = paginate(&self.tracks, page);
        let next = page.next();
        let mut items = page.items;
        items.retain(|t| t.artists.iter().any(|a| a.id == artist.id));
        Ok(ArtistSongs { items, next })
    }

    async fn artist_albums(
        &self,
        id: &ArtistId,
        kind: ReleaseKind,
        page: PageReq,
    ) -> Result<Page<Album>, CatalogError> {
        let hits: Vec<_> = self
            .albums
            .iter()
            .filter(|a| (a.kind == AlbumKind::Single) == (kind == ReleaseKind::Singles))
            .filter(|a| a.artists.iter().any(|r| &r.id == id))
            .cloned()
            .collect();
        Ok(paginate(&hits, page))
    }
}

impl PlaylistReader for FakeCatalog {
    async fn my_playlists(&self, page: PageReq) -> Result<Page<Playlist>, CatalogError> {
        if let Some(e) = self.playlists_fail.lock().expect("lock").clone() {
            return Err(e);
        }
        let all: Vec<_> = self
            .playlists
            .lock()
            .expect("lock")
            .iter()
            .map(|(p, _)| p.clone())
            .collect();
        Ok(paginate(&all, page))
    }

    async fn playlist(&self, id: &PlaylistId) -> Result<Playlist, CatalogError> {
        let g = self.playlists.lock().expect("lock");
        g.iter()
            .find(|(p, _)| &p.id == id)
            .map(|(p, _)| p.clone())
            .ok_or(CatalogError::NotFound)
    }

    async fn tracks(&self, id: &PlaylistId, page: PageReq) -> Result<Page<Track>, CatalogError> {
        let ids = {
            let g = self.playlists.lock().expect("lock");
            g.iter()
                .find(|(p, _)| &p.id == id)
                .map(|(_, t)| t.clone())
                .ok_or(CatalogError::NotFound)?
        };
        let ids = paginate(&ids, page);
        let items = self.resolve(&ids.items);
        Ok(Page {
            offset: ids.offset + (ids.items.len() - items.len()) as u32,
            limit: ids.limit,
            total: ids.total,
            items,
        })
    }

    /// An ID without a song stands for something that is gone.
    async fn places(
        &self,
        id: &PlaylistId,
        offset: u32,
        count: u32,
    ) -> Result<Vec<Option<TrackId>>, CatalogError> {
        let ids = self.playlist_ids(id).ok_or(CatalogError::NotFound)?;
        let song = |id: &TrackId| self.tracks.iter().any(|t| t.id == *id);
        let places = ids.iter().skip(offset as usize).take(count as usize);
        Ok(places.map(|id| song(id).then(|| id.clone())).collect())
    }

    async fn snapshot(&self, id: &PlaylistId) -> Result<Option<String>, CatalogError> {
        Ok(PlaylistReader::playlist(self, id).await?.snapshot_id)
    }

    async fn cover(&self, id: &PlaylistId) -> Result<Vec<Image>, CatalogError> {
        Ok(PlaylistReader::playlist(self, id).await?.images)
    }
}

impl FakeCatalog {
    /// The playlist as it is on the server.
    pub fn playlist_ids(&self, id: &PlaylistId) -> Option<Vec<TrackId>> {
        let g = self.playlists.lock().expect("lock");
        g.iter().find(|(p, _)| p.id == *id).map(|(_, t)| t.clone())
    }
}

impl PlaylistWriter for FakeCatalog {
    async fn change_details(
        &self,
        id: &PlaylistId,
        details: &PlaylistDetails,
    ) -> Result<(), CatalogError> {
        if let Some(e) = self.edits_fail.lock().expect("lock").clone() {
            return Err(e);
        }
        let mut g = self.playlists.lock().expect("lock");
        let found = g.iter_mut().find(|(p, _)| &p.id == id);
        found.ok_or(CatalogError::NotFound)?.0.change(details);
        Ok(())
    }

    /// The new address says how many bytes the picture has.
    async fn set_cover(&self, id: &PlaylistId, jpeg: &[u8]) -> Result<(), CatalogError> {
        if self.no_covers.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(CatalogError::Forbidden);
        }
        let mut g = self.playlists.lock().expect("lock");
        let found = g.iter_mut().find(|(p, _)| &p.id == id);
        found.ok_or(CatalogError::NotFound)?.0.images = vec![Image {
            url: format!("fake:cover/{}", jpeg.len()),
            width: None,
            height: None,
        }];
        Ok(())
    }

    /// A version other than the current one is refused.
    async fn reorder(
        &self,
        id: &PlaylistId,
        from: u32,
        before: u32,
        snapshot: Option<&str>,
    ) -> Result<Option<String>, CatalogError> {
        if let Some(e) = self.edits_fail.lock().expect("lock").clone() {
            return Err(e);
        }
        let mut g = self.playlists.lock().expect("lock");
        let (p, t) = g
            .iter_mut()
            .find(|(p, _)| &p.id == id)
            .ok_or(CatalogError::NotFound)?;
        let (from, before) = (from as usize, before as usize);
        if snapshot != p.snapshot_id.as_deref() || from >= t.len() || before > t.len() {
            return Err(CatalogError::Server { status: 400 });
        }
        let track = t.remove(from);
        t.insert(before - usize::from(before > from), track);
        p.snapshot_id = Some(format!("{}'", snapshot.unwrap_or_default()));
        Ok(p.snapshot_id.clone())
    }

    async fn create(&self, name: &str) -> Result<Playlist, CatalogError> {
        let mut g = self.playlists.lock().expect("lock");
        let p = fake_playlist(&format!("new{}", g.len()), name);
        g.insert(0, (p.clone(), Vec::new()));
        Ok(p)
    }

    async fn add(&self, id: &PlaylistId, tracks: &[TrackId]) -> Result<(), CatalogError> {
        if self.adding_hangs.load(std::sync::atomic::Ordering::SeqCst) {
            return std::future::pending().await;
        }
        self.added.lock().expect("lock").push(tracks.len());
        let mut g = self.playlists.lock().expect("lock");
        let (p, t) = g
            .iter_mut()
            .find(|(p, _)| &p.id == id)
            .ok_or(CatalogError::NotFound)?;
        t.extend_from_slice(tracks);
        p.total_tracks = t.len() as u32;
        Ok(())
    }

    async fn insert(
        &self,
        id: &PlaylistId,
        at: u32,
        tracks: &[TrackId],
    ) -> Result<(), CatalogError> {
        if let Some(e) = self.edits_fail.lock().expect("lock").clone() {
            return Err(e);
        }
        let mut g = self.playlists.lock().expect("lock");
        let (p, t) = g
            .iter_mut()
            .find(|(p, _)| &p.id == id)
            .ok_or(CatalogError::NotFound)?;
        let at = at as usize;
        if at > t.len() {
            return Err(CatalogError::Server { status: 400 });
        }
        t.splice(at..at, tracks.iter().cloned());
        p.total_tracks = t.len() as u32;
        Ok(())
    }

    async fn remove(&self, id: &PlaylistId, tracks: &[TrackId]) -> Result<(), CatalogError> {
        let mut g = self.playlists.lock().expect("lock");
        let (p, t) = g
            .iter_mut()
            .find(|(p, _)| &p.id == id)
            .ok_or(CatalogError::NotFound)?;
        t.retain(|x| !tracks.contains(x));
        p.total_tracks = t.len() as u32;
        Ok(())
    }

    /// A version other than the current one is refused, which Spotify does not do.
    async fn remove_places(
        &self,
        id: &PlaylistId,
        places: &[u32],
        snapshot: &str,
    ) -> Result<Option<String>, CatalogError> {
        if let Some(e) = self.edits_fail.lock().expect("lock").clone() {
            return Err(e);
        }
        let mut g = self.playlists.lock().expect("lock");
        let (p, t) = g
            .iter_mut()
            .find(|(p, _)| &p.id == id)
            .ok_or(CatalogError::NotFound)?;
        let there = places.iter().all(|&at| (at as usize) < t.len());
        if p.snapshot_id.as_deref() != Some(snapshot) || !there {
            return Err(CatalogError::Server { status: 400 });
        }
        let mut at = 0;
        t.retain(|_| {
            at += 1;
            !places.contains(&(at - 1))
        });
        p.total_tracks = t.len() as u32;
        p.snapshot_id = Some(format!("{snapshot}'"));
        Ok(p.snapshot_id.clone())
    }

    async fn unfollow(&self, id: &PlaylistId) -> Result<(), CatalogError> {
        let mut g = self.playlists.lock().expect("lock");
        let before = g.len();
        g.retain(|(p, _)| &p.id != id);
        if g.len() == before {
            return Err(CatalogError::NotFound);
        }
        Ok(())
    }
}

impl crate::ports::ConnectDevices for FakeCatalog {
    async fn devices(&self) -> Result<Vec<crate::ConnectDevice>, CatalogError> {
        let set = self.connect.lock().expect("lock").clone();
        Ok(set.unwrap_or_else(|| vec![fake_device("Phone", false, None)]))
    }

    async fn playback(&self) -> Result<Option<crate::ports::DevicePlayback>, CatalogError> {
        Ok(self.playback.lock().expect("lock").clone())
    }

    async fn device_queue(&self) -> Result<Option<(TrackId, Vec<TrackId>)>, CatalogError> {
        Ok(self.device_queue.lock().expect("lock").clone())
    }

    async fn play_on(
        &self,
        _device_id: &str,
        tracks: &[TrackId],
        _position: std::time::Duration,
    ) -> Result<(), CatalogError> {
        self.moved.lock().expect("lock").push(tracks.to_vec());
        Ok(())
    }

    async fn control(&self, command: &crate::ports::ConnectCommand) -> Result<(), CatalogError> {
        self.controlled.lock().expect("lock").push(command.clone());
        match self.control_fails.lock().expect("lock").clone() {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }
}

impl crate::ports::TopItems for FakeCatalog {
    async fn my_top_artists(&self, page: PageReq) -> Result<Page<Artist>, CatalogError> {
        Ok(paginate(&self.artists, page))
    }

    async fn my_top_songs(&self, page: PageReq) -> Result<Page<Track>, CatalogError> {
        Ok(paginate(&self.tracks, page))
    }
}

impl crate::ports::PlayHistory for FakeCatalog {
    async fn heard_lately(&self) -> Result<Vec<crate::ports::HeardTrack>, CatalogError> {
        Ok(self.heard.lock().expect("lock").clone())
    }
}

impl SavedTracks for FakeCatalog {
    async fn saved(&self, page: PageReq) -> Result<Page<Track>, CatalogError> {
        let ids = self.saved.lock().expect("lock").clone();
        Ok(paginate(&self.resolve(&ids), page))
    }

    async fn save(&self, ids: &[TrackId]) -> Result<(), CatalogError> {
        let mut g = self.saved.lock().expect("lock");
        for id in ids {
            if !g.contains(id) {
                g.insert(0, id.clone());
            }
        }
        Ok(())
    }

    async fn unsave(&self, ids: &[TrackId]) -> Result<(), CatalogError> {
        self.saved
            .lock()
            .expect("lock")
            .retain(|x| !ids.contains(x));
        Ok(())
    }

    async fn contains(&self, ids: &[TrackId]) -> Result<Vec<bool>, CatalogError> {
        let g = self.saved.lock().expect("lock");
        Ok(ids.iter().map(|id| g.contains(id)).collect())
    }
}

impl FakeCatalog {
    fn saved_of(&self, ids: &std::sync::Mutex<Vec<AlbumId>>, page: PageReq) -> Page<Album> {
        let ids = ids.lock().expect("lock").clone();
        let find = |id| self.albums.iter().find(|a| &a.id == id).cloned();
        let all: Vec<_> = ids.iter().filter_map(find).collect();
        paginate(&all, page)
    }
}

impl Collection for FakeCatalog {
    async fn saved_albums(&self, page: PageReq) -> Result<Page<Album>, CatalogError> {
        self.album_reads
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(self.saved_of(&self.saved_albums, page))
    }

    async fn saved_shows(&self, page: PageReq) -> Result<Page<Album>, CatalogError> {
        Ok(self.saved_of(&self.saved_shows, page))
    }

    async fn set_album_saved(&self, id: &AlbumId, saved: bool) -> Result<(), CatalogError> {
        if let Some(e) = self.album_fails.lock().expect("lock").clone() {
            return Err(e);
        }
        let list = if id.is_show() {
            &self.saved_shows
        } else {
            &self.saved_albums
        };
        let mut g = list.lock().expect("lock");
        g.retain(|x| x != id);
        if saved {
            g.insert(0, id.clone());
        }
        Ok(())
    }

    /// One artist per page.
    async fn followed_artists(
        &self,
        after: Option<&ArtistId>,
    ) -> Result<FollowedArtists, CatalogError> {
        if self.no_following.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(CatalogError::Forbidden);
        }
        let ids = self.followed.lock().expect("lock").clone();
        let start = after.map_or(0, |a| {
            ids.iter().position(|x| x == a).map_or(ids.len(), |i| i + 1)
        });
        let id = ids.get(start);
        let more = start + 1 < ids.len();
        Ok(FollowedArtists {
            items: id
                .and_then(|id| self.artists.iter().find(|a| &a.id == id))
                .cloned()
                .into_iter()
                .collect(),
            total: ids.len() as u32,
            next: id.filter(|_| more).cloned(),
        })
    }

    async fn set_followed(&self, id: &ArtistId, followed: bool) -> Result<(), CatalogError> {
        if self.no_following.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(CatalogError::Forbidden);
        }
        let mut g = self.followed.lock().expect("lock");
        g.retain(|x| x != id);
        if followed {
            g.insert(0, id.clone());
        }
        Ok(())
    }
}

/// Suggests the given tracks in order; remembers what it was asked.
#[derive(Debug, Default)]
pub struct FakeRecommendations {
    pub tracks: Vec<Track>,
    pub fail: Option<CatalogError>,
    pub requests: std::sync::Mutex<Vec<RecommendationRequest>>,
}

impl FakeRecommendations {
    pub fn with_tracks(tracks: Vec<Track>) -> Self {
        Self {
            tracks,
            ..Self::default()
        }
    }
}

impl Recommendations for FakeRecommendations {
    fn recommend(&self, request: RecommendationRequest) -> RecommendationsFuture<'_> {
        let result = match &self.fail {
            Some(e) => Err(e.clone()),
            None => Ok(self
                .tracks
                .iter()
                .filter(|t| !request.exclude.contains(&t.id) && !request.seeds.contains(&t.id))
                .take(request.limit)
                .cloned()
                .collect()),
        };
        self.requests.lock().expect("lock").push(request);
        Box::pin(std::future::ready(result))
    }

    /// Remembered as a request too.
    fn radio(&self, seed: RadioSeed, limit: usize) -> RecommendationsFuture<'_> {
        let (source, seeds) = match seed {
            RadioSeed::Track(id) => (RecommendationSource::Tracks, vec![id]),
            RadioSeed::Album(id) => (RecommendationSource::Album(id), Vec::new()),
            RadioSeed::Artist(id) => (RecommendationSource::Artist(id), Vec::new()),
            RadioSeed::Playlist(id) => (RecommendationSource::Playlist(id), Vec::new()),
        };
        self.recommend(RecommendationRequest {
            source,
            seeds,
            exclude: Default::default(),
            limit,
        })
    }
}

/// The same profile for every artist, or none.
#[derive(Debug, Default)]
pub struct FakeProfiles {
    pub profile: std::sync::Mutex<Option<ArtistProfile>>,
}

impl ArtistProfiles for FakeProfiles {
    fn profile(&self, _id: ArtistId) -> ProfileFuture<'_> {
        let profile = self.profile.lock().expect("lock").clone();
        Box::pin(std::future::ready(profile.ok_or(CatalogError::NotFound)))
    }
}

/// The same playlists on both shelves, each with all the songs.
#[derive(Debug, Default)]
pub struct FakePersonalPlaylists {
    pub playlists: Vec<Playlist>,
    pub releases: Vec<Album>,
    pub songs: Vec<Track>,
}

impl PersonalPlaylists for FakePersonalPlaylists {
    fn shelf(&self, _shelf: Shelf) -> PersonalFuture<'_, Playlist> {
        Box::pin(std::future::ready(Ok(self.playlists.clone())))
    }

    fn new_releases(&self) -> PersonalFuture<'_, Album> {
        Box::pin(std::future::ready(Ok(self.releases.clone())))
    }

    fn songs(&self, _id: PlaylistId) -> PersonalFuture<'_, Track> {
        Box::pin(std::future::ready(Ok(self.songs.clone())))
    }
}

/// Prijava koja uvek uspeva (ili uvek pada, ako je `fail` postavljen).
#[derive(Debug, Default)]
pub struct FakeAuth {
    pub fail: Option<AuthError>,
    pub state: std::sync::Mutex<Option<UserProfile>>,
    /// `logout` fails with this until it is taken out.
    pub logout_fail: std::sync::Mutex<Option<AuthError>>,
    pub api_key: std::sync::Mutex<ApiKey>,
    /// `use_api_key` ends with this.
    pub key_fail: std::sync::Mutex<Option<AuthError>>,
}

impl AuthProvider for FakeAuth {
    fn state(&self) -> AuthState {
        match &*self.state.lock().expect("lock") {
            Some(p) => AuthState::LoggedIn(p.clone()),
            None => AuthState::LoggedOut,
        }
    }

    async fn login(&self) -> Result<UserProfile, AuthError> {
        if let Some(e) = &self.fail {
            return Err(e.clone());
        }
        let p = UserProfile {
            id: UserId::new("me"),
            display_name: Some("Test".into()),
            premium: true,
        };
        *self.state.lock().expect("lock") = Some(p.clone());
        Ok(p)
    }

    fn api_key(&self) -> ApiKey {
        self.api_key.lock().expect("lock").clone()
    }

    fn redirect_uri(&self) -> String {
        "http://127.0.0.1:8898/login".into()
    }

    async fn use_api_key(&self, id: String) -> Result<(), AuthError> {
        if let Some(e) = self.key_fail.lock().expect("lock").clone() {
            return Err(e);
        }
        *self.api_key.lock().expect("lock") = ApiKey::InUse(id);
        Ok(())
    }

    async fn logout(&self) -> Result<(), AuthError> {
        *self.state.lock().expect("lock") = None;
        match self.logout_fail.lock().expect("lock").clone() {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    async fn access_token(&self) -> Result<AccessToken, AuthError> {
        Ok(AccessToken {
            value: "fake".into(),
            expires_at: std::time::SystemTime::now() + Duration::from_secs(3600),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fake_source_passes_contract() {
        let src = FakeTrackSource::new().with_track("long", 440.0, Duration::from_secs(30));
        track_source_contract(&src, &TrackId::new("long"));
    }

    #[test]
    fn sine_reads_exact_length() {
        let src = FakeTrackSource::new().with_track("t", 440.0, Duration::from_millis(100));
        let mut s = src.open(&TrackId::new("t")).unwrap();
        let mut buf = vec![0.0; 1024];
        let mut total = 0;
        loop {
            let n = s.read(&mut buf).expect("fake stream read");
            if n == 0 {
                break;
            }
            total += n;
        }
        assert_eq!(
            total,
            AudioFormat::CD.samples_for(Duration::from_millis(100))
        );
    }

    #[test]
    fn missing_track() {
        assert!(matches!(
            FakeTrackSource::new().open(&"missing-1".into()),
            Err(SourceError::NotFound)
        ));
    }
}
