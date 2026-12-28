//! Songs selected in the list on screen, for doing one thing with all of them.
//!
//! Only one list at a time has a selection. It is kept by place, and the places are found
//! again whenever the list changes (another page, another order, a song removed).

use crate::vm::ListView;
use duckify_app::PlayContext;
use duckify_domain::{Track, TrackId};
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::rc::Rc;
use std::sync::Arc;

/// Which list of songs on screen.
#[derive(Clone, Debug, PartialEq)]
pub struct ListId {
    pub part: &'static str,
    pub context: PlayContext,
}

/// What a click on a row does to the selection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pick {
    /// Plain click: nothing stays selected; a range can start here.
    Only,
    /// Cmd or Ctrl: this row changes, the others stay.
    Toggle,
    /// Shift: everything from the last clicked row to this one.
    Range,
    /// Shift with Cmd or Ctrl: the range is added to what is selected.
    AddRange,
}

impl Pick {
    pub fn from_modifiers(m: gpui::Modifiers, cx: &gpui::App) -> Self {
        match (m.shift, m.secondary(cx)) {
            (false, false) => Self::Only,
            (false, true) => Self::Toggle,
            (true, false) => Self::Range,
            (true, true) => Self::AddRange,
        }
    }
}

/// The list as it was drawn last, and what is selected in it.
struct State {
    list: ListId,
    /// Searched and sorted this way.
    view: ListView,
    tracks: Arc<Vec<Track>>,
    /// The rest of the list is still on the server.
    more: bool,
    selected: BTreeSet<usize>,
    /// Where a range starts.
    anchor: Option<usize>,
    /// Everything was selected, so songs that load later are too.
    all: bool,
}

impl State {
    fn clear(&mut self) {
        self.selected.clear();
        self.all = false;
    }

    /// The list has other songs now, or the same ones in another order.
    fn moved_to(&mut self, tracks: &Arc<Vec<Track>>) {
        if Arc::ptr_eq(&self.tracks, tracks) {
            return;
        }
        let old = std::mem::replace(&mut self.tracks, tracks.clone());
        if self.selected.is_empty() && self.anchor.is_none() {
            return;
        }
        if self.all && self.more {
            self.selected = (0..tracks.len()).collect();
            return;
        }
        self.all = false;
        let places = places(&old, tracks);
        let find = |i: &usize| places.get(*i).copied().flatten();
        self.selected = self.selected.iter().filter_map(find).collect();
        self.anchor = self.anchor.as_ref().and_then(find);
    }

    fn pick(&mut self, index: usize, pick: Pick) {
        self.all = false;
        match pick {
            Pick::Only => self.selected.clear(),
            Pick::Toggle => {
                if !self.selected.remove(&index) {
                    self.selected.insert(index);
                }
            }
            Pick::Range | Pick::AddRange => {
                if pick == Pick::Range {
                    self.selected.clear();
                }
                let from = *self.anchor.get_or_insert(index);
                self.selected.extend(from.min(index)..=from.max(index));
                // The next range starts at the same row.
                return;
            }
        }
        self.anchor = Some(index);
    }
}

/// Where every song of `old` stands in `new`. The same song can be in a list more than
/// once: its first copy is then the first one again, and so on.
fn places(old: &[Track], new: &[Track]) -> Vec<Option<usize>> {
    let mut copies: HashMap<&TrackId, VecDeque<usize>> = HashMap::new();
    for (i, t) in new.iter().enumerate() {
        copies.entry(&t.id).or_default().push_back(i);
    }
    old.iter()
        .map(|t| copies.get_mut(&t.id)?.pop_front())
        .collect()
}

#[derive(Clone, Default)]
pub struct TrackSelection(Rc<RefCell<Option<State>>>);

impl TrackSelection {
    /// Follows the list; called whenever it is drawn. `true` = everything is selected,
    /// so the rest of the list is wanted too.
    pub fn follow(
        &self,
        list: &ListId,
        view: &ListView,
        tracks: &Arc<Vec<Track>>,
        more: bool,
    ) -> bool {
        let mut state = self.0.borrow_mut();
        match state.as_mut().filter(|s| s.list == *list) {
            Some(s) => {
                if s.view != *view {
                    // It was everything found then, not everything found now.
                    s.view = view.clone();
                    s.all = false;
                }
                s.moved_to(tracks);
                s.more = more;
                s.all && more
            }
            None => {
                *state = Some(State {
                    list: list.clone(),
                    view: view.clone(),
                    tracks: tracks.clone(),
                    more,
                    selected: BTreeSet::new(),
                    anchor: None,
                    all: false,
                });
                false
            }
        }
    }

    /// `false` = nothing changed on screen.
    pub fn pick(&self, list: &ListId, index: usize, pick: Pick) -> bool {
        let mut state = self.0.borrow_mut();
        let state = state.as_mut().filter(|s| s.list == *list);
        let Some(s) = state.filter(|s| index < s.tracks.len()) else {
            return false;
        };
        let before = s.selected.clone();
        s.pick(index, pick);
        s.selected != before
    }

    /// Everything in the list on screen. `false` = there is none.
    pub fn select_all(&self) -> bool {
        let mut state = self.0.borrow_mut();
        let Some(s) = state.as_mut().filter(|s| !s.tracks.is_empty()) else {
            return false;
        };
        s.selected = (0..s.tracks.len()).collect();
        s.all = true;
        true
    }

    /// `false` = nothing was selected.
    pub fn clear(&self) -> bool {
        let mut state = self.0.borrow_mut();
        let selected = state.as_mut().filter(|s| !s.selected.is_empty());
        selected.map(State::clear).is_some()
    }

    /// The page with the list was left.
    pub fn forget(&self) {
        *self.0.borrow_mut() = None;
    }

    pub fn contains(&self, list: &ListId, index: usize) -> bool {
        let state = self.0.borrow();
        let state = state.as_ref().filter(|s| s.list == *list);
        state.is_some_and(|s| s.selected.contains(&index))
    }

    /// The selected songs from top to bottom.
    pub fn songs(&self) -> Vec<Track> {
        let state = self.0.borrow();
        let songs = state.iter().flat_map(|s| {
            let songs = s.selected.iter().filter_map(|&i| s.tracks.get(i));
            songs.cloned()
        });
        songs.collect()
    }

    pub fn count(&self) -> usize {
        self.0.borrow().as_ref().map_or(0, |s| s.selected.len())
    }

    /// Everything is selected and there may be more of it than a moment ago.
    pub fn is_all(&self) -> bool {
        self.0.borrow().as_ref().is_some_and(|s| s.all)
    }

    /// The list also has copies of these songs that are not selected.
    pub fn leaves_copies(&self) -> bool {
        let state = self.0.borrow();
        state.as_ref().is_some_and(|s| {
            let songs = s.selected.iter().filter_map(|&i| s.tracks.get(i));
            let ids: HashSet<_> = songs.map(|t| &t.id).collect();
            let mut rest = s.tracks.iter().enumerate();
            rest.any(|(i, t)| !s.selected.contains(&i) && ids.contains(&t.id))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use duckify_domain::testing::fake_track;

    fn tracks(ids: &str) -> Arc<Vec<Track>> {
        let ids = ids.split_whitespace();
        Arc::new(ids.map(|id| fake_track(id, id, "Duck", "A")).collect())
    }

    fn list() -> ListId {
        ListId {
            part: "track",
            context: PlayContext::SavedTracks,
        }
    }

    fn plain() -> ListView {
        ListView::default()
    }

    fn drawn(ids: &str, more: bool) -> TrackSelection {
        let s = TrackSelection::default();
        s.follow(&list(), &plain(), &tracks(ids), more);
        s
    }

    fn ids(s: &TrackSelection) -> String {
        let songs = s.songs();
        let ids: Vec<_> = songs.iter().map(|t| t.id.as_str()).collect();
        ids.join(" ")
    }

    #[test]
    fn clicks_select_as_in_other_desktop_lists() {
        let s = drawn("a b c d e f", false);
        let click = |i, pick| s.pick(&list(), i, pick);
        assert!(!click(1, Pick::Only), "a plain click selects nothing");
        assert!(click(3, Pick::Range));
        assert_eq!(ids(&s), "b c d", "from the row clicked before");
        click(0, Pick::Range);
        assert_eq!(ids(&s), "a b", "the same start, the other way");
        click(4, Pick::Toggle);
        click(0, Pick::Toggle);
        assert_eq!(ids(&s), "b e");
        click(5, Pick::Toggle);
        click(3, Pick::AddRange);
        assert_eq!(ids(&s), "b d e f");
        assert!(click(2, Pick::Only));
        assert_eq!(ids(&s), "");
        assert!(!click(9, Pick::Toggle), "no such row");
    }

    #[test]
    fn the_same_songs_stay_selected_when_the_list_changes() {
        let s = drawn("a b c b d", false);
        s.pick(&list(), 3, Pick::Toggle);
        s.pick(&list(), 4, Pick::Toggle);
        s.follow(&list(), &plain(), &tracks("d c b b a"), false);
        assert_eq!(ids(&s), "d b");
        assert!(
            s.contains(&list(), 3) && !s.contains(&list(), 2),
            "its second copy"
        );
        s.follow(&list(), &plain(), &tracks("b b a"), false);
        assert_eq!(ids(&s), "b", "a song that is gone is not selected");
        s.follow(&list(), &plain(), &tracks("b b a d"), false);
        assert_eq!(ids(&s), "b", "nor when it comes back");
    }

    #[test]
    fn everything_includes_what_loads_later() {
        let s = drawn("a b", true);
        assert!(s.select_all());
        assert!(
            s.follow(&list(), &plain(), &tracks("a b"), true),
            "asks for the rest"
        );
        assert!(!s.follow(&list(), &plain(), &tracks("a b c"), false));
        assert_eq!(ids(&s), "a b c");
        s.follow(&list(), &plain(), &tracks("a b c d"), false);
        assert_eq!(ids(&s), "a b c", "the whole list was there already");

        let s = drawn("a b", true);
        s.select_all();
        s.pick(&list(), 0, Pick::Toggle);
        assert!(!s.follow(&list(), &plain(), &tracks("a b c"), true));
        assert_eq!(ids(&s), "b");
    }

    #[test]
    fn a_search_narrows_the_selection_for_good() {
        let found = ListView {
            query: "a".into(),
            sort: None,
        };
        let s = drawn("a b c", true);
        s.select_all();
        s.follow(&list(), &found, &tracks("a"), true);
        assert_eq!(ids(&s), "a", "hidden songs are not selected");
        assert!(s.select_all());
        s.follow(&list(), &found, &tracks("a2 a"), true);
        assert_eq!(ids(&s), "a2 a", "found later");
        s.follow(&list(), &plain(), &tracks("a b c a2"), true);
        assert_eq!(ids(&s), "a a2");
    }

    #[test]
    fn another_list_starts_without_a_selection() {
        let s = drawn("a b", false);
        s.select_all();
        let other = ListId {
            part: "search",
            ..list()
        };
        assert!(!s.contains(&other, 0));
        s.follow(&other, &plain(), &tracks("a b"), false);
        assert_eq!(ids(&s), "");
        assert!(!s.clear());
        s.forget();
        assert!(!s.select_all());
    }

    #[test]
    fn copies_left_out_are_noticed() {
        let s = drawn("a b a", false);
        s.pick(&list(), 1, Pick::Toggle);
        assert!(!s.leaves_copies());
        s.pick(&list(), 0, Pick::Toggle);
        assert!(s.leaves_copies());
        s.pick(&list(), 2, Pick::Toggle);
        assert!(!s.leaves_copies());
    }
}
