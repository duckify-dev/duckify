//! Jedino mesto koje zna kako izgleda Spotify Web API JSON.
//!
//! DTO tipovi su privatni i tolerantni: sva polja koja Spotify može da izbaci
//! (ili je već izbacio, npr. `popularity`, `followers`) su opciona ili se ignorišu.
//! Kad se oblik JSON-a promeni, menja se samo ovaj fajl.

use crate::http::HttpResponse;
use duckify_domain::ports::{FollowedArtists, HeardTrack, PlayedFrom};
use duckify_domain::{
    plain_text, Album, AlbumDetails, AlbumId, AlbumKind, AlbumRef, Artist, ArtistId, ArtistRef,
    CatalogError, Image, Page, PageReq, Playlist, PlaylistDetails, PlaylistId, SearchResults,
    Track, TrackId, UserId, UserRef,
};
use serde::de::DeserializeOwned;
use serde::Deserialize;
use std::time::Duration;

// ---------------------------------------------------------------------------
// Statusi i greške
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct ErrorEnvelope {
    error: ErrorBody,
}

#[derive(Deserialize)]
struct ErrorBody {
    #[serde(default)]
    message: Option<String>,
    #[serde(default)]
    reason: Option<String>,
}

#[derive(Deserialize)]
struct DevicesEnvelope {
    #[serde(default)]
    devices: Vec<DeviceJson>,
}

#[derive(Deserialize)]
struct DeviceJson {
    // All optional: one device with a missing or null field must not hide the rest.
    id: Option<String>,
    name: Option<String>,
    #[serde(rename = "type")]
    kind: Option<String>,
    is_active: Option<bool>,
    is_restricted: Option<bool>,
    volume_percent: Option<u8>,
}

/// `GET /me/player/devices`.
pub(crate) fn devices(body: &str) -> Result<Vec<duckify_domain::ConnectDevice>, CatalogError> {
    let env: DevicesEnvelope =
        serde_json::from_str(body).map_err(|e| CatalogError::Decode(e.to_string()))?;
    Ok(env
        .devices
        .into_iter()
        .map(|d| {
            let kind = d.kind.unwrap_or_default();
            duckify_domain::ConnectDevice {
                id: d.id.filter(|id| !id.is_empty()),
                name: d
                    .name
                    .filter(|n| !n.is_empty())
                    .unwrap_or_else(|| kind.clone()),
                kind,
                active: d.is_active.unwrap_or_default(),
                restricted: d.is_restricted.unwrap_or_default(),
                volume: d
                    .volume_percent
                    .map(duckify_domain::gain_from_connect_percent),
                own: false,
            }
        })
        .collect())
}

#[derive(Deserialize)]
struct PlaybackJson {
    device: Option<DeviceJson>,
    #[serde(default)]
    is_playing: bool,
    progress_ms: Option<u64>,
    item: Option<PlayingItem>,
}

#[derive(Deserialize)]
struct PlayingItem {
    uri: Option<String>,
    duration_ms: Option<u64>,
}

impl PlayingItem {
    /// `None` for what Duckify does not play, such as a local file.
    fn id(&self) -> Option<TrackId> {
        let uri = self.uri.as_deref()?;
        let song = uri.strip_prefix("spotify:track:").map(TrackId::new);
        song.or_else(|| Some(TrackId::new(uri)).filter(TrackId::is_episode))
    }
}

#[derive(Deserialize)]
struct DeviceQueueJson {
    currently_playing: Option<PlayingItem>,
    #[serde(default)]
    queue: Vec<PlayingItem>,
}

/// `GET /me/player`; the body is empty when no device is active.
pub(crate) fn playback(
    body: &str,
) -> Result<Option<duckify_domain::ports::DevicePlayback>, CatalogError> {
    if body.trim().is_empty() {
        return Ok(None);
    }
    let p: PlaybackJson =
        serde_json::from_str(body).map_err(|e| CatalogError::Decode(e.to_string()))?;
    Ok(p.item.and_then(|item| {
        Some(duckify_domain::ports::DevicePlayback {
            device: p.device.and_then(|d| d.id),
            track: item.id()?,
            duration: item.duration_ms.map(Duration::from_millis),
            playing: p.is_playing,
            position: Duration::from_millis(p.progress_ms.unwrap_or_default()),
        })
    }))
}

/// `GET /me/player/queue`: the track that plays and what follows it.
pub(crate) fn device_queue(body: &str) -> Result<Option<(TrackId, Vec<TrackId>)>, CatalogError> {
    if body.trim().is_empty() {
        return Ok(None);
    }
    let q: DeviceQueueJson =
        serde_json::from_str(body).map_err(|e| CatalogError::Decode(e.to_string()))?;
    let current = q.currently_playing.and_then(|i| i.id());
    Ok(current.map(|c| (c, q.queue.iter().filter_map(PlayingItem::id).collect())))
}

/// Pretvara HTTP status u grešku domena; `Ok(())` za 2xx.
pub(crate) fn check_status(resp: &HttpResponse) -> Result<(), CatalogError> {
    match resp.status {
        200..=299 => Ok(()),
        401 => Err(CatalogError::Unauthorized),
        403 => Err(CatalogError::Forbidden),
        404 => Err(CatalogError::NotFound),
        429 => {
            let retry_after = resp.retry_after;
            let reason = serde_json::from_str::<ErrorEnvelope>(&resp.body)
                .ok()
                .and_then(|e| e.error.reason);
            Err(match reason.as_deref() {
                Some("QUOTA_EXCEEDED") => CatalogError::QuotaExceeded { retry_after },
                _ => CatalogError::RateLimited { retry_after },
            })
        }
        s @ 500..=599 => Err(CatalogError::Server { status: s }),
        s => {
            let msg = serde_json::from_str::<ErrorEnvelope>(&resp.body)
                .ok()
                .and_then(|e| e.error.message)
                .unwrap_or_else(|| "unknown error".to_owned());
            Err(CatalogError::Other(format!("HTTP {s}: {msg}")))
        }
    }
}

fn parse<T: DeserializeOwned>(body: &str) -> Result<T, CatalogError> {
    serde_json::from_str(body).map_err(|e| CatalogError::Decode(e.to_string()))
}

// ---------------------------------------------------------------------------
// URI-ji i tela zahteva
// ---------------------------------------------------------------------------

pub(crate) fn track_uri(id: &TrackId) -> String {
    // Lokalni fajlovi već nose pun URI (vidi `map_playlist_item`).
    // So do episodes.
    if id.as_str().starts_with("spotify:") {
        id.as_str().to_owned()
    } else {
        format!("spotify:track:{id}")
    }
}

/// Telo za `POST /playlists/{id}/items`.
/// Without a place (`at`) they go to the end.
pub(crate) fn add_items_body(ids: &[TrackId], at: Option<u32>) -> String {
    let uris: Vec<String> = ids.iter().map(track_uri).collect();
    let mut body = serde_json::json!({ "uris": uris });
    if let Some(at) = at {
        body["position"] = at.into();
    }
    body.to_string()
}

/// Telo za `DELETE /playlists/{id}/items`.
pub(crate) fn remove_items_body(ids: &[TrackId]) -> String {
    let items: Vec<serde_json::Value> = ids
        .iter()
        .map(|id| serde_json::json!({ "uri": track_uri(id) }))
        .collect();
    serde_json::json!({ "items": items }).to_string()
}

/// Vrednost `type` parametra pretrage.
pub(crate) fn search_types(kinds: duckify_domain::SearchKinds) -> String {
    let mut t = Vec::new();
    if kinds.tracks {
        t.push("track");
    }
    if kinds.albums {
        t.push("album");
    }
    if kinds.artists {
        t.push("artist");
    }
    if kinds.playlists {
        t.push("playlist");
    }
    if kinds.shows {
        t.push("show");
    }
    t.join(",")
}

// ---------------------------------------------------------------------------
// DTO
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct ImageDto {
    url: String,
    #[serde(default)]
    width: Option<u32>,
    #[serde(default)]
    height: Option<u32>,
}

#[derive(Deserialize)]
struct ArtistRefDto {
    #[serde(default)]
    id: Option<String>,
    name: String,
}

#[derive(Deserialize)]
struct AlbumRefDto {
    #[serde(default)]
    id: Option<String>,
    name: String,
    #[serde(default)]
    images: Vec<ImageDto>,
}

#[derive(Deserialize)]
struct RestrictionsDto {
    #[serde(default)]
    reason: Option<String>,
}

#[derive(Deserialize)]
struct TrackDto {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    uri: Option<String>,
    name: String,
    #[serde(default)]
    artists: Vec<ArtistRefDto>,
    #[serde(default)]
    album: Option<AlbumRefDto>,
    #[serde(default)]
    duration_ms: u64,
    #[serde(default)]
    disc_number: u32,
    #[serde(default)]
    track_number: u32,
    #[serde(default)]
    explicit: bool,
    #[serde(default)]
    is_playable: Option<bool>,
    #[serde(default)]
    is_local: bool,
    #[serde(default)]
    restrictions: Option<RestrictionsDto>,
    /// "track" ili "episode" (u plejlistama).
    #[serde(default, rename = "type")]
    kind: Option<String>,
    /// Episodes only: their own pictures, and the podcast.
    #[serde(default)]
    images: Option<Vec<ImageDto>>,
    #[serde(default)]
    show: Option<ShowRefDto>,
    #[serde(default)]
    release_date: Option<String>,
}

#[derive(Deserialize)]
struct ShowRefDto {
    id: String,
    name: String,
    #[serde(default)]
    images: Option<Vec<ImageDto>>,
}

#[derive(Deserialize)]
struct AlbumDto {
    id: String,
    name: String,
    #[serde(default)]
    album_type: Option<String>,
    #[serde(default)]
    artists: Vec<ArtistRefDto>,
    #[serde(default)]
    images: Vec<ImageDto>,
    #[serde(default)]
    release_date: Option<String>,
    #[serde(default)]
    total_tracks: u32,
}

/// `GET /albums/{id}`: also carries the first 50 tracks.
#[derive(Deserialize)]
struct FullAlbumDto {
    #[serde(flatten)]
    album: AlbumDto,
    tracks: PagingDto<TrackDto>,
}

#[derive(Deserialize)]
struct ShowDto {
    id: String,
    name: String,
    #[serde(default)]
    publisher: Option<String>,
    #[serde(default)]
    images: Option<Vec<ImageDto>>,
    #[serde(default)]
    total_episodes: u32,
    /// The first episodes; only in `GET /shows/{id}`.
    #[serde(default)]
    episodes: Option<PagingDto<TrackDto>>,
}

#[derive(Deserialize)]
struct SavedShowDto {
    show: Option<ShowDto>,
}

#[derive(Deserialize)]
struct ArtistDto {
    id: String,
    name: String,
    #[serde(default)]
    images: Vec<ImageDto>,
    #[serde(default)]
    genres: Vec<String>,
}

#[derive(Deserialize)]
struct OwnerDto {
    id: String,
    #[serde(default)]
    display_name: Option<String>,
}

#[derive(Deserialize)]
struct CountDto {
    #[serde(default)]
    total: u32,
}

#[derive(Deserialize)]
struct PlaylistDto {
    id: String,
    name: String,
    #[serde(default)]
    description: Option<String>,
    owner: OwnerDto,
    /// Spotify ponekad vraća `null` umesto praznog niza.
    #[serde(default)]
    images: Option<Vec<ImageDto>>,
    #[serde(default)]
    collaborative: bool,
    #[serde(default)]
    public: Option<bool>,
    #[serde(default)]
    snapshot_id: Option<String>,
    /// Od februara 2026: `items` (sa `total`).
    #[serde(default)]
    items: Option<CountDto>,
    /// Staro ime istog polja; čita se ako `items` nema.
    #[serde(default)]
    tracks: Option<CountDto>,
}

#[derive(Deserialize)]
struct PagingDto<T> {
    #[serde(default = "Vec::new")]
    items: Vec<Option<T>>,
    #[serde(default)]
    offset: u32,
    #[serde(default)]
    limit: u32,
    #[serde(default)]
    total: u32,
}

/// The pictures of a playlist on their own.
pub(crate) fn playlist_cover(body: &str) -> Result<Vec<Image>, CatalogError> {
    Ok(images(
        parse::<Option<Vec<ImageDto>>>(body)?.unwrap_or_default(),
    ))
}

/// Spotify refuses an empty description, so a blank one takes its place. It is none
/// again when the playlist is read.
pub(crate) fn details_body(d: &PlaylistDetails) -> String {
    let mut body = serde_json::Map::new();
    if let Some(name) = &d.name {
        body.insert("name".into(), name.as_str().into());
    }
    if let Some(text) = &d.description {
        let text = if text.is_empty() { " " } else { text.as_str() };
        body.insert("description".into(), text.into());
    }
    if let Some(public) = d.public {
        body.insert("public".into(), public.into());
    }
    serde_json::Value::Object(body).to_string()
}

#[derive(Deserialize)]
struct SnapshotDto {
    #[serde(default)]
    snapshot_id: Option<String>,
}

#[derive(Deserialize)]
struct PlaylistItemDto {
    /// `null` in very old playlists.
    #[serde(default)]
    added_at: Option<String>,
    /// Nova polja (feb 2026): `item`; staro: `track`.
    #[serde(default)]
    item: Option<TrackDto>,
    #[serde(default)]
    track: Option<TrackDto>,
}

#[derive(Deserialize)]
struct SavedTrackDto {
    #[serde(default)]
    added_at: Option<String>,
    #[serde(default)]
    track: Option<TrackDto>,
    #[serde(default)]
    item: Option<TrackDto>,
}

#[derive(Deserialize)]
struct HeardDto {
    #[serde(default)]
    items: Vec<HeardItemDto>,
}

#[derive(Deserialize)]
struct HeardItemDto {
    #[serde(default)]
    track: Option<TrackDto>,
    played_at: String,
    #[serde(default)]
    context: Option<ContextDto>,
}

#[derive(Deserialize)]
struct ContextDto {
    #[serde(default)]
    uri: Option<String>,
}

#[derive(Deserialize)]
struct SavedAlbumDto {
    album: Option<AlbumDto>,
}

#[derive(Deserialize)]
struct FollowedDto {
    artists: FollowedPageDto,
}

/// Paged by the last artist, not by offset.
#[derive(Deserialize)]
struct FollowedPageDto {
    #[serde(default = "Vec::new")]
    items: Vec<Option<ArtistDto>>,
    #[serde(default)]
    total: u32,
    #[serde(default)]
    cursors: Option<CursorsDto>,
}

#[derive(Deserialize)]
struct CursorsDto {
    #[serde(default)]
    after: Option<String>,
}

#[derive(Deserialize)]
struct SearchDto {
    #[serde(default)]
    tracks: Option<PagingDto<TrackDto>>,
    #[serde(default)]
    albums: Option<PagingDto<AlbumDto>>,
    #[serde(default)]
    artists: Option<PagingDto<ArtistDto>>,
    #[serde(default)]
    playlists: Option<PagingDto<PlaylistDto>>,
    #[serde(default)]
    shows: Option<PagingDto<ShowDto>>,
}

#[derive(Deserialize)]
struct SeveralEpisodesDto {
    #[serde(default)]
    episodes: Vec<Option<TrackDto>>,
}

#[derive(Deserialize)]
struct SeveralTracksDto {
    #[serde(default)]
    tracks: Vec<Option<TrackDto>>,
}

// ---------------------------------------------------------------------------
// DTO → domain
// ---------------------------------------------------------------------------

fn images(v: Vec<ImageDto>) -> Vec<Image> {
    v.into_iter()
        .map(|i| Image {
            url: i.url,
            width: i.width,
            height: i.height,
        })
        .collect()
}

fn artist_refs(v: Vec<ArtistRefDto>) -> Vec<ArtistRef> {
    v.into_iter()
        .map(|a| ArtistRef {
            // Izvođači lokalnih fajlova nemaju ID.
            id: ArtistId::new(a.id.unwrap_or_default()),
            name: a.name,
        })
        .collect()
}

fn album_kind(t: Option<&str>) -> AlbumKind {
    match t.map(str::to_ascii_lowercase).as_deref() {
        Some("single") => AlbumKind::Single,
        Some("compilation") => AlbumKind::Compilation,
        _ => AlbumKind::Album,
    }
}

/// A podcast episode as something to play: the podcast stands where a song has its
/// artist and album. It has no artist's page, so the artist has no ID.
fn map_episode(e: TrackDto, show: Option<&AlbumRef>) -> Option<Track> {
    let own = images(e.images.unwrap_or_default());
    let show = show.cloned().or_else(|| {
        e.show.map(|s| AlbumRef {
            id: AlbumId::show(&s.id),
            name: s.name,
            images: images(s.images.unwrap_or_default()),
        })
    });
    let album = show.map(|s| AlbumRef {
        images: if own.is_empty() { s.images } else { own },
        ..s
    });
    Some(Track {
        id: TrackId::episode(&e.id?),
        name: e.name,
        artists: album
            .iter()
            .map(|show| ArtistRef {
                id: ArtistId::new(""),
                name: show.name.clone(),
            })
            .collect(),
        album,
        duration: Duration::from_millis(e.duration_ms),
        disc_number: 0,
        track_number: 0,
        explicit: e.explicit,
        playable: e.is_playable.unwrap_or(true) && e.restrictions.is_none(),
        added_at: None,
    })
}

/// `None` za stavke bez ID-ja koje nisu lokalni fajlovi.
fn map_track(t: TrackDto, album_override: Option<&AlbumRef>) -> Option<Track> {
    match t.kind.as_deref() {
        None | Some("track") => {}
        Some("episode") => return map_episode(t, album_override),
        Some(_) => return None,
    }
    let id = match (t.id, t.is_local, t.uri) {
        (Some(id), false, _) => TrackId::new(id),
        // Lokalni fajl: nema base62 ID, čuvamo pun URI da bi uklanjanje radilo.
        (_, true, Some(uri)) => TrackId::new(uri),
        (Some(id), true, None) => TrackId::new(id),
        _ => return None,
    };
    let album = album_override.cloned().or_else(|| {
        t.album.map(|a| AlbumRef {
            id: AlbumId::new(a.id.unwrap_or_default()),
            name: a.name,
            images: images(a.images),
        })
    });
    let playable = !t.is_local && t.is_playable.unwrap_or(true) && t.restrictions.is_none();
    if let Some(r) = &t.restrictions {
        tracing::trace!(reason = ?r.reason, "track has restrictions");
    }
    Some(Track {
        id,
        name: t.name,
        artists: artist_refs(t.artists),
        album,
        duration: Duration::from_millis(t.duration_ms),
        disc_number: t.disc_number,
        track_number: t.track_number,
        explicit: t.explicit,
        playable,
        added_at: None,
    })
}

/// A song of a playlist or of the liked songs, with the time it was added.
fn map_added(track: Option<TrackDto>, added_at: Option<String>) -> Option<Track> {
    let track = map_track(track?, None)?;
    Some(Track { added_at, ..track })
}

fn map_album(a: AlbumDto) -> Album {
    Album {
        id: AlbumId::new(a.id),
        name: a.name,
        kind: album_kind(a.album_type.as_deref()),
        artists: artist_refs(a.artists),
        images: images(a.images),
        release_date: a.release_date.filter(|d| !d.is_empty()),
        total_tracks: a.total_tracks,
    }
}

fn map_show(s: ShowDto) -> Album {
    let publisher = s.publisher.filter(|p| !p.is_empty());
    Album {
        id: AlbumId::show(&s.id),
        name: s.name,
        kind: AlbumKind::Show,
        artists: publisher
            .into_iter()
            .map(|name| ArtistRef {
                id: ArtistId::new(""),
                name,
            })
            .collect(),
        images: images(s.images.unwrap_or_default()),
        release_date: None,
        total_tracks: s.total_episodes,
    }
}

fn map_artist(a: ArtistDto) -> Artist {
    Artist {
        id: ArtistId::new(a.id),
        name: a.name,
        images: images(a.images),
        genres: a.genres,
    }
}

fn map_playlist(p: PlaylistDto) -> Playlist {
    let total = p.items.or(p.tracks).map(|c| c.total).unwrap_or(0);
    Playlist {
        id: PlaylistId::new(p.id),
        name: p.name,
        description: p
            .description
            .map(|d| plain_text(&d).trim().to_owned())
            .filter(|d| !d.is_empty()),
        owner: UserRef {
            id: UserId::new(p.owner.id),
            display_name: p.owner.display_name,
        },
        images: images(p.images.unwrap_or_default()),
        total_tracks: total,
        collaborative: p.collaborative,
        public: p.public,
        snapshot_id: p.snapshot_id,
    }
}

/// Pretvara stranicu, izbacujući `null` i nepodržane stavke.
///
/// `Page::next()` računa `offset + items.len()`. Da preskočene stavke ne bi
/// pomerile sledeću stranicu (duplikati), vraćeni `offset` se pomera za broj
/// preskočenih: `offset + items.len()` je uvek kraj sirove stranice.
fn map_page<D, T>(p: PagingDto<D>, req: PageReq, mut f: impl FnMut(D) -> Option<T>) -> Page<T> {
    let raw_len = p.items.len() as u32;
    let items: Vec<T> = p.items.into_iter().flatten().filter_map(&mut f).collect();
    let skipped = raw_len - items.len() as u32;
    let offset = if p.limit == 0 && p.offset == 0 {
        req.offset
    } else {
        p.offset
    };
    Page {
        offset: offset + skipped,
        limit: if p.limit == 0 { req.limit } else { p.limit },
        total: p.total,
        items,
    }
}

// ---------------------------------------------------------------------------
// Javne funkcije mapiranja (po endpointu)
// ---------------------------------------------------------------------------

pub(crate) fn search(body: &str, req: PageReq) -> Result<SearchResults, CatalogError> {
    let dto: SearchDto = parse(body)?;
    Ok(SearchResults {
        tracks: dto
            .tracks
            .map(|p| map_page(p, req, |t| map_track(t, None)))
            .unwrap_or_else(Page::empty),
        albums: dto
            .albums
            .map(|p| map_page(p, req, |a| Some(map_album(a))))
            .unwrap_or_else(Page::empty),
        artists: dto
            .artists
            .map(|p| map_page(p, req, |a| Some(map_artist(a))))
            .unwrap_or_else(Page::empty),
        playlists: dto
            .playlists
            .map(|p| map_page(p, req, |p| Some(map_playlist(p))))
            .unwrap_or_else(Page::empty),
        shows: dto
            .shows
            .map(|p| map_page(p, req, |s| Some(map_show(s))))
            .unwrap_or_else(Page::empty),
    })
}

/// `GET /tracks?ids=...`: nepostojeće (`null`) se izostavljaju.
pub(crate) fn several_tracks(body: &str) -> Result<Vec<Track>, CatalogError> {
    let dto: SeveralTracksDto = parse(body)?;
    Ok(dto
        .tracks
        .into_iter()
        .flatten()
        .filter_map(|t| map_track(t, None))
        .collect())
}

/// `GET /episodes?ids=...`
pub(crate) fn several_episodes(body: &str) -> Result<Vec<Track>, CatalogError> {
    let dto: SeveralEpisodesDto = parse(body)?;
    let found = dto.episodes.into_iter().flatten();
    Ok(found.filter_map(|e| map_episode(e, None)).collect())
}

fn episode_page(p: PagingDto<TrackDto>, req: PageReq, show: &AlbumRef) -> Page<Track> {
    map_page(p, req, |mut e| {
        let added_at = e.release_date.take().filter(|d| !d.is_empty());
        let episode = map_episode(e, Some(show))?;
        Some(Track {
            added_at,
            ..episode
        })
    })
}

/// `GET /shows/{id}`, with its first episodes if they came along.
pub(crate) fn show(body: &str) -> Result<(Album, Option<Page<Track>>), CatalogError> {
    let mut dto: ShowDto = parse(body)?;
    let episodes = dto.episodes.take();
    let show = map_show(dto);
    let episodes = episodes.map(|p| episode_page(p, PageReq::default(), &show.to_ref()));
    Ok((show, episodes))
}

/// `GET /shows/{id}/episodes`.
pub(crate) fn show_episodes(
    body: &str,
    req: PageReq,
    show: &AlbumRef,
) -> Result<Page<Track>, CatalogError> {
    Ok(episode_page(parse(body)?, req, show))
}

/// Pesme u odgovoru nemaju album, pa se dodaje kratka referenca na njega.
pub(crate) fn album(body: &str) -> Result<AlbumDetails, CatalogError> {
    let dto: FullAlbumDto = parse(body)?;
    let album = map_album(dto.album);
    let album_ref = album.to_ref();
    let tracks = map_page(dto.tracks, PageReq::default(), |t| {
        map_track(t, Some(&album_ref))
    });
    Ok(AlbumDetails { album, tracks })
}

/// `GET /albums/{id}/tracks`: pesme bez albuma, pa se dodaje `album`.
pub(crate) fn album_tracks(
    body: &str,
    req: PageReq,
    album: &AlbumRef,
) -> Result<Page<Track>, CatalogError> {
    let dto: PagingDto<TrackDto> = parse(body)?;
    Ok(map_page(dto, req, |t| map_track(t, Some(album))))
}

pub(crate) fn artist(body: &str) -> Result<Artist, CatalogError> {
    parse::<ArtistDto>(body).map(map_artist)
}

pub(crate) fn artist_page(body: &str, req: PageReq) -> Result<Page<Artist>, CatalogError> {
    let dto: PagingDto<ArtistDto> = parse(body)?;
    Ok(map_page(dto, req, |a| Some(map_artist(a))))
}

pub(crate) fn track_page(body: &str, req: PageReq) -> Result<Page<Track>, CatalogError> {
    let dto: PagingDto<TrackDto> = parse(body)?;
    Ok(map_page(dto, req, |t| map_track(t, None)))
}

pub(crate) fn album_page(body: &str, req: PageReq) -> Result<Page<Album>, CatalogError> {
    let dto: PagingDto<AlbumDto> = parse(body)?;
    Ok(map_page(dto, req, |a| Some(map_album(a))))
}

pub(crate) fn playlist(body: &str) -> Result<Playlist, CatalogError> {
    parse::<PlaylistDto>(body).map(map_playlist)
}

pub(crate) fn playlist_page(body: &str, req: PageReq) -> Result<Page<Playlist>, CatalogError> {
    let dto: PagingDto<PlaylistDto> = parse(body)?;
    Ok(map_page(dto, req, |p| Some(map_playlist(p))))
}

/// `GET /playlists/{id}/items`: čita `item`, pa staro `track`.
pub(crate) fn playlist_items(body: &str, req: PageReq) -> Result<Page<Track>, CatalogError> {
    let dto: PagingDto<PlaylistItemDto> = parse(body)?;
    Ok(map_page(dto, req, |i| {
        map_added(i.item.or(i.track), i.added_at)
    }))
}

/// `GET /playlists/{id}/items`, with a place for every item.
pub(crate) fn playlist_places(body: &str) -> Result<Vec<Option<TrackId>>, CatalogError> {
    let dto: PagingDto<PlaylistItemDto> = parse(body)?;
    let song = |i: PlaylistItemDto| i.item.or(i.track).and_then(|t| map_track(t, None));
    let places = dto.items.into_iter();
    Ok(places.map(|i| i.and_then(song).map(|t| t.id)).collect())
}

/// `snapshot_id`, which also comes back after every change of a playlist.
pub(crate) fn snapshot(body: &str) -> Result<Option<String>, CatalogError> {
    let dto: SnapshotDto = parse(body)?;
    Ok(dto.snapshot_id)
}

/// `GET /me/tracks`.
pub(crate) fn saved_tracks(body: &str, req: PageReq) -> Result<Page<Track>, CatalogError> {
    let dto: PagingDto<SavedTrackDto> = parse(body)?;
    Ok(map_page(dto, req, |i| {
        map_added(i.item.or(i.track), i.added_at)
    }))
}

/// `GET /me/player/recently-played`.
pub(crate) fn heard_tracks(body: &str) -> Result<Vec<HeardTrack>, CatalogError> {
    let dto: HeardDto = parse(body)?;
    let heard = dto.items.into_iter().filter_map(|i| {
        let uri = i.context.and_then(|c| c.uri);
        Some(HeardTrack {
            track: map_track(i.track?, None)?.id,
            from: uri.as_deref().and_then(played_from),
            played_at: i.played_at,
        })
    });
    Ok(heard.collect())
}

/// Also the older form with the owner: "spotify:user:me:playlist:id".
fn played_from(uri: &str) -> Option<PlayedFrom> {
    let parts: Vec<&str> = uri.split(':').collect();
    match parts.as_slice() {
        ["spotify", "album", id] => Some(PlayedFrom::Album(AlbumId::new(*id))),
        ["spotify", "show", id] => Some(PlayedFrom::Album(AlbumId::show(id))),
        ["spotify", "artist", id] => Some(PlayedFrom::Artist(ArtistId::new(*id))),
        ["spotify", "playlist", id] | ["spotify", "user", _, "playlist", id] => {
            Some(PlayedFrom::Playlist(PlaylistId::new(*id)))
        }
        ["spotify", "collection"] | ["spotify", "user", _, "collection"] => {
            Some(PlayedFrom::SavedTracks)
        }
        _ => None,
    }
}

/// `GET /me/albums`.
pub(crate) fn saved_albums(body: &str, req: PageReq) -> Result<Page<Album>, CatalogError> {
    let dto: PagingDto<SavedAlbumDto> = parse(body)?;
    Ok(map_page(dto, req, |i| i.album.map(map_album)))
}

/// `GET /me/shows`.
pub(crate) fn saved_shows(body: &str, req: PageReq) -> Result<Page<Album>, CatalogError> {
    let dto: PagingDto<SavedShowDto> = parse(body)?;
    Ok(map_page(dto, req, |i| i.show.map(map_show)))
}

/// `GET /me/following`.
pub(crate) fn followed_artists(body: &str) -> Result<FollowedArtists, CatalogError> {
    let page = parse::<FollowedDto>(body)?.artists;
    let after = page.cursors.and_then(|c| c.after);
    Ok(FollowedArtists {
        items: page.items.into_iter().flatten().map(map_artist).collect(),
        total: page.total,
        next: after.filter(|id| !id.is_empty()).map(ArtistId::new),
    })
}

/// `GET /me/library/contains`: niz bool vrednosti.
pub(crate) fn contains(body: &str, expected: usize) -> Result<Vec<bool>, CatalogError> {
    let v: Vec<bool> = parse(body)?;
    if v.len() != expected {
        return Err(CatalogError::Decode(format!(
            "expected {expected} values, got {}",
            v.len()
        )));
    }
    Ok(v)
}

#[cfg(test)]
mod tests {

    #[test]
    fn every_device_in_the_response_is_kept() {
        let body = r#"{"devices":[
            {"id":"a1","name":"Phone","type":"Smartphone","is_active":true,"is_restricted":false},
            {"id":null,"name":"Kitchen","type":"Speaker"},
            {"id":"c3","name":"TV","type":"TV","is_active":false,"is_restricted":true},
            {"id":"d4","name":null,"type":"Tablet","is_active":null,"is_restricted":null}
        ]}"#;
        let d = devices(body).unwrap();
        let names: Vec<_> = d.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, ["Phone", "Kitchen", "TV", "Tablet"]);
        assert!(d[0].active);
        // Without an ID, or restricted: listed, but not a target.
        let targets: Vec<_> = d.iter().map(|d| d.target()).collect();
        assert_eq!(targets, [Some("a1"), None, None, Some("d4")]);
    }
    use super::*;

    fn resp(status: u16, body: &str) -> HttpResponse {
        HttpResponse {
            status,
            retry_after: None,
            body: body.to_owned(),
        }
    }

    #[test]
    fn statuses_map_to_domain_errors() {
        assert!(check_status(&resp(204, "")).is_ok());
        assert_eq!(
            check_status(&resp(401, "")),
            Err(CatalogError::Unauthorized)
        );
        assert_eq!(check_status(&resp(403, "")), Err(CatalogError::Forbidden));
        assert_eq!(check_status(&resp(404, "")), Err(CatalogError::NotFound));
        assert_eq!(
            check_status(&resp(503, "")),
            Err(CatalogError::Server { status: 503 })
        );
        let mut r = resp(429, "");
        r.retry_after = Some(Duration::from_secs(3));
        assert_eq!(
            check_status(&r),
            Err(CatalogError::RateLimited {
                retry_after: Some(Duration::from_secs(3))
            })
        );
        r.body = r#"{"error":{"status":429,"message":"m","reason":"QUOTA_EXCEEDED"}}"#.into();
        assert_eq!(
            check_status(&r),
            Err(CatalogError::QuotaExceeded {
                retry_after: Some(Duration::from_secs(3))
            })
        );
        assert_eq!(
            check_status(&resp(
                400,
                r#"{"error":{"status":400,"message":"Invalid limit"}}"#
            )),
            Err(CatalogError::Other("HTTP 400: Invalid limit".into()))
        );
    }

    #[test]
    fn bodies_have_expected_shape() {
        let ids = [TrackId::new("a"), TrackId::new("spotify:local:x:y:z:1")];
        assert_eq!(
            add_items_body(&ids, None),
            r#"{"uris":["spotify:track:a","spotify:local:x:y:z:1"]}"#
        );
        assert_eq!(
            remove_items_body(&ids[..1]),
            r#"{"items":[{"uri":"spotify:track:a"}]}"#
        );
    }

    #[test]
    fn page_offset_shifts_over_skipped_items() {
        let body =
            r#"{"items":[null,{"id":"a","name":"A"},null],"offset":10,"limit":3,"total":20}"#;
        let p = several_page(body);
        assert_eq!(p.items.len(), 1);
        assert_eq!(p.next(), Some(PageReq::new(13, 3)));
    }

    fn several_page(body: &str) -> Page<Artist> {
        let dto: PagingDto<ArtistDto> = parse(body).unwrap();
        map_page(dto, PageReq::new(10, 3), |a| Some(map_artist(a)))
    }

    #[test]
    fn decode_error_is_reported() {
        assert!(matches!(album("{"), Err(CatalogError::Decode(_))));
    }
}
