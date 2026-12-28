//! Reordering an open playlist by dragging: which song is held and where it would land.

use crate::vm::TrackListVm;
use duckify_app::{PlayContext, PlaylistMove};
use duckify_domain::Track;
use gpui::{App, ListState, Pixels, Window};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// A dropped song is drawn at its new place this long at most: by then the list has
/// its new order.
const ANSWER_WAIT: Duration = Duration::from_millis(400);

/// Marks the drag of a song from the open playlist.
pub struct DraggedTrack;

/// The held song as it has to be drawn in this frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Held {
    pub from: usize,
    /// Its index once it is dropped.
    pub to: usize,
    /// Already dropped: it stands in its new place instead of the silhouette.
    pub dropped: bool,
}

struct Song {
    from: usize,
    to: usize,
    context: PlayContext,
    /// The list the indexes are for.
    tracks: Arc<Vec<Track>>,
    dropped: Option<Instant>,
}

#[derive(Clone, Default)]
pub struct TrackDrag(Rc<RefCell<Option<Song>>>);

impl TrackDrag {
    pub fn grab(&self, index: usize, vm: &TrackListVm) {
        *self.0.borrow_mut() = Some(Song {
            from: index,
            to: index,
            context: vm.context.clone(),
            tracks: vm.tracks.clone(),
            dropped: None,
        });
    }

    /// Lets go of the song. Gives the move to make, if it is one.
    pub fn release(&self) -> Option<PlaylistMove> {
        let mut held = self.0.borrow_mut();
        let song = held.as_mut().filter(|s| s.dropped.is_none())?;
        song.dropped = Some(Instant::now());
        let (track, over) = (song.tracks.get(song.from)?, song.tracks.get(song.to)?);
        (song.from != song.to).then(|| PlaylistMove {
            track: track.id.clone(),
            from: song.from,
            to: song.to,
            over: over.id.clone(),
        })
    }

    /// Follows the pointer and the list; once in every frame. `covered` is the part
    /// of the list at its end that lies under the player bar.
    pub fn update(
        &self,
        vm: &TrackListVm,
        state: &ListState,
        covered: Pixels,
        window: &mut Window,
        cx: &App,
    ) -> Option<Held> {
        let mut held = self.0.borrow_mut();
        let song = held.as_mut()?;
        let current = match song.dropped {
            Some(at) => at.elapsed() < ANSWER_WAIT && Arc::ptr_eq(&song.tracks, &vm.tracks),
            None => cx.has_active_drag() && follow(song, vm),
        };
        if !current {
            *held = None;
            return None;
        }
        if song.dropped.is_some() {
            window.request_animation_frame();
        } else {
            let mouse = window.mouse_position();
            let list = state.viewport_bounds();
            song.to = if list.contains(&mouse) {
                let y = mouse.y.min(list.bottom() - covered);
                landing(state, song.tracks.len(), y).unwrap_or(song.to)
            } else {
                // Away from the list: it goes back where it was.
                song.from
            };
        }
        Some(Held {
            from: song.from,
            to: song.to,
            dropped: song.dropped.is_some(),
        })
    }
}

/// Which song stands in this row while one is held; `None` is the silhouette.
pub fn song_in_row(row: usize, held: Option<&Held>) -> Option<usize> {
    let Some(held) = held else {
        return Some(row);
    };
    if row == held.to {
        return held.dropped.then_some(held.from);
    }
    // The rows without the held one, and without the silhouette.
    let index = row - usize::from(row > held.to);
    Some(index + usize::from(index >= held.from))
}

/// The list can change while a song is held: finds it again. `false` = it is gone.
fn follow(song: &mut Song, vm: &TrackListVm) -> bool {
    if song.context != vm.context {
        return false;
    }
    if Arc::ptr_eq(&song.tracks, &vm.tracks) {
        return true;
    }
    let Some(id) = song.tracks.get(song.from).map(|t| &t.id) else {
        return false;
    };
    let same = vm.tracks.iter().enumerate().filter(|(_, t)| t.id == *id);
    let Some(from) = same.map(|(i, _)| i).min_by_key(|i| i.abs_diff(song.from)) else {
        return false;
    };
    song.from = from;
    song.to = song.to.min(vm.tracks.len() - 1);
    song.tracks = vm.tracks.clone();
    true
}

/// The row under `y`. Every row is equally high, so the silhouette that comes there
/// stays under the pointer. Item 0 of the list is the header.
fn landing(state: &ListState, rows: usize, y: Pixels) -> Option<usize> {
    let top = state.logical_scroll_top().item_ix.max(1);
    let mut row = None;
    for item in top..=rows {
        let Some(bounds) = state.bounds_for_item(item) else {
            break;
        };
        // Above the first song it is the first, below the last one the last.
        if row.is_some() && y < bounds.top() {
            break;
        }
        row = Some(item - 1);
    }
    row
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vm::Route;
    use duckify_app::{AppState, ListSource, TrackList};
    use duckify_domain::testing::fake_track;

    fn vm(ids: &[&str]) -> TrackListVm {
        let source = ListSource::Playlist("p".into());
        let mut list = TrackList::empty(source, None);
        list.tracks = Arc::new(ids.iter().map(|id| fake_track(id, id, "a", "al")).collect());
        let mut s = AppState::default();
        s.library.open = Some(list);
        let route = Route::Playlist("p".into());
        TrackListVm::from_state(&s, &route, &Default::default(), &Default::default()).unwrap()
    }

    fn rows(from: usize, to: usize, dropped: bool) -> Vec<Option<usize>> {
        let held = Held { from, to, dropped };
        (0..4).map(|row| song_in_row(row, Some(&held))).collect()
    }

    #[test]
    fn the_silhouette_stands_where_the_song_would_land() {
        assert_eq!(rows(1, 1, false), [Some(0), None, Some(2), Some(3)]);
        assert_eq!(rows(1, 3, false), [Some(0), Some(2), Some(3), None]);
        assert_eq!(rows(2, 0, false), [None, Some(0), Some(1), Some(3)]);
        assert_eq!(rows(2, 0, true), [Some(2), Some(0), Some(1), Some(3)]);
        assert_eq!(song_in_row(7, None), Some(7));
    }

    #[test]
    fn a_dropped_song_names_the_one_it_lands_on() {
        let vm = vm(&["a", "b", "c"]);
        let drag = TrackDrag::default();
        assert_eq!(drag.release(), None);
        drag.grab(1, &vm);
        assert_eq!(drag.release(), None, "let go where it was");
        drag.grab(0, &vm);
        drag.0.borrow_mut().as_mut().unwrap().to = 2;
        let to_end = PlaylistMove {
            track: "a".into(),
            from: 0,
            to: 2,
            over: "c".into(),
        };
        assert_eq!(drag.release(), Some(to_end));
        assert_eq!(drag.release(), None, "only once");
    }

    #[test]
    fn a_held_song_is_followed_when_the_list_changes() {
        let drag = TrackDrag::default();
        drag.grab(2, &vm(&["a", "b", "c", "d"]));
        let mut held = drag.0.borrow_mut();
        let song = held.as_mut().unwrap();
        song.to = 3;
        assert!(follow(song, &vm(&["b", "c", "d"])));
        assert_eq!((song.from, song.to), (1, 2));
        assert!(!follow(song, &vm(&["b", "d"])), "removed meanwhile");
    }
}
