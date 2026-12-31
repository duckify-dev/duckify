//! Ekran pretrage.

use super::track_row;
use chrono::{DateTime, Datelike, Local, TimeDelta};
use duckify_app::{AppState, LinkProblem, RecentSearch, SearchAgain, SearchFailure};
use duckify_components::TrackRowData;
use duckify_domain::{Artist, ArtistRef, CatalogError, Track, TrackId};
use duckify_i18n::{t, tf};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::SystemTime;

/// Something found, now or lately, as it is shown.
#[derive(Clone, Debug, PartialEq)]
pub struct SearchItem {
    /// Unique among the items; also the seed of the cover.
    pub key: String,
    pub name: String,
    pub subtitle: String,
    pub cover_url: Option<String>,
    pub found: RecentSearch,
}

fn names(artists: &[ArtistRef]) -> String {
    let names: Vec<_> = artists.iter().map(|a| a.name.as_str()).collect();
    names.join(", ")
}

impl SearchItem {
    fn new(found: RecentSearch) -> Self {
        let (key, name, subtitle, images) = match &found {
            RecentSearch::Query(q) => (q.to_lowercase(), q, String::new(), None),
            RecentSearch::Track(t) => (
                t.id.to_string(),
                &t.name,
                names(&t.artists),
                t.album.as_ref().map(|a| &a.images),
            ),
            RecentSearch::Album(a) => (
                a.id.to_string(),
                &a.name,
                names(&a.artists),
                Some(&a.images),
            ),
            RecentSearch::Artist(a) => (a.id.to_string(), &a.name, String::new(), Some(&a.images)),
            RecentSearch::Playlist(p) => (
                p.id.to_string(),
                &p.name,
                p.owner.display_name.clone().unwrap_or_default(),
                Some(&p.images),
            ),
        };
        Self {
            key,
            name: name.clone(),
            subtitle,
            cover_url: images.and_then(|i| super::image_url(i, super::COVER_SMALL)),
            found,
        }
    }

    /// Recent ones are of every kind, so each says which: "Album · Daft Punk".
    pub fn recent(found: &RecentSearch) -> Self {
        let mut item = Self::new(found.clone());
        let kind = match found {
            RecentSearch::Query(_) => return item,
            RecentSearch::Track(_) => "search.kind_song",
            RecentSearch::Album(a) if a.id.is_show() => "list.kind_podcast",
            RecentSearch::Album(_) => "list.kind_album",
            RecentSearch::Artist(_) => "search.kind_artist",
            RecentSearch::Playlist(_) => "list.kind_playlist",
        };
        let kind = duckify_i18n::t(kind);
        item.subtitle = match item.subtitle.as_str() {
            "" => kind,
            of => format!("{kind} · {of}"),
        };
        item
    }
}

/// What the page says when a search fails.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FailureText {
    pub reason: String,
    /// When to search again, if not now.
    pub when: Option<String>,
}

impl FailureText {
    fn new(failure: &SearchFailure, now: SystemTime) -> Self {
        let reason = match failure.error {
            CatalogError::RateLimited { .. } => "search.failed_rate_limit",
            CatalogError::QuotaExceeded { .. } => "search.failed_quota",
            CatalogError::Network(_) => "search.failed_network",
            CatalogError::Server { .. } => "search.failed_server",
            CatalogError::NeedsApiKey => "search.failed_api_key",
            _ => "common.load_failed",
        };
        let (key, at) = match failure.again {
            SearchAgain::ByItself(at) if at > now => ("search.again_by_itself", at),
            SearchAgain::After(at) if at > now => ("search.again_after", at),
            // The computer may have slept through the wait.
            _ => ("", now),
        };
        let when = (at > now).then(|| tf(key, &[("time", &clock_time(at.into(), now.into()))]));
        Self {
            reason: t(reason),
            when,
        }
    }
}

/// The minute after `at`, so that it is never too early, with the day if it is not today.
fn clock_time(at: DateTime<Local>, now: DateTime<Local>) -> String {
    let at = at + TimeDelta::seconds(59);
    let time = at.format("%H:%M").to_string();
    match (at.date_naive() - now.date_naive()).num_days() {
        0 => tf("search.today_at", &[("time", &time)]),
        1 => tf("search.tomorrow_at", &[("time", &time)]),
        _ => {
            let months = t("date.months");
            let month = months.split(' ').nth(at.month0() as usize);
            let month = month.unwrap_or_default();
            tf(
                "search.date_at",
                &[("day", &at.day()), ("month", &month), ("time", &time)],
            )
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct SearchVm {
    pub query: String,
    pub loading: bool,
    pub failure: Option<FailureText>,
    /// The query is a link that does not open.
    pub link_problem: Option<LinkProblem>,
    pub rows: Vec<TrackRowData>,
    pub tracks: Arc<Vec<Track>>,
    pub artists: Vec<Artist>,
    pub items: Vec<SearchItem>,
    pub podcasts: Vec<SearchItem>,
}

impl SearchVm {
    pub fn from_state(s: &AppState, liked: &HashSet<TrackId>) -> Self {
        let sr = &s.search;
        let current = s.playback.track.as_ref();
        let (tracks, artists, items, podcasts) = match &sr.results {
            Some(r) => {
                let albums = r.albums.items.iter().cloned().map(RecentSearch::Album);
                let playlists = r.playlists.items.iter().cloned();
                let shows = r.shows.items.iter().cloned().map(RecentSearch::Album);
                (
                    Arc::new(r.tracks.items.clone()),
                    r.artists.items.clone(),
                    albums
                        .chain(playlists.map(RecentSearch::Playlist))
                        .map(SearchItem::new)
                        .collect(),
                    shows.map(SearchItem::new).collect(),
                )
            }
            None => (Arc::default(), Vec::new(), Vec::new(), Vec::new()),
        };
        Self {
            query: sr.query.clone(),
            loading: sr.loading,
            failure: sr
                .error
                .as_ref()
                .map(|f| FailureText::new(f, SystemTime::now())),
            link_problem: sr.link_problem,
            rows: tracks
                .iter()
                .enumerate()
                .map(|(i, t)| track_row(i + 1, t, current, liked))
                .collect(),
            tracks,
            artists,
            items,
            podcasts,
        }
    }

    fn nothing_found(&self) -> bool {
        self.rows.is_empty()
            && self.items.is_empty()
            && self.artists.is_empty()
            && self.podcasts.is_empty()
    }

    /// Poruka kad nema rezultata za prikaz.
    pub fn empty_message(&self) -> Option<String> {
        if self.loading || self.failure.is_some() {
            return None;
        }
        if let Some(problem) = self.link_problem {
            let text = match problem {
                LinkProblem::Missing => "search.link_missing",
                LinkProblem::SpotifysPlaylist => "search.link_spotifys_playlist",
                LinkProblem::Unsupported => "search.link_unsupported",
            };
            return Some(duckify_i18n::t(text));
        }
        if self.query.trim().is_empty() {
            Some(duckify_i18n::t("search.hint"))
        } else if self.nothing_found() {
            Some(duckify_i18n::tf(
                "search.no_results",
                &[("query", &self.query.trim())],
            ))
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use duckify_domain::testing::{fake_playlist, fake_track};
    use duckify_domain::{Page, SearchResults};
    use std::time::Duration;

    #[test]
    fn empty_and_results() {
        let mut s = AppState::default();
        assert!(SearchVm::from_state(&s, &HashSet::new())
            .empty_message()
            .is_some());
        s.search.query = "pr".into();
        s.search.results = Some(SearchResults {
            tracks: Page {
                items: vec![fake_track("t1", "Prva", "A", "al")],
                offset: 0,
                limit: 10,
                total: 1,
            },
            playlists: Page {
                items: vec![fake_playlist("p1", "Lista")],
                offset: 0,
                limit: 10,
                total: 1,
            },
            ..SearchResults::default()
        });
        let vm = SearchVm::from_state(&s, &HashSet::new());
        assert_eq!(vm.rows.len(), 1);
        assert_eq!(vm.items.len(), 1);
        assert!(vm.empty_message().is_none());
        s.search.results = Some(SearchResults::default());
        let vm = SearchVm::from_state(&s, &HashSet::new());
        assert_eq!(
            vm.empty_message().unwrap(),
            duckify_i18n::tf("search.no_results", &[("query", &"pr")])
        );
    }

    #[test]
    fn a_link_that_does_not_open_says_why() {
        let mut s = AppState::default();
        s.search.query = "https://open.spotify.com/genre/x".into();
        s.search.link_problem = Some(LinkProblem::Unsupported);
        let vm = SearchVm::from_state(&s, &HashSet::new());
        let text = duckify_i18n::t("search.link_unsupported");
        assert_eq!(vm.empty_message(), Some(text));
    }

    #[test]
    fn a_failed_search_says_why_and_when_to_search_again() {
        let now = Local.with_ymd_and_hms(2026, 12, 30, 21, 40, 10).unwrap();
        let text = |error, again: fn(SystemTime) -> SearchAgain, wait: u64| {
            let at = SystemTime::from(now) + Duration::from_secs(wait);
            let again = again(at);
            FailureText::new(&SearchFailure { error, again }, now.into())
        };
        let limited = || CatalogError::RateLimited { retry_after: None };
        let quota = || CatalogError::QuotaExceeded { retry_after: None };

        let short = text(limited(), SearchAgain::ByItself, 40);
        assert_eq!(short.reason, t("search.failed_rate_limit"));
        let today = tf("search.today_at", &[("time", &"21:41")]);
        let when = tf("search.again_by_itself", &[("time", &today)]);
        assert_eq!(short.when, Some(when));

        let long = text(quota(), SearchAgain::After, 5 * 3600);
        assert_eq!(long.reason, t("search.failed_quota"));
        let day = tf("search.tomorrow_at", &[("time", &"02:41")]);
        assert_eq!(long.when, Some(tf("search.again_after", &[("time", &day)])));

        let over = text(quota(), SearchAgain::After, 0);
        assert_eq!(over.when, None);
        let offline = text(CatalogError::Network("x".into()), |_| SearchAgain::Now, 0);
        assert_eq!(offline.reason, t("search.failed_network"));
        assert_eq!(offline.when, None);
    }

    #[test]
    fn recent_ones_say_what_they_are() {
        let recent = |found| SearchItem::recent(&found);
        let query = recent(RecentSearch::Query("Daft".into()));
        assert_eq!((query.name.as_str(), query.subtitle.as_str()), ("Daft", ""));
        let track = fake_track("t1", "Prva", "A", "al");
        let song = duckify_i18n::t("search.kind_song");
        let track = recent(RecentSearch::Track(Box::new(track)));
        assert_eq!(track.subtitle, format!("{song} · A"));
    }
}
