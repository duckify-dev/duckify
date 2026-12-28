//! Moves of songs inside a playlist, saved on the server one after another. Removed
//! songs are put back in the same row, so that no move is made between them.
//!
//! The server only knows places, not songs: "move what stands at 7 in front of 3".
//! The list on screen may be older than the playlist (another device or a friend
//! changed it), so before a move it is checked that the same songs stand there.

use super::playlist_undo::{restore, Removal};
use duckify_domain::ports::{PlaylistReader, PlaylistWriter};
use duckify_domain::{CatalogError, PlaylistId, Track, TrackId};
use std::sync::Arc;
use tokio::sync::mpsc;

/// The most places read by one request.
const READ_AT_ONCE: usize = 100;

/// A change of a playlist that waits its turn.
pub(super) enum Edit {
    Move(Move),
    Restore(Removal),
}

pub(super) enum Edited {
    Moved(Moved),
    /// The removal, after an error only with what is still missing.
    Restored(Removal, Result<(), CatalogError>),
}

/// One song goes to another place.
pub(super) struct Move {
    pub playlist: PlaylistId,
    /// Songs of the list before the move, from its start.
    pub before: Arc<Vec<Track>>,
    /// The same songs after it.
    pub after: Arc<Vec<Track>>,
    /// Index of the song in `before`, and in `after`.
    pub from: usize,
    pub to: usize,
    /// How many items of the playlist (episodes) the list leaves out.
    pub skipped: u32,
}

/// How a move ended.
pub(super) struct Moved {
    pub playlist: PlaylistId,
    pub after: Arc<Vec<Track>>,
    /// The new version of the playlist.
    pub result: Result<Option<String>, MoveError>,
}

#[derive(Debug, PartialEq)]
pub(super) enum MoveError {
    /// Other songs stand there now.
    Changed,
    Catalog(CatalogError),
}

impl From<CatalogError> for MoveError {
    fn from(e: CatalogError) -> Self {
        Self::Catalog(e)
    }
}

/// `tracks` with the song at `from` standing at `to`.
pub(super) fn moved(tracks: &[Track], from: usize, to: usize) -> Vec<Track> {
    let mut out = tracks.to_vec();
    let track = out.remove(from);
    out.insert(to, track);
    out
}

/// What the last move left on the server.
struct Known {
    playlist: PlaylistId,
    order: Arc<Vec<Track>>,
    snapshot: String,
    /// Place of every song in `order`, if nothing is left out.
    skipped: u32,
}

/// Makes the changes in the order they were asked for.
pub(super) async fn save_edits<C: PlaylistReader + PlaylistWriter>(
    mut edits: mpsc::UnboundedReceiver<Edit>,
    catalog: Arc<C>,
    done: mpsc::UnboundedSender<Edited>,
) {
    let mut known: Option<Known> = None;
    while let Some(edit) = edits.recv().await {
        let m = match edit {
            Edit::Move(m) => m,
            Edit::Restore(mut removal) => {
                known = None;
                let result = restore(&*catalog, &mut removal).await;
                if done.send(Edited::Restored(removal, result)).is_err() {
                    return;
                }
                continue;
            }
        };
        let last = known.take().filter(|k| {
            k.playlist == m.playlist && Arc::ptr_eq(&k.order, &m.before) && k.skipped == 0
        });
        let result = save(&*catalog, &m, last.map(|k| k.snapshot)).await;
        if let Ok(Some(snapshot)) = &result {
            known = Some(Known {
                playlist: m.playlist.clone(),
                order: m.after.clone(),
                snapshot: snapshot.clone(),
                skipped: m.skipped,
            });
        }
        let moved = Moved {
            playlist: m.playlist,
            after: m.after,
            result,
        };
        if done.send(Edited::Moved(moved)).is_err() {
            return;
        }
    }
}

/// `snapshot`: the version `m.before` is known to be the order of.
async fn save<C: PlaylistReader + PlaylistWriter>(
    catalog: &C,
    m: &Move,
    snapshot: Option<String>,
) -> Result<Option<String>, MoveError> {
    let (from, to, snapshot) = match snapshot {
        // In a row of moves the server may still show the order before the last one.
        Some(s) => (m.from as u32, m.to as u32, Some(s)),
        None => {
            let (from, to) = places(catalog, m).await?;
            (from, to, catalog.snapshot(&m.playlist).await?)
        }
    };
    // Going down, the song lands behind the one that stands there now.
    let before = if m.to > m.from { to + 1 } else { to };
    let new = catalog.reorder(&m.playlist, from, before, snapshot.as_deref());
    Ok(new.await?)
}

/// Where the moved song and the one it changes places with stand on the server.
async fn places<C: PlaylistReader>(catalog: &C, m: &Move) -> Result<(u32, u32), MoveError> {
    let (low, high) = (m.from.min(m.to), m.from.max(m.to));
    let read = |offset: usize, count: usize| {
        let (offset, count) = (offset as u32, count as u32);
        catalog.places(&m.playlist, offset, count)
    };
    // The songs with their places, as far as they matter.
    let songs = |offset: usize, places: Vec<Option<TrackId>>| {
        let places = places.into_iter().enumerate();
        places.filter_map(move |(i, id)| Some((offset + i, id?)))
    };
    let found: [Option<(usize, TrackId)>; 2] = if m.skipped > 0 {
        // Only counting from the start tells how many are left out before them.
        let all = read(0, high + 1 + m.skipped as usize).await?;
        let all: Vec<_> = songs(0, all).collect();
        [all.get(low).cloned(), all.get(high).cloned()]
    } else if high - low < READ_AT_ONCE {
        let all = read(low, high - low + 1).await?;
        let all: Vec<_> = songs(low, all).collect();
        let at = |place| all.iter().find(|(p, _)| *p == place).cloned();
        [at(low), at(high)]
    } else {
        let (a, b) = (read(low, 1).await?, read(high, 1).await?);
        [songs(low, a).next(), songs(high, b).next()]
    };
    let [Some((low_at, low_id)), Some((high_at, high_id))] = found else {
        return Err(MoveError::Changed);
    };
    if low_id != m.before[low].id || high_id != m.before[high].id {
        return Err(MoveError::Changed);
    }
    let (low_at, high_at) = (low_at as u32, high_at as u32);
    Ok(if m.from < m.to {
        (low_at, high_at)
    } else {
        (high_at, low_at)
    })
}
