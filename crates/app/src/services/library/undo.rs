//! Puts songs taken out of a playlist back where they stood.
//!
//! The server removes every copy of a song and does not say where they were, so the
//! places are remembered from the list on screen before the removal. The playlist may
//! change before the undo, so a place is remembered as "behind this song".

use duckify_domain::ports::{PlaylistReader, PlaylistWriter};
use duckify_domain::{CatalogError, PlaylistId, Track, TrackId};
use std::collections::HashSet;
use std::sync::Arc;

/// The most songs one request puts in.
const INSERT_AT_ONCE: usize = 100;
/// How many places more than expected are read when others added songs meanwhile.
const MARGIN: usize = 100;

/// What is needed to undo one removal.
#[derive(Clone)]
pub(super) struct Removal {
    pub playlist: PlaylistId,
    /// From the top down.
    pub runs: Vec<Run>,
    /// The songs that stayed, in their order.
    kept: Arc<Vec<TrackId>>,
    /// How many items of the playlist (episodes) the list leaves out.
    skipped: usize,
    /// How many items should have stayed, if the list was not loaded to its end:
    /// when there are fewer, copies nobody saw went too.
    left: Option<u32>,
    /// Some of the songs can't be put back.
    pub partly: bool,
}

/// Songs that stood together, with none that stayed between them.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Run {
    /// How many songs that stayed stood before them.
    pub after: usize,
    pub songs: Vec<Track>,
}

/// The list the songs were removed from, as it was before.
pub(super) struct Before {
    pub tracks: Arc<Vec<Track>>,
    pub total: u32,
    /// How far the list was read on the server.
    pub scanned: u32,
}

/// Spotify lets a file from the user's computer be removed, but not added.
fn can_be_added(id: &TrackId) -> bool {
    !id.as_str().is_empty() && !id.as_str().starts_with("spotify:local:")
}

impl Removal {
    /// `gone`: the songs that are really removed, each with all its copies.
    pub fn new(playlist: PlaylistId, before: &Before, gone: &[TrackId]) -> Self {
        let gone: HashSet<&TrackId> = gone.iter().collect();
        Self::of_places(playlist, before, |i| gone.contains(&before.tracks[i].id))
    }

    /// `gone`: whether the song at this place is removed; its copies may stay.
    pub fn of_places(playlist: PlaylistId, before: &Before, gone: impl Fn(usize) -> bool) -> Self {
        let mut kept = Vec::with_capacity(before.tracks.len());
        let mut runs: Vec<Run> = Vec::new();
        let mut partly = false;
        for (i, t) in before.tracks.iter().enumerate() {
            if !gone(i) {
                kept.push(t.id.clone());
            } else if !can_be_added(&t.id) {
                partly = true;
            } else if let Some(run) = runs.last_mut().filter(|r| r.after == kept.len()) {
                run.songs.push(t.clone());
            } else {
                runs.push(Run {
                    after: kept.len(),
                    songs: vec![t.clone()],
                });
            }
        }
        let removed = (before.tracks.len() - kept.len()) as u32;
        Self {
            playlist,
            runs,
            kept: Arc::new(kept),
            skipped: before.scanned.saturating_sub(before.tracks.len() as u32) as usize,
            left: (before.scanned < before.total).then(|| before.total.saturating_sub(removed)),
            partly,
        }
    }

    /// The loaded songs with the removed ones among them again; `None` when a place
    /// is not in that list (it is not loaded that far, or it changed).
    pub fn put_into(&self, tracks: &[Track]) -> Option<Vec<Track>> {
        let order: Vec<_> = tracks.iter().map(|t| Some(&t.id)).collect();
        let mut out = tracks.to_vec();
        for run in self.runs.iter().rev() {
            let (place, exact) = place(&self.kept, run.after, &order);
            if !exact {
                return None;
            }
            out.splice(place..place, run.songs.iter().cloned());
        }
        Some(out)
    }

    /// Spotify counts songs that are put back as added now.
    pub fn date(&mut self, now: &str) {
        for song in self.runs.iter_mut().flat_map(|r| &mut r.songs) {
            song.added_at = Some(now.into());
        }
    }

    pub fn len(&self) -> usize {
        self.runs.iter().map(|r| r.songs.len()).sum()
    }
}

/// Where in `order` the songs go that stood behind the first `after` of `kept`, and
/// whether the song right before them is still there. If not, the closest one before
/// it counts.
fn place(kept: &[TrackId], after: usize, order: &[Option<&TrackId>]) -> (usize, bool) {
    for k in (1..=after).rev() {
        let song = &kept[k - 1];
        // The same song can stand there more than once.
        let copy = kept[..k].iter().filter(|id| *id == song).count();
        let mut found = order
            .iter()
            .enumerate()
            .filter(|(_, id)| **id == Some(song));
        if let Some((i, _)) = found.nth(copy - 1) {
            return (i + 1, k == after);
        }
    }
    (0, after == 0)
}

/// Puts the songs back on the server. After an error `removal` holds only what is
/// still missing.
pub(super) async fn restore<C: PlaylistReader + PlaylistWriter>(
    catalog: &C,
    removal: &mut Removal,
) -> Result<(), CatalogError> {
    if let Some(left) = removal.left {
        let last = left.saturating_sub(1);
        let unseen = left > 0 && catalog.places(&removal.playlist, last, 1).await?.is_empty();
        removal.partly |= unseen;
        removal.left = None;
    }
    let mut places = places(catalog, removal).await?;
    // From the bottom up, so the places above stay right.
    while let (Some(run), Some(at)) = (removal.runs.last_mut(), places.last()) {
        while !run.songs.is_empty() {
            let from = run.songs.len().saturating_sub(INSERT_AT_ONCE);
            let ids: Vec<_> = run.songs[from..].iter().map(|t| t.id.clone()).collect();
            catalog.insert(&removal.playlist, *at, &ids).await?;
            run.songs.truncate(from);
        }
        removal.runs.pop();
        places.pop();
    }
    Ok(())
}

/// Where on the server every run goes, before any of them is there.
async fn places<C: PlaylistReader>(
    catalog: &C,
    removal: &Removal,
) -> Result<Vec<u32>, CatalogError> {
    let (kept, runs) = (&removal.kept, &removal.runs);
    let (Some(first), Some(last)) = (runs.first(), runs.last()) else {
        return Ok(Vec::new());
    };
    if removal.skipped == 0 {
        // Most often nothing else changed: a look at the songs around is enough.
        let from = first.after.saturating_sub(1);
        let to = (last.after + 1).min(kept.len());
        let there = catalog
            .places(&removal.playlist, from as u32, (to - from) as u32)
            .await?;
        if there
            .iter()
            .map(Option::as_ref)
            .eq(kept[from..to].iter().map(Some))
        {
            return Ok(runs.iter().map(|r| r.after as u32).collect());
        }
    }
    let count = kept.len() + removal.skipped + MARGIN;
    let order = catalog.places(&removal.playlist, 0, count as u32).await?;
    let order: Vec<_> = order.iter().map(Option::as_ref).collect();
    let at = runs.iter().map(|r| place(kept, r.after, &order).0 as u32);
    Ok(at.collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use duckify_domain::testing::fake_track;

    fn tracks(ids: &str) -> Vec<Track> {
        let ids = ids.split(' ').filter(|id| !id.is_empty());
        ids.map(|id| fake_track(id, id, "a", "al")).collect()
    }

    fn removal(before: &str, gone: &str) -> Removal {
        let tracks = tracks(before);
        let n = tracks.len() as u32;
        let before = Before {
            tracks: Arc::new(tracks),
            total: n,
            scanned: n,
        };
        let gone: Vec<TrackId> = gone.split(' ').map(TrackId::new).collect();
        Removal::new("p".into(), &before, &gone)
    }

    fn put(r: &Removal, into: &str) -> Option<String> {
        let out = r.put_into(&tracks(into))?;
        let ids: Vec<_> = out.iter().map(|t| t.id.as_str()).collect();
        Some(ids.join(" "))
    }

    #[test]
    fn songs_return_between_the_same_songs() {
        let r = removal("a b c d e", "a c d");
        assert_eq!(r.runs.len(), 2);
        assert_eq!(put(&r, "b e").as_deref(), Some("a b c d e"));
        // Others were added and moved meanwhile.
        assert_eq!(put(&r, "e x b y").as_deref(), Some("a e x b c d y"));
        assert_eq!(put(&r, "e"), None);
    }

    #[test]
    fn copies_return_to_their_own_places() {
        let r = removal("a x a b x a", "x");
        assert_eq!(put(&r, "a a b a").as_deref(), Some("a x a b x a"));
        // Behind the second "a", not the first one.
        let r = removal("a b a x", "x");
        assert_eq!(put(&r, "a b a").as_deref(), Some("a b a x"));
    }

    #[test]
    fn a_copy_returns_while_the_others_stayed() {
        let list = tracks("x a x x b");
        let before = Before {
            total: 5,
            scanned: 5,
            tracks: Arc::new(list),
        };
        let r = Removal::of_places("p".into(), &before, |i| i == 2 || i == 3);
        assert_eq!(put(&r, "x a b").as_deref(), Some("x a x x b"));
        let r = Removal::of_places("p".into(), &before, |i| i == 0);
        assert_eq!(put(&r, "a x x b").as_deref(), Some("x a x x b"));
    }

    #[test]
    fn local_files_stay_out() {
        let r = removal("a x spotify:local:1 y b", "x spotify:local:1 y");
        assert!(r.partly);
        assert_eq!(put(&r, "a b").as_deref(), Some("a x y b"));
        assert_eq!(removal("a spotify:local:1", "spotify:local:1").len(), 0);
    }
}
