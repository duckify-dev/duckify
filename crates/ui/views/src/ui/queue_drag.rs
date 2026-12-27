//! Reordering the queue by dragging: which song is held, where it would land, and the
//! scrolling of the list while the pointer is near its edge.

use super::queue_scroll::QueueScroll;
use crate::vm::QueueVm;
use duckify_app::{QueueLocation, QueueSection, QueueSlot};
use duckify_domain::TrackId;
use gpui::{point, px, App, Bounds, Pixels, Window};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

/// A dropped song is drawn at its new place this long at most: by then the player has
/// answered with the new queue.
const ANSWER_WAIT: Duration = Duration::from_millis(400);

/// What a dragged row carries.
pub struct DraggedSong(pub QueueLocation);

/// One line of the drawn list, for finding the place under the pointer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Line {
    Label(QueueSection),
    /// With the index the song has while the held one is out of the list.
    Song(QueueSlot),
    /// Where the held song would land.
    Gap,
}

/// The held song as it has to be drawn in this frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Held {
    pub from: QueueLocation,
    pub to: QueueSlot,
    /// Already dropped: it stands in its new place instead of the silhouette.
    pub dropped: bool,
}

struct Song {
    from: QueueLocation,
    to: QueueSlot,
    /// Played songs were in view when it was grabbed.
    sees_played: Option<bool>,
    /// When it was dropped, and the queue at that moment.
    dropped: Option<(Instant, Vec<TrackId>)>,
}

impl Song {
    /// Songs already played are no place to drop one, so the list does not scroll there.
    /// A listener who had them in view keeps the view.
    fn keep_in_view(&mut self, scroll: &QueueScroll) {
        let next = scroll.next_offset().unwrap_or_default();
        let handle = scroll.handle();
        let offset = handle.offset();
        let sees_played = self.sees_played.get_or_insert(offset.y > next + px(2.));
        if !*sees_played && offset.y > next {
            handle.set_offset(point(offset.x, next));
        }
        scroll.scrolled();
    }
}

#[derive(Default)]
struct State {
    song: Option<Song>,
    /// The list as it was drawn last.
    lines: Vec<(Line, Bounds<Pixels>)>,
}

#[derive(Clone, Default)]
pub struct QueueDrag(Rc<RefCell<State>>);

impl QueueDrag {
    pub fn grab(&self, from: QueueLocation) {
        let mut state = self.0.borrow_mut();
        state.song = Some(Song {
            to: from.slot(),
            from,
            sees_played: None,
            dropped: None,
        });
    }

    /// Lets go of the song. Gives the move to make, if it is one.
    pub fn release(&self, vm: &QueueVm) -> Option<(QueueLocation, QueueSlot)> {
        let mut state = self.0.borrow_mut();
        let song = state.song.as_mut().filter(|s| s.dropped.is_none())?;
        song.dropped = Some((Instant::now(), ids(vm)));
        (song.to != song.from.slot()).then(|| (song.from.clone(), song.to))
    }

    /// Remembers where the lines were drawn.
    pub fn drawn(&self, lines: &[Line], bounds: &[Bounds<Pixels>]) {
        let lines = lines.iter().copied().zip(bounds.iter().copied());
        self.0.borrow_mut().lines = lines.collect();
    }

    /// Follows the pointer and the queue; once in every frame.
    pub fn update(
        &self,
        vm: &QueueVm,
        scroll: &QueueScroll,
        window: &mut Window,
        cx: &App,
    ) -> Option<Held> {
        let mut state = self.0.borrow_mut();
        let state = &mut *state;
        let song = state.song.as_mut()?;
        // Also after the drop: the scrolling at an edge makes one more step then.
        song.keep_in_view(scroll);
        let current = match &song.dropped {
            Some((at, before)) => at.elapsed() < ANSWER_WAIT && *before == ids(vm),
            None => cx.has_active_drag() && follow(song, vm),
        };
        if !current {
            state.song = None;
            return None;
        }
        if song.dropped.is_some() {
            window.request_animation_frame();
        } else {
            let list = scroll.handle().bounds();
            let mouse = window.mouse_position();
            song.to = if list.contains(&mouse) {
                landing(&state.lines, mouse.y, song.to)
            } else {
                // Away from the list: it goes back where it was.
                song.from.slot()
            };
        }
        Some(Held {
            from: song.from.clone(),
            to: song.to,
            dropped: song.dropped.is_some(),
        })
    }
}

/// The songs of one section from top to bottom, each with its index in the queue. The
/// held one is left out, and `Gap` (without an index) stands where it would land.
pub fn songs(
    section: QueueSection,
    count: usize,
    held: Option<&Held>,
) -> Vec<(Line, Option<usize>)> {
    let from = held.map(|h| h.from.slot());
    let mut lines: Vec<_> = (0..count)
        .filter(|&index| from != Some(QueueSlot { section, index }))
        .enumerate()
        .map(|(i, index)| (Line::Song(QueueSlot { section, index: i }), Some(index)))
        .collect();
    if let Some(to) = held.map(|h| h.to).filter(|to| to.section == section) {
        lines.insert(to.index.min(lines.len()), (Line::Gap, None));
    }
    lines
}

fn ids(vm: &QueueVm) -> Vec<TrackId> {
    let lists = [&vm.up_next, &vm.next_in_context, &vm.suggested];
    lists.into_iter().flatten().map(|e| e.id.clone()).collect()
}

pub fn location(section: QueueSection, index: usize, track_id: TrackId) -> QueueLocation {
    match section {
        QueueSection::Manual => QueueLocation::Manual { index, track_id },
        QueueSection::Context => QueueLocation::Context { index, track_id },
        QueueSection::Suggested => QueueLocation::Suggested { index, track_id },
    }
}

/// The queue can go on while a song is held: finds it again. `false` = it is gone.
fn follow(song: &mut Song, vm: &QueueVm) -> bool {
    let slot = song.from.slot();
    let id = song.from.track_id();
    let found = vm
        .section(slot.section)
        .iter()
        .enumerate()
        .filter(|(_, e)| e.id == *id)
        .map(|(i, _)| i)
        .min_by_key(|i| i.abs_diff(slot.index));
    let Some(index) = found else {
        return false;
    };
    if index != slot.index {
        song.from = location(slot.section, index, id.clone());
        if song.to == slot {
            song.to = song.from.slot();
        }
    }
    true
}

/// The place under `y`: the line there and the silhouette change sides, so the silhouette
/// comes under the pointer and stays there. Between two lines nothing changes.
fn landing(lines: &[(Line, Bounds<Pixels>)], y: Pixels, now: QueueSlot) -> QueueSlot {
    let (Some((_, first)), Some((_, last))) = (lines.first(), lines.last()) else {
        return now;
    };
    let y = y.max(first.top()).min(last.bottom());
    let under = |(_, b): &(Line, Bounds<Pixels>)| b.top() <= y && y <= b.bottom();
    let Some(at) = lines.iter().position(under) else {
        return now;
    };
    let gap = lines.iter().position(|(line, _)| *line == Line::Gap);
    let below = gap.is_some_and(|gap| gap < at);
    match lines[at].0 {
        Line::Gap => now,
        Line::Song(slot) => QueueSlot {
            section: slot.section,
            index: slot.index + usize::from(below),
        },
        Line::Label(section) => {
            // Going up over a label leads to the end of the list above it.
            let above = lines[..at].last().filter(|_| !below);
            match above.map(|(line, _)| *line) {
                Some(Line::Song(slot)) => QueueSlot {
                    index: slot.index + 1,
                    ..slot
                },
                Some(Line::Label(section)) => QueueSlot { section, index: 0 },
                None => QueueSlot { section, index: 0 },
                Some(Line::Gap) => now,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::size;
    use QueueSection::{Context, Manual, Suggested};

    fn slot(section: QueueSection, index: usize) -> QueueSlot {
        QueueSlot { section, index }
    }

    /// Lines 40 high with a gap of 10 between them.
    fn list(lines: &[Line]) -> Vec<(Line, Bounds<Pixels>)> {
        let mut y = px(0.);
        lines
            .iter()
            .map(|line| {
                let bounds = Bounds::new(point(px(0.), y), size(px(300.), px(40.)));
                y += px(50.);
                (*line, bounds)
            })
            .collect()
    }

    #[test]
    fn the_silhouette_changes_sides_with_the_line_under_the_pointer() {
        let now = slot(Context, 1);
        let lines = list(&[
            Line::Label(Manual),
            Line::Song(slot(Manual, 0)),
            Line::Label(Context),
            Line::Song(slot(Context, 0)),
            Line::Gap,
            Line::Song(slot(Context, 1)),
            Line::Label(Suggested),
            Line::Song(slot(Suggested, 0)),
        ]);
        let at = |line: usize| landing(&lines, lines[line].1.center().y, now);
        assert_eq!(at(0), slot(Manual, 0));
        assert_eq!(at(1), slot(Manual, 0));
        assert_eq!(
            at(2),
            slot(Manual, 1),
            "up over a label: end of the list above"
        );
        assert_eq!(at(3), slot(Context, 0));
        assert_eq!(at(4), now);
        assert_eq!(at(5), slot(Context, 2));
        assert_eq!(at(6), slot(Suggested, 0));
        assert_eq!(at(7), slot(Suggested, 1));
        let y = |y: f32| landing(&lines, px(y), now);
        assert_eq!(y(195.), now, "between two lines");
        assert_eq!(y(-30.), slot(Manual, 0), "above everything");
        assert_eq!(y(900.), slot(Suggested, 1), "below everything");
        assert_eq!(landing(&[], px(5.), now), now);
    }

    #[test]
    fn the_held_song_leaves_a_gap_where_it_would_land() {
        let held = Held {
            from: location(Context, 1, "b".into()),
            to: slot(Context, 2),
            dropped: false,
        };
        fn indexes(section: QueueSection, count: usize, held: Option<&Held>) -> Vec<Option<usize>> {
            let lines = songs(section, count, held);
            lines.into_iter().map(|(_, index)| index).collect()
        }
        let whole = [Some(0), Some(1), Some(2)];
        assert_eq!(indexes(Context, 3, None), whole);
        assert_eq!(indexes(Context, 3, Some(&held)), [Some(0), Some(2), None]);
        assert_eq!(indexes(Manual, 3, Some(&held)), whole);
        let held = Held {
            to: slot(Manual, 0),
            ..held
        };
        assert_eq!(indexes(Context, 2, Some(&held)), [Some(0)]);
        assert_eq!(indexes(Manual, 1, Some(&held)), [None, Some(0)]);
        let after = songs(Context, 3, Some(&held))[1];
        assert_eq!(after, (Line::Song(slot(Context, 1)), Some(2)));
    }

    fn vm(manual: &[&str], context: &[&str]) -> QueueVm {
        let mut s = duckify_app::AppState::default();
        s.queue.up_next = manual.iter().map(|t| TrackId::new(*t)).collect();
        s.queue.next_in_context = context.iter().map(|t| TrackId::new(*t)).collect();
        QueueVm::from_state(&s)
    }

    #[test]
    fn a_held_song_is_followed_when_the_queue_goes_on() {
        let mut song = Song {
            from: location(Context, 2, "c".into()),
            to: slot(Context, 2),
            sees_played: None,
            dropped: None,
        };
        assert!(follow(&mut song, &vm(&[], &["a", "b", "c"])));
        assert_eq!(song.from.slot(), slot(Context, 2));
        assert!(follow(&mut song, &vm(&[], &["b", "c"])));
        assert_eq!(song.from, location(Context, 1, "c".into()));
        assert_eq!(song.to, slot(Context, 1), "it was not moved yet");
        song.to = slot(Suggested, 0);
        assert!(follow(&mut song, &vm(&[], &["c"])));
        assert_eq!(song.to, slot(Suggested, 0));
        assert!(!follow(&mut song, &vm(&["c"], &["d"])), "played by now");
    }

    #[test]
    fn a_song_let_go_where_it_was_does_not_move() {
        let vm = vm(&["a", "b"], &[]);
        let drag = QueueDrag::default();
        assert_eq!(drag.release(&vm), None);
        drag.grab(location(Manual, 1, "b".into()));
        assert_eq!(drag.release(&vm), None);
        drag.grab(location(Manual, 1, "b".into()));
        drag.0.borrow_mut().song.as_mut().unwrap().to = slot(Manual, 0);
        let moved = (location(Manual, 1, "b".into()), slot(Manual, 0));
        assert_eq!(drag.release(&vm), Some(moved));
        assert_eq!(drag.release(&vm), None, "only once");
    }
}
