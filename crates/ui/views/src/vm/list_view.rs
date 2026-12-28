//! How the open playlist is looked at: only the songs that match a search, in another
//! order. The playlist itself stays as it is.

use duckify_app::PlayContext;
use duckify_domain::Track;
use std::cmp::Ordering;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SortBy {
    Title,
    Artist,
    Duration,
    Added,
}

impl SortBy {
    pub const ALL: [Self; 4] = [Self::Title, Self::Artist, Self::Duration, Self::Added];

    pub fn label(self) -> String {
        duckify_i18n::t(match self {
            Self::Title => "list.col_title",
            Self::Artist => "list.sort_artist",
            Self::Duration => "list.col_duration",
            Self::Added => "list.sort_added",
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sort {
    pub by: SortBy,
    pub descending: bool,
}

impl Sort {
    /// The way people mostly want it first: the newest on top, the rest from A and up.
    fn new(by: SortBy) -> Self {
        Self {
            by,
            descending: by == SortBy::Added,
        }
    }

    fn turned(self) -> Self {
        Self {
            descending: !self.descending,
            ..self
        }
    }

    /// The sort after `by` is picked in the menu: picked again, it turns around.
    pub fn picked(now: Option<Self>, by: SortBy) -> Self {
        match now {
            Some(s) if s.by == by => s.turned(),
            _ => Self::new(by),
        }
    }

    /// The sort after a click on a column: one way, the other way, and back to the
    /// list's own order.
    pub fn clicked(now: Option<Self>, by: SortBy) -> Option<Self> {
        match now {
            Some(s) if s.by == by => (s == Self::new(by)).then(|| s.turned()),
            _ => Some(Self::new(by)),
        }
    }

    pub fn arrow(self) -> &'static str {
        if self.descending {
            "↓"
        } else {
            "↑"
        }
    }

    /// What this direction means: "A → Z", "Newest first".
    pub fn direction(self) -> String {
        duckify_i18n::t(match (self.by, self.descending) {
            (SortBy::Title | SortBy::Artist, false) => "list.from_a",
            (SortBy::Title | SortBy::Artist, true) => "list.from_z",
            (SortBy::Duration, false) => "list.shortest_first",
            (SortBy::Duration, true) => "list.longest_first",
            (SortBy::Added, false) => "list.oldest_first",
            (SortBy::Added, true) => "list.newest_first",
        })
    }

    /// Equal songs stay in the list's own order.
    fn sort(self, tracks: &mut [Track]) {
        let turn = |o: Ordering| if self.descending { o.reverse() } else { o };
        match self.by {
            SortBy::Title => self.sort_by_text(tracks, |t| t.name.clone()),
            SortBy::Artist => self.sort_by_text(tracks, Track::artist_names),
            SortBy::Duration => tracks.sort_by(|a, b| turn(a.duration.cmp(&b.duration))),
            SortBy::Added => tracks.sort_by(|a, b| match (&a.added_at, &b.added_at) {
                (Some(a), Some(b)) => turn(a.cmp(b)),
                // Without a date they are last either way.
                (a, b) => b.is_some().cmp(&a.is_some()),
            }),
        }
    }

    fn sort_by_text(self, tracks: &mut [Track], text: impl Fn(&Track) -> String) {
        let key = |t: &Track| {
            let text = plain(&text(t));
            // "(I Can't Get No)" stands under I. A name of signs only stays whole.
            let start = text.find(char::is_alphanumeric).unwrap_or(0);
            text[start..].to_owned()
        };
        if self.descending {
            tracks.sort_by_cached_key(|t| std::cmp::Reverse(key(t)));
        } else {
            tracks.sort_by_cached_key(key);
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ListView {
    /// As typed.
    pub query: String,
    /// `None` = the list's own order.
    pub sort: Option<Sort>,
}

impl ListView {
    /// Whether these lists can be searched and sorted. An album is short and has its order.
    pub fn is_for(list: &PlayContext) -> bool {
        matches!(list, PlayContext::Playlist(_) | PlayContext::SavedTracks)
    }

    pub fn searches(&self) -> bool {
        !self.query.trim().is_empty()
    }

    /// The whole list as it is on Spotify.
    pub fn is_plain(&self) -> bool {
        self.sort.is_none() && !self.searches()
    }

    pub fn apply(&self, tracks: &Arc<Vec<Track>>) -> Arc<Vec<Track>> {
        if self.is_plain() {
            return tracks.clone();
        }
        let query = plain(&self.query);
        let words: Vec<_> = query.split_whitespace().collect();
        let mut shown: Vec<_> = tracks
            .iter()
            .filter(|t| words.is_empty() || has_words(t, &words))
            .cloned()
            .collect();
        if let Some(sort) = self.sort {
            sort.sort(&mut shown);
        }
        Arc::new(shown)
    }
}

/// Every word is somewhere in the title, the artists or the album.
fn has_words(t: &Track, words: &[&str]) -> bool {
    let album = t.album.as_ref().map_or("", |a| a.name.as_str());
    let text = plain(&format!("{}\n{}\n{album}", t.name, t.artist_names()));
    words.iter().all(|w| text.contains(w))
}

/// Lowercase and without marks on letters, so that "sasa" finds "Saša".
fn plain(text: &str) -> String {
    text.chars()
        .flat_map(char::to_lowercase)
        .filter(|c| !('\u{300}'..='\u{36f}').contains(c))
        .map(plain_letter)
        .collect()
}

fn plain_letter(c: char) -> char {
    match c {
        c if c.is_ascii() => c,
        'à'..='å' | 'ā' | 'ă' | 'ą' => 'a',
        'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' => 'c',
        'ď' | 'đ' | 'ð' => 'd',
        'è'..='ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' => 'e',
        'ĝ' | 'ğ' | 'ġ' | 'ģ' => 'g',
        'ì'..='ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ı' => 'i',
        'ĺ' | 'ļ' | 'ľ' | 'ł' => 'l',
        'ñ' | 'ń' | 'ņ' | 'ň' => 'n',
        'ò'..='ö' | 'ø' | 'ō' | 'ŏ' | 'ő' => 'o',
        'ŕ' | 'ŗ' | 'ř' => 'r',
        'ś' | 'ŝ' | 'ş' | 'š' | 'ș' => 's',
        'ţ' | 'ť' | 'ț' => 't',
        'ù'..='ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' => 'u',
        'ý' | 'ÿ' => 'y',
        'ź' | 'ż' | 'ž' => 'z',
        '’' => '\'',
        c => c,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use duckify_domain::testing::fake_track;
    use std::time::Duration;

    fn list() -> Arc<Vec<Track>> {
        let song = |id: &str, name: &str, artist: &str, secs, added: Option<&str>| Track {
            duration: Duration::from_secs(secs),
            added_at: added.map(Into::into),
            ..fake_track(id, name, artist, "Đačko doba")
        };
        Arc::new(vec![
            song("1", "Žal", "Saša", 200, Some("2024-01-01T00:00:00Z")),
            song("2", "(Čudna) noć", "Beyoncé", 100, None),
            song("3", "avion", "Saša", 300, Some("2026-01-01T00:00:00Z")),
            song("4", "Bosna", "ABBA", 100, Some("2025-01-01T00:00:00Z")),
        ])
    }

    fn shown(query: &str, sort: Option<Sort>) -> String {
        let query = query.to_string();
        let view = ListView { query, sort };
        let shown = view.apply(&list());
        shown.iter().map(|t| t.id.as_str()).collect()
    }

    fn sorted(by: SortBy, descending: bool) -> String {
        shown("", Some(Sort { by, descending }))
    }

    #[test]
    fn sorts_both_ways_and_keeps_equal_songs_in_their_order() {
        assert_eq!(sorted(SortBy::Title, false), "3421");
        assert_eq!(sorted(SortBy::Title, true), "1243");
        assert_eq!(sorted(SortBy::Artist, false), "4213");
        assert_eq!(sorted(SortBy::Artist, true), "1324");
        assert_eq!(sorted(SortBy::Duration, false), "2413");
        assert_eq!(sorted(SortBy::Duration, true), "3124");
    }

    #[test]
    fn songs_without_a_date_are_last_either_way() {
        assert_eq!(sorted(SortBy::Added, true), "3412");
        assert_eq!(sorted(SortBy::Added, false), "1432");
    }

    #[test]
    fn finds_words_anywhere_and_without_marks() {
        assert_eq!(shown("  ", None), "1234");
        assert_eq!(shown("SASA", None), "13");
        assert_eq!(shown("noc beyonce", None), "2");
        assert_eq!(shown("dacko žal", None), "1");
        assert_eq!(shown("žal beyonce", None), "");
        assert_eq!(plain("S\u{30c}aša İ"), "sasa i");
        let by_title = Sort::new(SortBy::Title);
        assert_eq!(shown("saša", Some(by_title)), "31");
    }

    #[test]
    fn untouched_list_is_not_copied() {
        let all = list();
        assert!(Arc::ptr_eq(&ListView::default().apply(&all), &all));
    }

    #[test]
    fn picking_turns_around_and_a_column_goes_back_to_the_own_order() {
        let newest = Sort::picked(None, SortBy::Added);
        assert!(newest.descending);
        assert!(!Sort::picked(Some(newest), SortBy::Added).descending);
        assert_eq!(Sort::picked(Some(newest), SortBy::Title).by, SortBy::Title);

        let first = Sort::clicked(Some(newest), SortBy::Title);
        assert_eq!(first, Some(Sort::new(SortBy::Title)));
        let second = Sort::clicked(first, SortBy::Title);
        assert!(second.unwrap().descending);
        assert_eq!(Sort::clicked(second, SortBy::Title), None);
    }
}
