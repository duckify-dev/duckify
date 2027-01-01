//! Otvorena lista pesama (plejlista, album, omiljene).

use super::{ListView, Route};
use duckify_app::{AppState, EpisodeProgress, ListSource, PlayContext, TrackList};
use duckify_components::{format_duration, format_total, TrackRowData};
use duckify_domain::{ArtistRef, Track, TrackId};
use duckify_i18n::t;
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone, Debug, PartialEq)]
pub struct TrackListVm {
    /// „Playlist“, „Album“, „Liked Songs“ (prevedeno).
    pub kind: String,
    /// A playlist known to be private.
    pub private: bool,
    pub title: String,
    pub subtitle: String,
    /// Of a playlist.
    pub description: Option<String>,
    /// Whose album it is (empty for other lists).
    pub artists: Vec<ArtistRef>,
    /// Whether the album is in the library (`None` = not an album, or not known yet).
    pub saved: Option<bool>,
    pub cover_seed: String,
    pub cover_url: Option<String>,
    /// The songs as shown: those the search found, in the chosen order.
    pub rows: Vec<TrackRowData>,
    pub tracks: Arc<Vec<Track>>,
    pub view: ListView,
    /// There are songs to search and sort.
    pub findable: bool,
    /// How many songs are loaded and how many there are, while a search or a sort waits
    /// for the rest.
    pub waits: Option<(u32, u32)>,
    pub context: PlayContext,
    pub loading: bool,
    /// An older copy is shown until the list arrives.
    pub refreshing: bool,
    pub error: Option<String>,
    /// More pages on the server: the next one loads when the user scrolls near the end.
    /// A search or a sort needs them all, so then it is not up to the scroll.
    pub more: Option<ListSource>,
}

/// Red za prikaz iz pesme.
pub fn track_row(
    number: usize,
    t: &Track,
    current: Option<&TrackId>,
    liked: &HashSet<TrackId>,
) -> TrackRowData {
    TrackRowData {
        number,
        cover_seed: super::cover_seed(t).into(),
        cover_url: super::track_cover(t, super::COVER_SMALL).map(Into::into),
        title: t.name.clone().into(),
        artist: t.artist_names().into(),
        album: t
            .album
            .as_ref()
            .map(|a| a.name.clone())
            .unwrap_or_default()
            .into(),
        duration: format_duration(t.duration).into(),
        active: current == Some(&t.id),
        liked: liked.contains(&t.id),
        playable: t.playable,
    }
}

fn matches(route: &Route, src: &ListSource) -> bool {
    match (route, src) {
        (Route::Saved, ListSource::Saved) => true,
        (Route::Playlist(a), ListSource::Playlist(b)) => a == b,
        (Route::Album(a), ListSource::Album(b)) => a == b,
        _ => false,
    }
}

impl TrackListVm {
    /// `None` ako ruta nije lista pesama.
    pub fn from_state(
        s: &AppState,
        route: &Route,
        liked: &HashSet<TrackId>,
        view: &ListView,
    ) -> Option<Self> {
        let playlist = match route {
            Route::Playlist(id) => s.library.playlist(id),
            _ => None,
        };
        let description = playlist.and_then(|p| p.description.clone());
        let private = playlist.is_some_and(|p| p.is_private());
        let (kind, context, fallback_title, seed) = match route {
            Route::Saved => (
                t("list.kind_saved"),
                PlayContext::SavedTracks,
                t("list.saved_title"),
                "saved".to_string(),
            ),
            Route::Playlist(id) => {
                let name = playlist.map(|p| p.name.clone()).unwrap_or_default();
                (
                    t(if private {
                        "list.kind_private"
                    } else {
                        "list.kind_playlist"
                    }),
                    PlayContext::Playlist(id.clone()),
                    name,
                    id.to_string(),
                )
            }
            Route::Album(id) => (
                t(if id.is_show() {
                    "list.kind_podcast"
                } else {
                    "list.kind_album"
                }),
                PlayContext::Album(id.clone()),
                String::new(),
                id.to_string(),
            ),
            _ => return None,
        };
        let open: Option<&TrackList> = s
            .library
            .open
            .as_ref()
            .filter(|l| matches(route, &l.source));
        let current = s.playback.track.as_ref();
        let Some(list) = open else {
            return Some(Self {
                kind,
                private,
                title: fallback_title,
                subtitle: String::new(),
                description,
                artists: Vec::new(),
                saved: None,
                cover_seed: seed,
                cover_url: None,
                rows: Vec::new(),
                tracks: Arc::default(),
                view: view.clone(),
                findable: false,
                waits: None,
                context,
                loading: true,
                refreshing: false,
                error: None,
                more: None,
            });
        };
        let count = list.total.max(list.tracks.len() as u32);
        let podcast = context.is_podcast();
        let mut subtitle = if podcast {
            duckify_i18n::tn("list.episodes", u64::from(count))
        } else {
            format!("{} · {}", pesme(count), length(list))
        };
        let tracks = view.apply(&list.tracks);
        let unfinished = !list.complete && !list.tracks.is_empty() && list.error.is_none();
        let album = list.album.as_ref();
        if let Some(year) = album.and_then(|a| a.year()) {
            subtitle = format!("{year} · {subtitle}");
        }
        Some(Self {
            kind: album.map_or(kind, |a| super::artist::album_kind(a.kind)),
            private,
            artists: album.map(|a| a.artists.clone()).unwrap_or_default(),
            saved: album.map(|a| s.library.has_album(&a.id)),
            // Omiljene uvek nose prevedeni naslov (keš može da čuva stari).
            title: if *route == Route::Saved {
                fallback_title
            } else {
                list.title
                    .clone()
                    .filter(|t| !t.is_empty())
                    .unwrap_or(fallback_title)
            },
            subtitle,
            description,
            cover_url: match route {
                Route::Playlist(id) => s
                    .library
                    .playlist(id)
                    .and_then(|p| super::image_url(&p.images, super::COVER_LARGE)),
                // Episodes have pictures of their own.
                Route::Album(_) if podcast => {
                    album.and_then(|a| super::image_url(&a.images, super::COVER_LARGE))
                }
                Route::Album(_) => list
                    .tracks
                    .first()
                    .and_then(|t| super::track_cover(t, super::COVER_LARGE)),
                _ => None,
            },
            cover_seed: seed,
            rows: tracks
                .iter()
                .enumerate()
                .map(|(i, t)| {
                    let mut row = track_row(i + 1, t, current, liked);
                    if podcast {
                        // Whose they are is said above; when each came out is not.
                        let date = t.added_at.as_deref().and_then(super::date);
                        let heard = s.episodes.get(&t.id).and_then(|e| heard(t, e));
                        let parts: Vec<_> = date.into_iter().chain(heard).collect();
                        row.artist = parts.join(" · ").into();
                    }
                    row
                })
                .collect(),
            tracks,
            findable: ListView::is_for(&context) && !list.tracks.is_empty(),
            waits: (unfinished && !view.is_plain()).then(|| (list.tracks.len() as u32, count)),
            view: view.clone(),
            context,
            loading: !list.complete && list.tracks.is_empty(),
            refreshing: list.refreshing,
            error: list.error.clone(),
            more: (unfinished && view.is_plain()).then(|| list.source.clone()),
        })
    }
}

/// "Played", or how much of a started episode is left.
fn heard(t: &Track, e: &EpisodeProgress) -> Option<String> {
    if e.finished {
        return Some(duckify_i18n::t("list.heard"));
    }
    let left = t.duration.saturating_sub(e.position);
    let left = format_total(left.max(Duration::from_secs(60)));
    (!e.position.is_zero()).then(|| duckify_i18n::tf("list.time_left", &[("time", &left)]))
}

/// How long the whole list lasts; a dash until all of its songs are here.
fn length(list: &TrackList) -> String {
    if !list.complete || list.error.is_some() {
        return "–".into();
    }
    let total: Duration = list.tracks.iter().map(|t| t.duration).sum();
    format_total(total)
}

/// „3 songs“ / „3 pesme“ (množina po jeziku).
pub(crate) fn pesme(n: u32) -> String {
    duckify_i18n::tn("list.tracks", u64::from(n))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vm::{Sort, SortBy};
    use duckify_app::TrackList;
    use duckify_domain::testing::fake_track;
    use duckify_domain::{Album, AlbumKind, PlaylistId};

    fn state_with_list() -> AppState {
        let mut s = AppState::default();
        s.library.open = Some(TrackList {
            source: ListSource::Playlist(PlaylistId::new("p1")),
            title: Some("Noćna vožnja".into()),
            album: None,
            tracks: Arc::new(vec![
                fake_track("t1", "Prva", "A", "al1"),
                fake_track("t2", "Druga", "B", "al1"),
            ]),
            total: 2,
            complete: true,
            error: None,
            refreshing: false,
        });
        s.playback.track = Some(TrackId::new("t2"));
        s
    }

    #[test]
    fn list_for_matching_route() {
        let s = state_with_list();
        let liked: HashSet<_> = [TrackId::new("t1")].into();
        let vm = TrackListVm::from_state(
            &s,
            &Route::Playlist(PlaylistId::new("p1")),
            &liked,
            &ListView::default(),
        )
        .unwrap();
        assert_eq!(vm.title, "Noćna vožnja");
        assert_eq!(vm.subtitle, format!("{} · 6 min", pesme(2)));
        assert_eq!(vm.rows.len(), 2);
        assert!(vm.rows[0].liked && !vm.rows[0].active);
        assert!(vm.rows[1].active);
        assert!(!vm.loading);
    }

    #[test]
    fn search_and_sort_change_only_what_is_shown() {
        let mut s = state_with_list();
        let route = Route::Playlist(PlaylistId::new("p1"));
        let mut show = |query: &str, sort, complete| {
            let open = s.library.open.as_mut().unwrap();
            (open.complete, open.total) = (complete, 9);
            let query = query.into();
            TrackListVm::from_state(&s, &route, &HashSet::new(), &ListView { query, sort }).unwrap()
        };
        let by_title = Some(Sort::picked(None, SortBy::Title));
        let vm = show("", by_title, true);
        let ids: Vec<_> = vm.tracks.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids, ["t2", "t1"]);
        assert_eq!(vm.rows[0].title, "Druga");
        assert_eq!((vm.rows[0].number, vm.waits), (1, None));

        let vm = show("prva", None, false);
        assert_eq!((vm.rows.len(), vm.tracks.len()), (1, 1));
        assert_eq!(
            vm.subtitle,
            format!("{} · –", pesme(9)),
            "the length is not known before all songs are here"
        );
        assert_eq!((vm.waits, vm.more), (Some((2, 9)), None));

        let vm = show("nothing like this", None, true);
        assert!(
            vm.findable && vm.rows.is_empty(),
            "the search stays on screen"
        );
        assert_eq!(
            vm.subtitle,
            format!("{} · 6 min", pesme(9)),
            "of the whole list, not of what the search found"
        );
        assert!(show("", None, false).more.is_some());
    }

    #[test]
    fn length_is_a_dash_when_the_list_could_not_be_loaded() {
        let mut s = state_with_list();
        let open = s.library.open.as_mut().unwrap();
        open.tracks = Arc::default();
        open.total = 0;
        open.error = Some("offline".into());
        let route = Route::Playlist(PlaylistId::new("p1"));
        let vm = TrackListVm::from_state(&s, &route, &HashSet::new(), &ListView::default());
        assert_eq!(vm.unwrap().subtitle, format!("{} · –", pesme(0)));
    }

    #[test]
    fn album_shows_its_kind_year_and_artists() {
        let mut s = state_with_list();
        let open = s.library.open.as_mut().unwrap();
        open.source = ListSource::Album("al1".into());
        open.album = Some(Album {
            id: "al1".into(),
            name: "Noćna vožnja".into(),
            kind: AlbumKind::Single,
            artists: open.tracks[0].artists.clone(),
            images: vec![],
            release_date: Some("2021-03".into()),
            total_tracks: 2,
        });
        let vm = TrackListVm::from_state(
            &s,
            &Route::Album("al1".into()),
            &HashSet::new(),
            &ListView::default(),
        )
        .unwrap();
        assert_eq!(vm.kind, t("list.kind_single"));
        assert_eq!(vm.subtitle, format!("2021 · {} · 6 min", pesme(2)));
        assert_eq!(vm.artists[0].name, "A");
        assert_eq!(vm.saved, Some(false));
        let album = s.library.open.as_ref().unwrap().album.clone().unwrap();
        s.library.saved_albums = duckify_app::Loadable::Loaded(Arc::new(vec![album]));
        let vm = TrackListVm::from_state(
            &s,
            &Route::Album("al1".into()),
            &HashSet::new(),
            &ListView::default(),
        )
        .unwrap();
        assert_eq!(vm.saved, Some(true));
    }

    #[test]
    fn a_podcast_shows_when_its_episodes_came_out() {
        let mut s = state_with_list();
        let id = duckify_domain::AlbumId::show("s1");
        let open = s.library.open.as_mut().unwrap();
        open.source = ListSource::Album(id.clone());
        open.album = Some(Album {
            id: id.clone(),
            name: "Podkast".into(),
            kind: AlbumKind::Show,
            artists: vec![],
            images: vec![],
            release_date: None,
            total_tracks: 2,
        });
        Arc::make_mut(&mut open.tracks)[0].added_at = Some("2026-12-01".into());
        open.complete = false;
        let view = ListView::default();
        let route = Route::Album(id);
        let vm = TrackListVm::from_state(&s, &route, &HashSet::new(), &view).unwrap();
        assert_eq!(vm.kind, t("list.kind_podcast"));
        assert_eq!(vm.subtitle, duckify_i18n::tn("list.episodes", 2));
        assert_eq!(
            vm.rows[0].artist.to_string(),
            crate::vm::date("2026-12-01").unwrap()
        );
        assert_eq!(vm.rows[1].artist, "", "not known when");

        let progress = |secs, finished| EpisodeProgress {
            position: Duration::from_secs(secs),
            finished,
        };
        s.episodes = Arc::new(
            [
                ("t1".into(), progress(60, false)),
                ("t2".into(), progress(170, true)),
            ]
            .into(),
        );
        let vm = TrackListVm::from_state(&s, &route, &HashSet::new(), &view).unwrap();
        let left = duckify_i18n::tf("list.time_left", &[("time", &"2 min")]);
        assert!(vm.rows[0].artist.ends_with(&left));
        assert_eq!(vm.rows[1].artist.to_string(), t("list.heard"));
        assert!(vm.findable);
    }

    #[test]
    fn other_route_shows_loading() {
        let s = state_with_list();
        let vm = TrackListVm::from_state(&s, &Route::Saved, &HashSet::new(), &ListView::default())
            .unwrap();
        assert!(vm.loading && vm.rows.is_empty());
        assert!(
            TrackListVm::from_state(&s, &Route::Home, &HashSet::new(), &ListView::default())
                .is_none()
        );
    }
}
