//! Songs that stand in a playlist more than once: the question before one is added again,
//! and taking out the copies the user chose.
//!
//! A copy goes by its place, because by its ID every copy of the song would. The server
//! counts places in the playlist as it is right then, so before that the whole playlist
//! is compared with the list the user chose from.

use super::cache::ListCache;
use super::edits::Edit;
use super::undo::{Before, Removal};
use super::{LibraryRequest, LibraryService, MAX_PAGES};
use crate::store::{Action, AddQuestion, CachedList, ListSource};
use duckify_domain::ports::{AlbumReader, PlaylistReader, PlaylistWriter, SavedTracks};
use duckify_domain::{CatalogError, PageReq, PlaylistId, Track, TrackId};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

/// The most songs read by one request.
const READ_AT_ONCE: u32 = 100;
/// The most places one request takes out.
const REMOVE_AT_ONCE: usize = 100;
/// How many songs at the end of a known playlist are read, to see that it is the same.
const TAIL: u32 = 50;
/// The question is not worth a longer wait: the songs are added without it then.
const CHECK_TIME: Duration = Duration::from_secs(10);

/// Which of the songs are in the playlist already.
pub(super) struct There {
    pub songs: Vec<TrackId>,
    /// `false` = only on another release, so it may not be the same song.
    pub certain: bool,
}

/// `known`: those of `songs` with their names, to find them on other releases too.
/// `None` when nothing is there, or nobody can tell.
pub(super) async fn already_there<C: PlaylistReader>(
    catalog: &C,
    cache: &ListCache,
    playlist: &PlaylistId,
    songs: &[TrackId],
    known: &[Track],
) -> Option<There> {
    let read = tokio::time::timeout(CHECK_TIME, whole(catalog, cache, playlist)).await;
    let list = match read {
        Ok(Ok(list)) => list,
        Ok(Err(e)) => {
            tracing::warn!(error = %e, "not checked for duplicates");
            return None;
        }
        Err(_) => {
            tracing::warn!("not checked for duplicates in time");
            return None;
        }
    };
    let ids: HashSet<&TrackId> = list.iter().map(|t| &t.id).collect();
    let certain = songs.iter().any(|id| ids.contains(id));
    let there = |id: &TrackId| {
        ids.contains(id)
            || known
                .iter()
                .find(|t| t.id == *id)
                .is_some_and(|t| list.iter().any(|other| other.same_song(t)))
    };
    let songs: Vec<_> = songs.iter().filter(|id| there(id)).cloned().collect();
    (!songs.is_empty()).then_some(There { songs, certain })
}

/// All songs of the playlist. If they are known, one request shows that they are the same
/// or brings those added at the end; good enough for a question, not for a removal.
async fn whole<C: PlaylistReader>(
    catalog: &C,
    cache: &ListCache,
    playlist: &PlaylistId,
) -> Result<Arc<Vec<Track>>, CatalogError> {
    let source = ListSource::Playlist(playlist.clone());
    let known = cache.get(&source);
    let title = known.as_ref().and_then(|c| c.title.clone());
    let mut songs = Vec::new();
    let mut next = Some(PageReq::first(READ_AT_ONCE));
    let mut total = 0;
    if let Some(c) = known.filter(|c| c.is_complete() && c.total > 0) {
        let from = c.total.saturating_sub(TAIL);
        let request = PageReq::new(from, READ_AT_ONCE);
        let page = PlaylistReader::tracks(catalog, playlist, request).await?;
        if page.total == c.total && ends_with(&c.tracks, &page.items) {
            return Ok(c.tracks);
        }
        // If some of them could not be read, the songs do not tell where the old end was.
        let plain = c.tracks.len() == c.total as usize;
        let old = c.tracks.len().saturating_sub(from as usize);
        if plain && page.total > c.total && page.items.len() >= old {
            let (tail, new) = page.items.split_at(old);
            if ends_with(&c.tracks, tail) {
                songs = c.tracks.to_vec();
                songs.extend_from_slice(new);
                total = page.total;
                next = page.next();
            }
        }
    }
    for _ in 0..MAX_PAGES {
        let Some(request) = next else {
            break;
        };
        let page = PlaylistReader::tracks(catalog, playlist, request).await?;
        next = page.next();
        total = page.total;
        songs.extend(page.items);
    }
    let songs = Arc::new(songs);
    if next.is_none() {
        // For the next question. The page of the playlist still loads it anew.
        let list = CachedList {
            title,
            album: None,
            tracks: songs.clone(),
            total,
            scanned: total,
            fetched_at_ms: 0,
            version: None,
            dated: true,
            episodes: true,
        };
        cache.put(&source, list);
    }
    Ok(songs)
}

fn ends_with(songs: &[Track], tail: &[Track]) -> bool {
    let end = songs.iter().rev().map(|t| &t.id);
    songs.len() >= tail.len() && tail.iter().rev().map(|t| &t.id).eq(end.take(tail.len()))
}

#[derive(Debug, PartialEq)]
pub(super) enum CopiesError {
    /// The playlist is not the one the user chose from.
    Changed,
    Catalog(CatalogError),
}

impl From<CatalogError> for CopiesError {
    fn from(e: CatalogError) -> Self {
        Self::Catalog(e)
    }
}

/// Takes the songs at `gone` (rising) out of `list`. After an error `gone` holds only
/// those that are really out.
pub(super) async fn remove_copies<C: PlaylistReader + PlaylistWriter>(
    catalog: &C,
    playlist: &PlaylistId,
    list: &Before,
    gone: &mut Vec<usize>,
) -> Result<(), CopiesError> {
    let (places, mut snapshot) = match find(catalog, playlist, list, gone).await {
        Ok(found) => found,
        Err(e) => {
            gone.clear();
            return Err(e);
        }
    };
    let mut left = places.len();
    let result = loop {
        // From the bottom up, so the places above stay right.
        let from = left.saturating_sub(REMOVE_AT_ONCE);
        let removed = catalog.remove_places(playlist, &places[from..left], &snapshot);
        match removed.await {
            // The version stays the same only if nothing was taken out.
            Ok(Some(new)) if new == snapshot => break Err(CopiesError::Changed),
            Ok(new) => {
                left = from;
                if left == 0 {
                    break Ok(());
                }
                // Another change in between would move the places.
                match (new, catalog.snapshot(playlist).await) {
                    (Some(new), Ok(Some(now))) if new == now => snapshot = now,
                    (_, Err(e)) => break Err(e.into()),
                    _ => break Err(CopiesError::Changed),
                }
            }
            Err(e) => break Err(e.into()),
        }
    };
    gone.drain(..left);
    result
}

/// Where the songs at `gone` stand on the server, and in which version.
async fn find<C: PlaylistReader>(
    catalog: &C,
    playlist: &PlaylistId,
    list: &Before,
    gone: &[usize],
) -> Result<(Vec<u32>, String), CopiesError> {
    let before = catalog.snapshot(playlist).await?;
    // One more, to see that nothing follows.
    let order = catalog.places(playlist, 0, list.total + 1).await?;
    let after = catalog.snapshot(playlist).await?;
    let Some(snapshot) = after.filter(|_| before.is_some()) else {
        return Err(CopiesError::Changed);
    };
    let songs = order.iter().enumerate();
    let songs: Vec<_> = songs
        .filter_map(|(at, id)| Some((at as u32, id.as_ref()?)))
        .collect();
    let same = songs.iter().map(|(_, id)| *id);
    let same = same.eq(list.tracks.iter().map(|t| &t.id));
    if before.as_ref() != Some(&snapshot) || !same || order.len() != list.total as usize {
        return Err(CopiesError::Changed);
    }
    Ok((gone.iter().map(|&i| songs[i].0).collect(), snapshot))
}

impl<C> LibraryService<C>
where
    C: PlaylistReader + PlaylistWriter + SavedTracks + AlbumReader + 'static,
{
    pub(super) fn ask_to_add(&self, playlist: PlaylistId, tracks: Vec<TrackId>, there: There) {
        self.bus.publish(Action::AskToAdd(AddQuestion {
            name: self.playlist_name(&playlist),
            playlist,
            tracks,
            there: there.songs,
            certain: there.certain,
        }));
    }

    /// `seen`: the list the user chose the places from. They are taken out only if the
    /// open list, whole, is still that one.
    pub(super) fn remove_places(
        &mut self,
        playlist: PlaylistId,
        seen: &[Track],
        mut places: Vec<usize>,
    ) {
        places.sort_unstable();
        places.dedup();
        let mut before = None;
        self.edit_cursor(&ListSource::Playlist(playlist.clone()), |c| {
            if c.next.is_none() && !c.loading && same_songs(&c.tracks, seen) {
                before = Some(Before {
                    tracks: c.tracks.clone(),
                    total: c.total,
                    scanned: c.total,
                });
            }
        });
        let inside = places.last().is_some_and(|&last| last < seen.len());
        match before.filter(|_| inside) {
            Some(before) => self.editor.send(Edit::RemovePlaces {
                playlist,
                before,
                places,
            }),
            None => self.copies_stay(),
        }
    }

    fn copies_stay(&self) {
        let text = duckify_i18n::t("notice.duplicates_changed");
        self.bus.publish(Action::Notice(text));
    }

    pub(super) fn places_removed(
        &mut self,
        playlist: PlaylistId,
        before: &Before,
        gone: &[usize],
        result: Result<(), CopiesError>,
    ) {
        let source = ListSource::Playlist(playlist.clone());
        let mut reload = result.is_err();
        if !gone.is_empty() {
            self.playlist_changed(&playlist);
            let mut shown = None;
            self.edit_cursor(&source, |c| {
                if c.loading || !same_songs(&c.tracks, &before.tracks) {
                    // Opened again meanwhile: it may have been read before this.
                    reload = true;
                    return;
                }
                c.tracks = Arc::new(without(&before.tracks, gone));
                c.total = c.total.saturating_sub(gone.len() as u32);
                shown = Some((c.tracks.clone(), c.to_cache(false)));
            });
            if let Some((tracks, cached)) = shown {
                self.cache.put(&source, cached);
                self.bus.publish(Action::PlacesRemoved {
                    source: source.clone(),
                    tracks,
                    gone: gone.len() as u32,
                });
            }
            let text = duckify_i18n::tn("notice.duplicates_removed", gone.len() as u64);
            let removal =
                Removal::of_places(playlist.clone(), before, |i| gone.binary_search(&i).is_ok());
            self.say_removed(removal, text);
        }
        match result {
            Ok(()) => {}
            Err(CopiesError::Changed) => self.copies_stay(),
            Err(CopiesError::Catalog(e)) => {
                self.report(Err(e), "notice.action_remove_from_playlist");
            }
        }
        if reload {
            self.list_changed(&source);
            let mut open = false;
            self.edit_cursor(&source, |_| open = true);
            if open {
                self.handle(LibraryRequest::OpenPlaylist(playlist));
            }
        }
    }
}

fn same_songs(a: &[Track], b: &[Track]) -> bool {
    a.iter().map(|t| &t.id).eq(b.iter().map(|t| &t.id))
}

fn without(tracks: &[Track], gone: &[usize]) -> Vec<Track> {
    let left = tracks.iter().enumerate();
    left.filter(|(i, _)| gone.binary_search(i).is_err())
        .map(|(_, t)| t.clone())
        .collect()
}
