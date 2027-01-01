//! Reducer: čista funkcija `AppState × Action → AppState`.

use super::action::Action;
use super::state::*;
use duckify_domain::ports::{ConnectCommand, Permission};
use duckify_domain::{
    CatalogError, Page, Playlist, PlaylistId, SearchResults, SourceError, Track, TrackId,
};
use duckify_player::{Elsewhere, PlaybackError, PlayerEvent, PlayerState};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

/// Primenjuje akciju na stanje. Bez I/O-a i bez sporednih efekata.
pub fn reduce(state: &mut AppState, action: Action) {
    match action {
        Action::Player(e) => reduce_player(state, e),
        Action::Sleep(sleep) => state.sleep = sleep,
        Action::ElsewhereGone => {}
        Action::Session(s) => {
            if s == SessionStatus::LoggedOut {
                state.library = LibraryState::default();
                state.api_key = ApiKeyState::default();
            }
            state.session = s;
        }
        Action::ApiKey { key, redirect_uri } => {
            state.api_key.key = Some(key);
            state.api_key.redirect_uri = redirect_uri;
        }
        Action::KeyCheck(check) => state.api_key.check = check,
        Action::SignedOut => {
            state.api_key = ApiKeyState::default();
            state.library = LibraryState::default();
            state.search = SearchState::default();
            state.episodes = Arc::default();
            state.refusal = Refusal::No;
            state.notices.retain(|n| n.undo.is_none());
        }
        Action::RefusalAnswered => {
            if state.refusal == Refusal::Unanswered {
                state.refusal = Refusal::Answered;
            }
        }
        Action::PlaybackCleared => {
            state.restored_next.clear();
            let pb = state.local_mut();
            pb.track = None;
            pb.position = Duration::ZERO;
            pb.duration = None;
            pb.quality = None;
        }
        Action::SearchStarted { query } => {
            state.search.query = query;
            state.search.loading = true;
            state.search.error = None;
            state.search.opens = None;
            state.search.link_problem = None;
        }
        Action::SearchFinished { query, result } => {
            // Rezultat za stari upit se odbacuje.
            if query != state.search.query {
                return;
            }
            state.search.loading = false;
            match result {
                Ok(r) => {
                    remember_tracks(state, r.tracks.items.iter().cloned());
                    state.search.results = Some(r);
                    state.search.error = None;
                }
                // The page says what is wrong; results of another query would only confuse.
                Err(failure) => {
                    state.search.results = None;
                    state.search.error = Some(failure);
                }
            }
        }
        Action::SearchAllowed { query } => {
            if let Some(failure) = &mut state.search.error {
                if query == state.search.query {
                    failure.again = SearchAgain::Now;
                }
            }
        }
        Action::LinkFollowed { query, result } => {
            if query != state.search.query {
                return;
            }
            state.search.loading = false;
            match result {
                Ok(found) => {
                    let results = only(found.clone());
                    remember_tracks(state, results.tracks.items.iter().cloned());
                    state.search.results = Some(results);
                    // A song has no page of its own: it is there to be played.
                    let page = !matches!(found, RecentSearch::Track(_));
                    state.search.opens = page.then_some(found);
                }
                Err(problem) => {
                    state.search.results = None;
                    state.search.link_problem = Some(problem);
                }
            }
        }
        Action::RecentSearches(items) => state.recent_searches = items,
        // A list already on screen stays there while it is refreshed.
        Action::PlaylistsLoading => {
            if state.library.playlists.loaded().is_none() {
                state.library.playlists = Loadable::Loading;
            }
        }
        Action::PlaylistsCached(list) => state.library.playlists = Loadable::Loaded(list),
        Action::LibraryCleared => {
            state.refusal = Refusal::No;
            state.library = LibraryState {
                // These already belong to the account that logged in.
                top_artists: std::mem::take(&mut state.library.top_artists),
                top_songs: std::mem::take(&mut state.library.top_songs),
                shelves: std::mem::take(&mut state.library.shelves),
                new_releases: std::mem::take(&mut state.library.new_releases),
                recently_played: std::mem::take(&mut state.library.recently_played),
                saved_albums: std::mem::take(&mut state.library.saved_albums),
                saved_shows: std::mem::take(&mut state.library.saved_shows),
                followed: std::mem::take(&mut state.library.followed),
                follow_access: std::mem::take(&mut state.library.follow_access),
                ..LibraryState::default()
            }
        }
        Action::ConnectLoading => state.library.connect = Loadable::Loading,
        Action::ConnectLoaded(r) => {
            let active = r.iter().flatten().find(|d| d.active && !d.own);
            if let (true, Some(v)) = (state.plays_elsewhere(), active.and_then(|d| d.volume)) {
                state.playback.volume = v;
            }
            state.library.connect = match r {
                Ok(d) => Loadable::Loaded(d),
                Err(e) => Loadable::Failed(e.to_string()),
            }
        }
        Action::PlaylistsLoaded(r) => {
            state.library.playlists = match r {
                Ok(p) => Loadable::Loaded(p),
                Err(_) if state.library.playlists.loaded().is_some() => return,
                Err(e) => {
                    failed_load(state, &e);
                    Loadable::Failed(e.to_string())
                }
            }
        }
        Action::TracksRemoved { source, tracks } => {
            if let Some(list) = state.library.open.as_mut().filter(|l| l.source == source) {
                let before = list.tracks.len();
                Arc::make_mut(&mut list.tracks).retain(|t| !tracks.contains(&t.id));
                let gone = (before - list.tracks.len()) as u32;
                list.total = list.total.saturating_sub(gone);
            }
        }
        Action::TracksReordered { source, tracks } => {
            if let Some(list) = state.library.open.as_mut().filter(|l| l.source == source) {
                list.tracks = tracks;
            }
        }
        Action::TracksRestored {
            source,
            tracks,
            added,
        } => {
            if let Some(list) = state.library.open.as_mut().filter(|l| l.source == source) {
                list.tracks = tracks;
                list.total += added;
            }
        }
        Action::PlacesRemoved {
            source,
            tracks,
            gone,
        } => {
            if let Some(list) = state.library.open.as_mut().filter(|l| l.source == source) {
                list.tracks = tracks;
                list.total = list.total.saturating_sub(gone);
            }
        }
        Action::AskToAdd(question) => state.library.add_questions.push(question),
        Action::AddAnswered => {
            if !state.library.add_questions.is_empty() {
                state.library.add_questions.remove(0);
            }
        }
        Action::PlaylistChanged { id, details } => {
            let open = state.library.open.as_mut();
            let open = open.filter(|l| l.source == ListSource::Playlist(id.clone()));
            if let (Some(list), Some(name)) = (open, &details.name) {
                list.title = Some(name.clone());
            }
            change_playlist(state, &id, |p| p.change(&details));
        }
        Action::PlaylistCover { id, images } => {
            change_playlist(state, &id, |p| p.images = images);
        }
        Action::PlaylistCreated(p) => match &mut state.library.playlists {
            Loadable::Loaded(list) => list.insert(0, p),
            other => *other = Loadable::Loaded(vec![p]),
        },
        Action::PlaylistDeleted(id) => {
            if let Loadable::Loaded(list) = &mut state.library.playlists {
                list.retain(|p| p.id != id);
            }
        }
        Action::ListOpened {
            source,
            title,
            cached,
            refresh,
        } => match cached {
            Some(c) => {
                let complete = c.is_complete();
                let mut list = TrackList::empty(source, title.or(c.title));
                list.album = c.album;
                list.total = c.total;
                list.tracks = c.tracks;
                list.complete = complete;
                list.refreshing = refresh;
                if list.source == ListSource::Saved {
                    let ids = list.tracks.iter().map(|t| (t.id.clone(), true));
                    set_liked(&mut state.library.liked, ids);
                }
                let known = list.tracks.clone();
                state.library.open = Some(list);
                remember_tracks(state, known.iter().cloned());
            }
            None => state.library.open = Some(TrackList::empty(source, title)),
        },
        Action::ListUnchanged(source) => {
            if let Some(list) = state.library.open.as_mut().filter(|l| l.source == source) {
                list.refreshing = false;
            }
        }
        Action::ListTitle {
            source,
            title,
            album,
        } => {
            if let Some(list) = state.library.open.as_mut().filter(|l| l.source == source) {
                list.title = Some(title);
                list.album = album;
            }
        }
        Action::ArtistPage(page) => {
            if let Some(songs) = page.songs.loaded().cloned() {
                remember_tracks(state, songs.iter().cloned());
            }
            state.library.artist = Some(page);
        }
        Action::SavedAlbums(albums) => state.library.saved_albums = albums,
        Action::EpisodesHeard(heard) => Arc::make_mut(&mut state.episodes).extend(heard),
        Action::SavedShows(shows) => state.library.saved_shows = shows,
        Action::FollowedArtists(artists) => state.library.followed = artists,
        // Once allowed it stays so for the whole login; a late "no" changes nothing.
        Action::Access(Permission::Following, access) => {
            if state.library.follow_access != Access::Allowed {
                state.library.follow_access = access;
            }
        }
        // Another API key does not have it, so it may have to be asked for again.
        Action::Access(Permission::Covers, access) => state.library.cover_access = access,
        Action::TopArtists(artists) => state.library.top_artists = artists,
        Action::TopSongs(songs) => {
            remember_tracks(state, songs.iter().cloned());
            state.library.top_songs = songs;
        }
        Action::HomeShelves(shelves) => state.library.shelves = shelves,
        Action::NewReleases(albums) => state.library.new_releases = albums,
        Action::RecentlyPlayed(played) => state.library.recently_played = played,
        Action::ListPage {
            source,
            first,
            page,
        } => {
            let Some(list) = state.library.open.as_mut().filter(|l| l.source == source) else {
                return;
            };
            match page {
                Ok(page) => {
                    let last = page.next().is_none();
                    let new: Vec<_> = page.items;
                    let tracks = Arc::make_mut(&mut list.tracks);
                    if first {
                        // Prva sveža stranica zamenjuje keširanu verziju; ostale
                        // stranice stižu na skrol.
                        tracks.clear();
                        list.refreshing = false;
                    }
                    tracks.extend(new.iter().cloned());
                    list.total = page.total;
                    list.complete = last;
                    if list.source == ListSource::Saved {
                        let ids = new.iter().map(|t| (t.id.clone(), true));
                        set_liked(&mut state.library.liked, ids);
                    }
                    remember_tracks(state, new);
                }
                Err(e) if list.refreshing || !list.tracks.is_empty() => {
                    // Osvežavanje ili sledeća stranica nije uspela: ostaje ono što je
                    // na ekranu (sledeći skrol pokušava ponovo).
                    tracing::warn!(error = %e, "list page failed");
                    list.refreshing = false;
                }
                Err(e) => {
                    list.complete = true;
                    list.error = Some(e.to_string());
                    push_notice(state, e.to_string());
                }
            }
        }
        Action::Restored {
            track,
            position,
            next,
        } => {
            state.restored_next = next;
            let pb = state.local_mut();
            pb.track = Some(track);
            pb.position = position;
            pb.status = PlaybackStatus::Paused;
        }
        Action::LikedState(ids) => set_liked(&mut state.library.liked, ids),
        Action::LikedAll(ids) => state.library.liked = Arc::new(ids.into_iter().collect()),
        Action::TracksKnown(tracks) => remember_tracks(state, tracks),
        Action::Notice(text) => push_notice(state, text),
        Action::Toast(text) => {
            push_notice(state, text);
            if let Some(n) = state.notices.last_mut() {
                n.brief = true;
            }
        }
        Action::Undoable { text, undo, failed } => {
            push_notice(state, text);
            if let Some(n) = state.notices.last_mut() {
                n.brief = !failed;
                n.undo = Some(undo);
            }
        }
        Action::DismissNotice(id) => state.notices.retain(|n| n.id != id),
        // `tracks` stays: the queue is longer than its snapshot and needs them later.
        // For the services; what they read comes on its own.
        Action::Reload(_) => {}
        Action::ScreensClosed(kept) => {
            if kept != Some(KeptPage::Search) {
                state.search = SearchState::default();
            }
            let library = &mut state.library;
            library
                .open
                .take_if(|l| kept != Some(KeptPage::List(l.source.clone())));
            library
                .artist
                .take_if(|a| kept != Some(KeptPage::Artist(a.id.clone())));
        }
    }
}

fn reduce_player(state: &mut AppState, e: PlayerEvent) {
    let pb = state.local_mut();
    match e {
        PlayerEvent::StateChanged(s) => {
            pb.status = match &s {
                PlayerState::Idle => PlaybackStatus::Idle,
                PlayerState::Loading { .. } => PlaybackStatus::Loading,
                PlayerState::Playing { .. } => PlaybackStatus::Playing,
                PlayerState::Paused { .. } => PlaybackStatus::Paused,
                PlayerState::Buffering { .. } => PlaybackStatus::Buffering,
                PlayerState::Error(e) => PlaybackStatus::Error(e.to_string()),
            };
            if let Some(t) = s.track() {
                if pb.track.as_ref() != Some(t) {
                    pb.track = Some(t.clone());
                    pb.position = Duration::ZERO;
                }
            }
            if let Some(p) = s.position() {
                pb.position = p;
            }
        }
        PlayerEvent::TrackChanged {
            track,
            duration,
            quality,
        } => {
            pb.track = Some(track);
            pb.position = Duration::ZERO;
            pb.duration = duration;
            pb.quality = quality;
            state.refusal = Refusal::No;
        }
        PlayerEvent::DurationChanged { track, duration } => {
            if pb.track.as_ref() == Some(&track) {
                pb.duration = Some(duration);
            }
        }
        PlayerEvent::QualityChanged { track, quality } => {
            if pb.track.as_ref() == Some(&track) {
                pb.quality = quality;
            }
        }
        PlayerEvent::Position { track, position } => {
            if pb.track.as_ref() == Some(&track) {
                pb.position = position;
            }
        }
        PlayerEvent::QueueChanged(q) => state.queue = q,
        PlayerEvent::Suggestions(_) => {}
        PlayerEvent::VolumeChanged(v) => pb.volume = v,
        // These belong to Duckify's own queue, whatever is shown.
        PlayerEvent::ShuffleChanged(s) => {
            pb.shuffle = s;
            state.playback.shuffle = s;
        }
        PlayerEvent::RepeatChanged(r) => {
            pb.repeat = r;
            state.playback.repeat = r;
        }
        PlayerEvent::Elsewhere(e) => reduce_elsewhere(state, e),
        PlayerEvent::ControlElsewhere(ConnectCommand::SetVolume(v)) => {
            if state.local.is_some() {
                state.playback.volume = v;
            }
        }
        PlayerEvent::ControlElsewhere(_) | PlayerEvent::QueueAdopted(_) => {}
        PlayerEvent::TrackFailed { track, error } => {
            let name = state
                .tracks
                .get(&track)
                .map_or_else(|| track.to_string(), |t| t.name.clone());
            let text = if error == PlaybackError::Source(SourceError::AccountRefused) {
                if state.refusal == Refusal::No {
                    state.refusal = Refusal::Unanswered;
                }
                duckify_i18n::t("notice.account_refused")
            } else {
                duckify_i18n::tf("notice.cannot_play", &[("name", &name), ("error", &error)])
            };
            push_notice(state, text);
        }
        PlayerEvent::Underrun | PlayerEvent::FellAsleep => {}
        PlayerEvent::DeviceChanged { name } => {
            pb.device = name.clone();
            state.playback.device = name;
        }
        PlayerEvent::EndOfQueue => {
            pb.status = PlaybackStatus::Idle;
            pb.position = Duration::ZERO;
        }
    }
}

/// Search results with nothing else in them.
fn only(found: RecentSearch) -> SearchResults {
    fn page<T>(item: T) -> Page<T> {
        Page {
            items: vec![item],
            offset: 0,
            limit: 1,
            total: 1,
        }
    }
    let mut results = SearchResults::default();
    match found {
        RecentSearch::Query(_) => {}
        RecentSearch::Track(t) => results.tracks = page(*t),
        RecentSearch::Album(a) => results.albums = page(a),
        RecentSearch::Artist(a) => results.artists = page(a),
        RecentSearch::Playlist(p) => results.playlists = page(p),
    }
    results
}

/// The user did not do anything that failed. That there is no API key yet is on screen
/// all the time, so it is not said again for every list.
fn failed_load(state: &mut AppState, e: &CatalogError) {
    if *e != CatalogError::NeedsApiKey {
        push_notice(state, e.to_string());
    }
}

/// Shows another device's playback in place of our own, or brings ours back.
fn reduce_elsewhere(state: &mut AppState, e: Option<Elsewhere>) {
    let e = e.filter(|_| matches!(state.session, SessionStatus::LoggedIn(_)));
    let Some(e) = e else {
        if let Some(local) = state.local.take() {
            state.playback = *local;
        }
        return;
    };
    let local = state
        .local
        .get_or_insert_with(|| Box::new(state.playback.clone()));
    state.playback = PlaybackState {
        status: if e.playing {
            PlaybackStatus::Playing
        } else {
            PlaybackStatus::Paused
        },
        track: Some(e.track),
        position: e.position,
        duration: e.duration,
        // From the device list, or as set here (`ControlElsewhere`).
        volume: state.playback.volume,
        quality: None,
        ..(**local).clone()
    };
}

/// Menja samo ono što je drugačije: bez stvarne promene UI zadržava isti skup.
fn set_liked(
    liked: &mut Arc<HashSet<TrackId>>,
    changes: impl IntoIterator<Item = (TrackId, bool)>,
) {
    for (id, on) in changes {
        if liked.contains(&id) == on {
            continue;
        }
        let set = Arc::make_mut(liked);
        if on {
            set.insert(id);
        } else {
            set.remove(&id);
        }
    }
}

fn remember_tracks(state: &mut AppState, tracks: impl IntoIterator<Item = Track>) {
    for t in tracks {
        if state.tracks.get(&t.id) != Some(&t) {
            Arc::make_mut(&mut state.tracks).insert(t.id.clone(), t);
        }
    }
}

fn push_notice(state: &mut AppState, text: String) {
    // Ista poruka dvaput: ostaje samo nova (ne gomilaju se iste greške).
    state.notices.retain(|n| n.text != text);
    state.notice_seq += 1;
    let id = state.notice_seq;
    state.notices.push(Notice {
        id,
        text,
        brief: false,
        undo: None,
    });
    if state.notices.len() > MAX_NOTICES {
        state.notices.remove(0);
    }
}

/// Changes one of the playlists in the library.
fn change_playlist(state: &mut AppState, id: &PlaylistId, change: impl FnOnce(&mut Playlist)) {
    if let Loadable::Loaded(list) = &mut state.library.playlists {
        list.iter_mut().find(|p| p.id == *id).map(change);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use duckify_domain::testing::fake_track;
    use duckify_domain::AudioQuality;

    #[test]
    fn stale_search_results_are_dropped() {
        let mut s = AppState::default();
        reduce(&mut s, Action::SearchStarted { query: "ab".into() });
        reduce(
            &mut s,
            Action::SearchFinished {
                query: "a".into(),
                result: Ok(SearchResults::default()),
            },
        );
        assert!(s.search.loading);
        assert!(s.search.results.is_none());
        reduce(
            &mut s,
            Action::SearchFinished {
                query: "ab".into(),
                result: Ok(SearchResults::default()),
            },
        );
        assert!(!s.search.loading);
        assert!(s.search.results.is_some());
    }

    #[test]
    fn failed_search_leaves_no_older_results() {
        let mut s = AppState::default();
        s.search.query = "ab".into();
        s.search.results = Some(SearchResults::default());
        let failure = SearchFailure {
            error: CatalogError::QuotaExceeded { retry_after: None },
            again: SearchAgain::After(std::time::SystemTime::now()),
        };
        reduce(
            &mut s,
            Action::SearchFinished {
                query: "ab".into(),
                result: Err(failure),
            },
        );
        assert!(s.search.results.is_none());
        // The page says it.
        assert!(s.notices.is_empty());

        let again = |s: &AppState| s.search.error.as_ref().unwrap().again;
        reduce(&mut s, Action::SearchAllowed { query: "a".into() });
        assert_ne!(again(&s), SearchAgain::Now);
        reduce(&mut s, Action::SearchAllowed { query: "ab".into() });
        assert_eq!(again(&s), SearchAgain::Now);
    }

    #[test]
    fn list_pages_accumulate_and_complete() {
        let mut s = AppState::default();
        let src = ListSource::Saved;
        reduce(
            &mut s,
            Action::ListOpened {
                source: src.clone(),
                title: None,
                cached: None,
                refresh: true,
            },
        );
        let p1 = Page {
            items: vec![fake_track("1", "a", "x", "y")],
            offset: 0,
            limit: 1,
            total: 2,
        };
        reduce(
            &mut s,
            Action::ListPage {
                source: src.clone(),
                first: true,
                page: Ok(p1),
            },
        );
        assert!(!s.library.open.as_ref().unwrap().complete);
        let p2 = Page {
            items: vec![fake_track("2", "b", "x", "y")],
            offset: 1,
            limit: 1,
            total: 2,
        };
        reduce(
            &mut s,
            Action::ListPage {
                source: src.clone(),
                first: false,
                page: Ok(p2),
            },
        );
        let list = s.library.open.as_ref().unwrap();
        assert!(list.complete);
        assert_eq!(list.tracks.len(), 2);
        assert!(s.tracks.contains_key(&TrackId::new("2")));
    }

    #[test]
    fn cached_list_shows_at_once_and_is_replaced_when_fresh_arrives() {
        let mut s = AppState::default();
        let src = ListSource::Saved;
        reduce(
            &mut s,
            Action::ListOpened {
                source: src.clone(),
                title: None,
                cached: Some(CachedList {
                    title: Some("Omiljene".into()),
                    album: None,
                    version: None,
                    tracks: Arc::new(vec![fake_track("old", "a", "x", "y")]),
                    total: 1,
                    scanned: 1,
                    fetched_at_ms: 0,
                    dated: true,
                    episodes: true,
                }),
                refresh: true,
            },
        );
        let list = s.library.open.as_ref().unwrap();
        assert!(list.complete && list.refreshing);
        assert_eq!(list.tracks.len(), 1);
        let page = |id: &str, offset: u32| Page {
            items: vec![fake_track(id, "b", "x", "y")],
            offset,
            limit: 1,
            total: 2,
        };
        reduce(
            &mut s,
            Action::ListPage {
                source: src.clone(),
                first: true,
                page: Ok(page("n1", 0)),
            },
        );
        // Prva sveža stranica odmah zamenjuje keširanu verziju.
        let list = s.library.open.as_ref().unwrap();
        assert_eq!(list.tracks[0].id.as_str(), "n1");
        assert!(!list.refreshing && !list.complete);
        reduce(
            &mut s,
            Action::ListPage {
                source: src,
                first: false,
                page: Ok(page("n2", 1)),
            },
        );
        let list = s.library.open.as_ref().unwrap();
        assert!(!list.refreshing && list.complete);
        let ids: Vec<_> = list.tracks.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids, vec!["n1", "n2"]);
        assert_eq!(list.total, 2);
    }

    #[test]
    fn first_page_with_skipped_items_still_replaces_the_saved_list() {
        let mut s = AppState::default();
        let page = |id: &str, offset| Page {
            items: vec![fake_track(id, "a", "x", "y")],
            offset,
            limit: 2,
            total: 2,
        };
        reduce(
            &mut s,
            Action::ListOpened {
                source: ListSource::Saved,
                title: None,
                cached: None,
                refresh: true,
            },
        );
        // The refresh failed and was tried again on scroll; one of the two items is
        // an episode, so the page says that it starts at 1.
        for page in [
            Ok(page("a", 0)),
            Err(CatalogError::NotFound),
            Ok(page("a", 1)),
        ] {
            let source = ListSource::Saved;
            reduce(
                &mut s,
                Action::ListPage {
                    source,
                    first: true,
                    page,
                },
            );
        }
        assert_eq!(s.library.open.unwrap().tracks.len(), 1);
    }

    #[test]
    fn page_for_other_list_is_ignored() {
        let mut s = AppState::default();
        reduce(
            &mut s,
            Action::ListOpened {
                source: ListSource::Saved,
                title: None,
                cached: None,
                refresh: true,
            },
        );
        let page = Err(CatalogError::NotFound);
        reduce(
            &mut s,
            Action::ListPage {
                source: ListSource::Album("a".into()),
                first: true,
                page,
            },
        );
        assert!(s.library.open.as_ref().unwrap().error.is_none());
    }

    #[test]
    fn player_events_update_playback() {
        let mut s = AppState::default();
        let t = TrackId::new("t");
        reduce(
            &mut s,
            Action::Player(PlayerEvent::TrackChanged {
                track: t.clone(),
                duration: Some(Duration::from_secs(10)),
                quality: Some(AudioQuality::Format("Ogg Vorbis · 320 kbps".into())),
            }),
        );
        reduce(
            &mut s,
            Action::Player(PlayerEvent::StateChanged(PlayerState::Playing {
                track: t.clone(),
                pos: Duration::ZERO,
            })),
        );
        reduce(
            &mut s,
            Action::Player(PlayerEvent::Position {
                track: t.clone(),
                position: Duration::from_secs(3),
            }),
        );
        assert_eq!(s.playback.status, PlaybackStatus::Playing);
        assert_eq!(s.playback.position, Duration::from_secs(3));
        assert_eq!(s.playback.duration, Some(Duration::from_secs(10)));
        let duration = Duration::from_secs(7);
        reduce(
            &mut s,
            Action::Player(PlayerEvent::DurationChanged { track: t, duration }),
        );
        assert_eq!(s.playback.duration, Some(duration));
    }

    #[test]
    fn another_devices_playback_is_shown_and_ours_comes_back() {
        let mut s = AppState::default();
        let elsewhere = |playing| {
            Action::Player(PlayerEvent::Elsewhere(Some(Elsewhere {
                track: "phone".into(),
                duration: Some(Duration::from_secs(100)),
                playing,
                position: Duration::from_secs(30),
                our_queue: false,
            })))
        };
        // Nobody is logged in: not shown.
        reduce(&mut s, elsewhere(true));
        assert!(!s.plays_elsewhere());

        s.session = SessionStatus::LoggedIn(duckify_domain::UserProfile {
            id: "me".into(),
            display_name: None,
            premium: true,
        });
        let restored = Action::Restored {
            track: "mine".into(),
            position: Duration::from_secs(5),
            next: Vec::new(),
        };
        reduce(&mut s, restored);
        s.playback.volume = 0.5;
        reduce(&mut s, elsewhere(true));
        assert_eq!(s.playback.track, Some("phone".into()));
        assert_eq!(s.playback.position, Duration::from_secs(30));
        assert_eq!(s.playback.status, PlaybackStatus::Playing);

        let phone = duckify_domain::ConnectDevice {
            id: Some("p".into()),
            name: "Phone".into(),
            kind: "Smartphone".into(),
            active: true,
            restricted: false,
            volume: Some(0.8),
            own: false,
        };
        reduce(&mut s, Action::ConnectLoaded(Ok(vec![phone])));
        assert_eq!(s.playback.volume, 0.8);
        let louder = PlayerEvent::ControlElsewhere(ConnectCommand::SetVolume(0.9));
        reduce(&mut s, Action::Player(louder));
        reduce(&mut s, elsewhere(false));
        assert_eq!(s.playback.volume, 0.9);
        assert_eq!(s.playback.status, PlaybackStatus::Paused);
        // Our own player's events and settings stay behind it.
        reduce(&mut s, Action::Player(PlayerEvent::VolumeChanged(0.4)));
        reduce(
            &mut s,
            Action::Player(PlayerEvent::ShuffleChanged(
                duckify_player::ShuffleMode::Smart,
            )),
        );
        assert_eq!(s.playback.volume, 0.9);
        assert!(s.playback.shuffle.is_on());

        reduce(&mut s, Action::Player(PlayerEvent::Elsewhere(None)));
        assert_eq!(s.playback.track, Some("mine".into()));
        assert_eq!(s.playback.position, Duration::from_secs(5));
        assert_eq!(s.playback.volume, 0.4);
        assert!(s.playback.shuffle.is_on() && !s.plays_elsewhere());
    }

    #[test]
    fn notices_are_capped() {
        let mut s = AppState::default();
        for i in 0..10 {
            reduce(&mut s, Action::Notice(format!("n{i}")));
        }
        assert_eq!(s.notices.len(), MAX_NOTICES);
        let id = s.notices[0].id;
        reduce(&mut s, Action::DismissNotice(id));
        assert_eq!(s.notices.len(), MAX_NOTICES - 1);
    }

    #[test]
    fn a_refused_account_is_asked_about_once() {
        let fail = |error: SourceError| {
            Action::Player(PlayerEvent::TrackFailed {
                track: "a".into(),
                error: error.into(),
            })
        };
        let mut s = AppState::default();
        for other in [
            SourceError::AccessDenied("no key".into()),
            SourceError::Unavailable("country".into()),
            SourceError::Network("offline".into()),
            SourceError::NotAuthenticated,
        ] {
            reduce(&mut s, fail(other));
            assert_eq!(s.refusal, Refusal::No);
        }
        reduce(&mut s, fail(SourceError::AccountRefused));
        assert_eq!(s.refusal, Refusal::Unanswered);
        reduce(&mut s, Action::RefusalAnswered);
        reduce(&mut s, fail(SourceError::AccountRefused));
        assert_eq!(s.refusal, Refusal::Answered);
        // Another account is another matter.
        reduce(&mut s, Action::SignedOut);
        assert_eq!(s.refusal, Refusal::No);
    }
}
