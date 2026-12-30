//! Songs that are in a playlist more than once: the dialog that shows them, and the
//! question before some are added again.

use duckify_app::{AddAnswer, AddQuestion, AppState, ListSource};
use duckify_domain::{duplicates, PlaylistId, Track, TrackId};
use duckify_i18n::{t, tf, tn};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// The search for duplicates in one playlist, from when it is asked for until it is
/// closed. The places are good only for the list they were found in.
#[derive(Clone, Debug)]
pub struct DuplicateSearch {
    pub playlist: PlaylistId,
    /// The whole playlist and what was found in it, once it is loaded.
    found: Option<Found>,
}

#[derive(Clone, Debug)]
struct Found {
    list: Arc<Vec<Track>>,
    groups: Arc<Vec<Vec<usize>>>,
    /// Places of the songs to be taken out.
    picked: HashSet<usize>,
}

impl Found {
    fn new(list: Arc<Vec<Track>>) -> Self {
        let groups = duplicates(&list);
        // Copies for certain, but not files on the computer: Spotify does not let those
        // be put back.
        let certain = |group: &Vec<usize>| {
            let mut seen = HashSet::new();
            let copies = group.iter().filter(|&&i| !seen.insert(&list[i].id));
            let known = copies.filter(|&&i| super::ShareLink::on_spotify(&list[i]));
            known.copied().collect::<Vec<_>>()
        };
        let picked = groups.iter().flat_map(certain).collect();
        Self {
            groups: Arc::new(groups),
            picked,
            list,
        }
    }
}

impl DuplicateSearch {
    pub fn new(playlist: PlaylistId) -> Self {
        Self {
            playlist,
            found: None,
        }
    }

    /// Follows the open playlist. Another list in place of the one searched, also after
    /// a change in it, is searched anew.
    pub fn follow(&mut self, s: &AppState) {
        let source = ListSource::Playlist(self.playlist.clone());
        let open = s.library.open.as_ref().filter(|l| l.source == source);
        let whole = open.filter(|l| l.complete && !l.refreshing && l.error.is_none());
        let Some(list) = whole else {
            self.found = None;
            return;
        };
        let same = |f: &Found| Arc::ptr_eq(&f.list, &list.tracks);
        if !self.found.as_ref().is_some_and(same) {
            self.found = Some(Found::new(list.tracks.clone()));
        }
    }

    /// Marks the song to go or to stay. One of its group always stays: when the last one
    /// is marked, the first other one is not any more.
    pub fn toggle(&mut self, place: usize) {
        let Some(f) = &mut self.found else {
            return;
        };
        if f.picked.remove(&place) {
            return;
        }
        let Some(group) = f.groups.iter().find(|g| g.contains(&place)) else {
            return;
        };
        f.picked.insert(place);
        if group.iter().all(|i| f.picked.contains(i)) {
            if let Some(stays) = group.iter().find(|&&i| i != place) {
                f.picked.remove(stays);
            }
        }
    }

    /// The list and the places in it to take out; `None` when nothing is marked.
    pub fn picked(&self) -> Option<(Arc<Vec<Track>>, Vec<usize>)> {
        let f = self.found.as_ref().filter(|f| !f.picked.is_empty())?;
        let mut places: Vec<_> = f.picked.iter().copied().collect();
        places.sort_unstable();
        Some((f.list.clone(), places))
    }
}

/// What the dialog shows.
#[derive(Clone, Debug)]
pub struct DuplicatesVm {
    pub text: String,
    /// The playlist is still loading.
    pub waiting: bool,
    /// Songs of a group one under another.
    pub rows: Arc<Vec<DuplicateRow>>,
    /// Label of the button that takes them out.
    pub remove: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DuplicateRow {
    pub place: usize,
    /// The first one of its group.
    pub first: bool,
    pub track: Track,
    pub fate: Fate,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fate {
    Stays,
    /// It stays unless the user says it is the same song.
    MaybeSame,
    Goes,
}

impl Fate {
    pub fn label(self) -> String {
        t(match self {
            Self::Stays => "duplicates.stays",
            Self::MaybeSame => "duplicates.maybe",
            Self::Goes => "duplicates.goes",
        })
    }
}

impl DuplicatesVm {
    pub fn new(search: &DuplicateSearch, s: &AppState) -> Self {
        let empty = |text, waiting| Self {
            text,
            waiting,
            rows: Arc::default(),
            remove: None,
        };
        let Some(f) = &search.found else {
            let open = s.library.open.as_ref();
            let open = open.filter(|l| l.source == ListSource::Playlist(search.playlist.clone()));
            return match open {
                Some(l) if l.error.is_some() => empty(t("common.load_failed"), false),
                Some(l) if l.total > 0 && !l.refreshing => {
                    let n = l.tracks.len();
                    let args: [(&str, &dyn std::fmt::Display); 2] =
                        [("n", &n), ("total", &l.total)];
                    empty(tf("list.loading_rest", &args), true)
                }
                _ => empty(t("duplicates.loading"), true),
            };
        };
        if f.groups.is_empty() {
            return empty(t("duplicates.none"), false);
        }
        let mut rows = Vec::new();
        for group in f.groups.iter() {
            let stays = group.iter().filter(|i| !f.picked.contains(i));
            let stay: HashSet<&TrackId> = stays.map(|&i| &f.list[i].id).collect();
            for &place in group {
                let track = f.list[place].clone();
                let fate = if f.picked.contains(&place) {
                    Fate::Goes
                } else if stay.len() > 1 && track.id != f.list[group[0]].id {
                    Fate::MaybeSame
                } else {
                    Fate::Stays
                };
                rows.push(DuplicateRow {
                    place,
                    first: place == group[0],
                    track,
                    fate,
                });
            }
        }
        let picked = f.picked.len();
        Self {
            text: t("duplicates.hint"),
            waiting: false,
            rows: Arc::new(rows),
            remove: (picked > 0).then(|| tf("duplicates.remove", &[("n", &picked)])),
        }
    }
}

/// The question before songs are added again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AddAgainVm {
    pub title: String,
    pub text: String,
    /// From left to right; the main one is last.
    pub buttons: Vec<(String, AddAnswer)>,
}

impl AddAgainVm {
    /// `tracks`: songs whose names are known.
    pub fn new(q: &AddQuestion, tracks: &HashMap<TrackId, Track>) -> Self {
        let (there, all) = (q.there.len(), q.tracks.len());
        let title = t(if q.certain {
            "duplicates.already"
        } else {
            "duplicates.maybe_already"
        });
        let one = Some(&q.there).filter(|t| t.len() == 1);
        let song = one.and_then(|t| Some(&tracks.get(&t[0])?.name));
        let text = match song {
            Some(song) if q.certain => tf(
                "duplicates.already_song",
                &[("song", song), ("name", &q.name)],
            ),
            Some(song) => tf(
                "duplicates.maybe_already_song",
                &[("song", song), ("name", &q.name)],
            ),
            None => {
                let songs = tn("list.tracks", there as u64);
                let args: [(&str, &dyn std::fmt::Display); 3] =
                    [("songs", &songs), ("total", &all), ("name", &q.name)];
                tf("duplicates.already_songs", &args)
            }
        };
        let all_label = t(if all == 1 {
            "duplicates.add_anyway"
        } else {
            "duplicates.add_all"
        });
        let mut buttons = vec![(all_label, AddAnswer::All)];
        if there < all {
            buttons.insert(0, (t("menu.cancel"), AddAnswer::Nothing));
            buttons.push((t("duplicates.add_new"), AddAnswer::New));
        } else {
            buttons.push((t("duplicates.do_not_add"), AddAnswer::Nothing));
        }
        Self {
            title,
            text,
            buttons,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use duckify_app::TrackList;
    use duckify_domain::testing::fake_track;

    fn state(ids: &[(&str, &str)]) -> AppState {
        let songs = ids.iter().map(|(id, name)| fake_track(id, name, "a", id));
        let mut list = TrackList::empty(ListSource::Playlist("p".into()), None);
        list.tracks = Arc::new(songs.collect());
        list.total = ids.len() as u32;
        list.complete = true;
        let mut s = AppState::default();
        s.library.open = Some(list);
        s
    }

    fn fates(search: &DuplicateSearch, s: &AppState) -> Vec<(usize, Fate)> {
        let vm = DuplicatesVm::new(search, s);
        vm.rows.iter().map(|r| (r.place, r.fate)).collect()
    }

    #[test]
    fn copies_go_and_other_releases_wait_for_the_user() {
        use Fate::*;
        let s = state(&[
            ("1", "Song"),
            ("2", "Other"),
            ("1", "Song"),
            ("3", "Song - 2011 Remaster"),
        ]);
        let mut d = DuplicateSearch::new("p".into());
        d.follow(&s);
        assert_eq!(fates(&d, &s), [(0, Stays), (2, Goes), (3, MaybeSame)]);
        assert_eq!(d.picked().unwrap().1, [2]);
        d.toggle(3);
        assert_eq!(d.picked().unwrap().1, [2, 3]);
        // One has to stay.
        d.toggle(0);
        assert_eq!(fates(&d, &s), [(0, Goes), (2, Stays), (3, Goes)]);
        d.toggle(0);
        d.toggle(3);
        assert!(d.picked().is_none());
        // Not one of the duplicates.
        d.toggle(1);
        assert!(d.picked().is_none());
    }

    #[test]
    fn only_a_whole_and_current_list_is_searched() {
        let mut s = state(&[("1", "Song"), ("1", "Song")]);
        let mut d = DuplicateSearch::new("p".into());
        for change in [
            |l: &mut TrackList| l.complete = false,
            |l: &mut TrackList| l.refreshing = true,
            |l: &mut TrackList| l.source = ListSource::Playlist("q".into()),
        ] {
            let mut other = s.clone();
            change(other.library.open.as_mut().unwrap());
            d.follow(&other);
            assert!(d.picked().is_none() && DuplicatesVm::new(&d, &other).waiting);
        }
        d.follow(&s);
        d.toggle(1);
        d.follow(&s);
        assert!(d.picked().is_none(), "the same list keeps the choice");
        s.library.open.as_mut().unwrap().tracks =
            Arc::new(s.library.open.as_ref().unwrap().tracks.to_vec());
        d.follow(&s);
        assert_eq!(d.picked().unwrap().1, [1]);
    }

    #[test]
    fn files_on_the_computer_are_not_marked_by_themselves() {
        let s = state(&[("spotify:local:1", "Song"), ("spotify:local:1", "Song")]);
        let mut d = DuplicateSearch::new("p".into());
        d.follow(&s);
        assert!(d.picked().is_none());
        assert_eq!(fates(&d, &s).len(), 2);
    }

    #[test]
    fn question_offers_only_what_makes_sense() {
        let mut q = AddQuestion {
            playlist: "p".into(),
            name: "Mix".into(),
            tracks: vec!["1".into()],
            there: vec!["1".into()],
            certain: true,
        };
        let answers = |q: &AddQuestion| {
            let vm = AddAgainVm::new(q, &HashMap::new());
            vm.buttons.into_iter().map(|b| b.1).collect::<Vec<_>>()
        };
        assert_eq!(answers(&q), [AddAnswer::All, AddAnswer::Nothing]);
        q.tracks.push("2".into());
        let all = [AddAnswer::Nothing, AddAnswer::All, AddAnswer::New];
        assert_eq!(answers(&q), all);
    }
}
