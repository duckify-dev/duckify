//! Pretraga sa debounce-om: upit se šalje tek kad korisnik prestane da kuca.
//! A search that failed is repeated at once, and by itself after a short wait that Spotify
//! asked for.
//! A link to Spotify is not searched for: what it leads to is opened.

use crate::bus::EventBus;
use crate::store::{Action, AppState, LinkProblem, RecentSearch, SearchAgain, SearchFailure};
use duckify_domain::ports::{
    AlbumReader, ArtistReader, CatalogSearch, PlaylistReader, ShortLinks, TrackReader,
};
use duckify_domain::{CatalogError, PageReq, PlaylistId, SearchKinds, SearchResults, SpotifyLink};
use std::sync::Arc;
use std::time::{Duration, SystemTime};
use tokio::sync::{mpsc, watch};

/// Najkraći upit koji ide na mrežu.
const MIN_QUERY_CHARS: usize = 2;

/// After a longer wait nobody is likely to be looking at the page any more, so a search is
/// not repeated by itself.
const LONGEST_WAIT_BY_ITSELF: Duration = Duration::from_secs(5 * 60);

/// Spotify's own playlists have IDs that start like this.
const SPOTIFYS_PLAYLIST: &str = "37i9dQZF1";

pub struct SearchService<C> {
    inbox: mpsc::UnboundedReceiver<String>,
    bus: EventBus,
    debounce: Duration,
    lookup: Lookup<C>,
}

/// A query to search for.
struct Wanted {
    query: String,
    /// It has failed before and is searched for again.
    again: Again,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Again {
    No,
    ByUser,
    ByItself,
}

/// The last search, if it failed.
struct Failed {
    query: String,
    wait: Option<Duration>,
    by_itself: bool,
}

impl Failed {
    fn new(query: String, error: &CatalogError, before: Again) -> Self {
        let wait = error.retry_after().filter(|w| !w.is_zero());
        Self {
            query,
            wait,
            // Only once: a block that goes on would be asked about over and over.
            by_itself: before != Again::ByItself
                && wait.is_some_and(|w| w <= LONGEST_WAIT_BY_ITSELF),
        }
    }

    fn again(&self) -> SearchAgain {
        match self.wait.map(|w| SystemTime::now() + w) {
            Some(at) if self.by_itself => SearchAgain::ByItself(at),
            Some(at) => SearchAgain::After(at),
            None => SearchAgain::Now,
        }
    }
}

/// Finds what a query asks for.
struct Lookup<C> {
    catalog: Arc<C>,
    state: watch::Receiver<AppState>,
    short_links: Option<Arc<dyn ShortLinks>>,
}

impl<C> SearchService<C>
where
    C: CatalogSearch + TrackReader + AlbumReader + ArtistReader + PlaylistReader + 'static,
{
    pub fn new(
        inbox: mpsc::UnboundedReceiver<String>,
        catalog: Arc<C>,
        bus: EventBus,
        debounce: Duration,
        state: watch::Receiver<AppState>,
    ) -> Self {
        Self {
            inbox,
            bus,
            debounce,
            lookup: Lookup {
                catalog,
                state,
                short_links: None,
            },
        }
    }

    pub fn short_links(mut self, links: Option<Arc<dyn ShortLinks>>) -> Self {
        self.lookup.short_links = links;
        self
    }

    pub async fn run(mut self) {
        let mut waiting = None;
        let mut failed = None;
        loop {
            let wanted = match waiting.take() {
                Some(query) => Some(Wanted {
                    query,
                    again: Again::No,
                }),
                None => self.next(failed.take()).await,
            };
            let Some(Wanted { mut query, again }) = wanted else {
                return;
            };
            // Čekaj tišinu; svaki novi upit poništava prethodni.
            if again == Again::No {
                loop {
                    tokio::select! {
                        next = self.inbox.recv() => match next {
                            Some(q) => query = q,
                            None => return,
                        },
                        () = tokio::time::sleep(self.debounce) => break,
                    }
                }
            }
            let query = query.trim().to_string();
            self.bus.publish(Action::SearchStarted {
                query: query.clone(),
            });
            // Novi upit prekida pretragu u toku: njen odgovor više nikome ne treba.
            tokio::select! {
                next = self.inbox.recv() => match next {
                    Some(q) => waiting = Some(q),
                    None => return,
                },
                answer = self.lookup.answer(&query) => self.bus.publish(match answer {
                    Ok(found) => found,
                    Err(error) => {
                        tracing::warn!(%error, "search failed");
                        let last = failed.insert(Failed::new(query.clone(), &error, again));
                        let again = last.again();
                        Action::SearchFinished {
                            query,
                            result: Err(SearchFailure { error, again }),
                        }
                    }
                }),
            }
        }
    }

    /// The next query: from the user, or the failed one once its wait is over.
    async fn next(&mut self, failed: Option<Failed>) -> Option<Wanted> {
        if let Some(wait) = failed.as_ref().and_then(|f| f.wait) {
            let key = self.lookup.state.borrow().api_key.key.clone();
            let mut state = self.lookup.state.clone();
            let mut by_itself = failed.as_ref().is_some_and(|f| f.by_itself);
            tokio::select! {
                next = self.inbox.recv() => return Self::asked(next?, failed.as_ref()),
                () = tokio::time::sleep(wait) => {}
                // The wait was about the previous API key.
                Ok(_) = state.wait_for(|s| s.api_key.key != key) => by_itself = false,
            }
            let query = failed.as_ref().map(|f| f.query.clone())?;
            if !by_itself {
                self.bus.publish(Action::SearchAllowed { query });
            } else if self.still_shown(&query) {
                return Some(Wanted {
                    query,
                    again: Again::ByItself,
                });
            }
        }
        Self::asked(self.inbox.recv().await?, failed.as_ref())
    }

    fn asked(query: String, failed: Option<&Failed>) -> Option<Wanted> {
        let again = match failed {
            Some(f) if f.query == query => Again::ByUser,
            _ => Again::No,
        };
        Some(Wanted { query, again })
    }

    /// The window may be closed or the user logged out since the search failed.
    fn still_shown(&self, query: &str) -> bool {
        let search = &self.lookup.state.borrow().search;
        search.query == query && search.error.is_some()
    }
}

impl<C> Lookup<C>
where
    C: CatalogSearch + TrackReader + AlbumReader + ArtistReader + PlaylistReader,
{
    async fn answer(&self, query: &str) -> Result<Action, CatalogError> {
        let query = query.to_string();
        let Some(link) = SpotifyLink::parse(&query) else {
            let result = Ok(search(&*self.catalog, &query).await?);
            return Ok(Action::SearchFinished { query, result });
        };
        let result = match self.follow(link).await {
            Ok(found) => Ok(found),
            Err(NotOpened::Problem(problem)) => Err(problem),
            // It may well open another time.
            Err(NotOpened::Failed(e)) => return Err(e),
        };
        Ok(Action::LinkFollowed { query, result })
    }

    /// Reads what the page needs anyway, so opening it asks for nothing more.
    async fn follow(&self, link: SpotifyLink) -> Result<RecentSearch, NotOpened> {
        let link = match (link, &self.short_links) {
            (SpotifyLink::Short(url), Some(links)) => {
                let target = links.target(&url).await?;
                SpotifyLink::parse(&target).unwrap_or(SpotifyLink::Other)
            }
            (link, _) => link,
        };
        let c = &*self.catalog;
        Ok(match link {
            SpotifyLink::Track(id) => {
                let found = TrackReader::tracks(c, &[id]).await?.pop();
                RecentSearch::Track(Box::new(found.ok_or(CatalogError::NotFound)?))
            }
            SpotifyLink::Album(id) => RecentSearch::Album(c.album(&id).await?.album),
            SpotifyLink::Artist(id) => RecentSearch::Artist(c.artist(&id).await?),
            SpotifyLink::Playlist(id) => self.playlist(id).await?,
            SpotifyLink::Short(_) | SpotifyLink::Other => {
                return Err(LinkProblem::Unsupported.into())
            }
        })
    }

    async fn playlist(&self, id: PlaylistId) -> Result<RecentSearch, NotOpened> {
        // Those on Home come another way than the Web API, which does not know them.
        let known = self.state.borrow().library.playlist(&id).cloned();
        if let Some(known) = known {
            return Ok(RecentSearch::Playlist(known));
        }
        let read = async {
            let playlist = self.catalog.playlist(&id).await?;
            // Spotify may tell the name of a playlist and still not give its songs.
            let first = PageReq::first(super::library::PAGE);
            PlaylistReader::tracks(&*self.catalog, &id, first).await?;
            Ok(RecentSearch::Playlist(playlist))
        };
        read.await.map_err(|e: CatalogError| match e.into() {
            NotOpened::Problem(LinkProblem::Missing)
                if id.as_str().starts_with(SPOTIFYS_PLAYLIST) =>
            {
                LinkProblem::SpotifysPlaylist.into()
            }
            other => other,
        })
    }
}

enum NotOpened {
    Problem(LinkProblem),
    Failed(CatalogError),
}

impl From<LinkProblem> for NotOpened {
    fn from(problem: LinkProblem) -> Self {
        Self::Problem(problem)
    }
}

impl From<CatalogError> for NotOpened {
    fn from(e: CatalogError) -> Self {
        match e {
            CatalogError::NotFound | CatalogError::Forbidden => LinkProblem::Missing.into(),
            e => Self::Failed(e),
        }
    }
}

async fn search<C: CatalogSearch>(catalog: &C, query: &str) -> Result<SearchResults, CatalogError> {
    // Jedno slovo ne daje korisne rezultate, a troši zahtev.
    if query.chars().count() < MIN_QUERY_CHARS {
        return Ok(SearchResults::default());
    }
    catalog
        .search(query, SearchKinds::ALL, PageReq::first(10))
        .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use duckify_domain::ports::LinkFuture;
    use duckify_domain::testing::FakeCatalog;

    /// Never answers.
    struct Slow;
    impl ShortLinks for Slow {
        fn target<'a>(&'a self, _url: &'a str) -> LinkFuture<'a> {
            Box::pin(std::future::pending())
        }
    }

    #[tokio::test]
    async fn new_query_interrupts_the_one_under_way() {
        let (tx, inbox) = mpsc::unbounded_channel();
        let bus = EventBus::new();
        let mut seen = bus.subscribe();
        let (_state, state) = watch::channel(AppState::default());
        let catalog = Arc::new(FakeCatalog::default());
        let service = SearchService::new(inbox, catalog, bus, Duration::from_millis(1), state)
            .short_links(Some(Arc::new(Slow)));
        let task = tokio::spawn(service.run());
        let result = tokio::time::timeout(Duration::from_secs(5), async {
            tx.send("https://spotify.link/slow".into()).unwrap();
            loop {
                match seen.recv().await.unwrap() {
                    Action::SearchStarted { query } if query.ends_with("slow") => {
                        tx.send("fast".into()).unwrap();
                    }
                    Action::SearchFinished { query, .. } | Action::LinkFollowed { query, .. } => {
                        break query
                    }
                    _ => {}
                }
            }
        })
        .await;
        assert_eq!(result.unwrap(), "fast");
        task.abort();
    }

    /// A search service with its state, on a clock that the test moves.
    struct Rig {
        catalog: Arc<FakeCatalog>,
        inbox: mpsc::UnboundedSender<String>,
        state: Arc<watch::Sender<AppState>>,
    }

    impl Rig {
        async fn failing(error: CatalogError) -> Self {
            let (inbox, rx) = mpsc::unbounded_channel();
            let (state, seen) = watch::channel(AppState::default());
            let (bus, catalog) = (EventBus::new(), Arc::new(FakeCatalog::default()));
            let (state, mut actions) = (Arc::new(state), bus.subscribe());
            let store = state.clone();
            tokio::spawn(async move {
                while let Ok(action) = actions.recv().await {
                    store.send_modify(|s| crate::store::reduce(s, action));
                }
            });
            let debounce = Duration::from_millis(1);
            tokio::spawn(SearchService::new(rx, catalog.clone(), bus, debounce, seen).run());
            let rig = Self {
                catalog,
                inbox,
                state,
            };
            rig.fail_with(Some(error));
            rig.search("duck");
            rig.pass(1).await;
            assert_eq!(rig.searches(), 1);
            rig
        }

        fn fail_with(&self, error: Option<CatalogError>) {
            *self.catalog.search_fails.lock().unwrap() = error;
        }

        fn search(&self, query: &str) {
            self.inbox.send(query.into()).unwrap();
        }

        async fn pass(&self, secs: u64) {
            tokio::time::sleep(Duration::from_secs(secs)).await;
        }

        fn searches(&self) -> usize {
            self.catalog
                .searches
                .load(std::sync::atomic::Ordering::SeqCst)
        }

        fn again(&self) -> Option<SearchAgain> {
            self.state.borrow().search.error.as_ref().map(|f| f.again)
        }
    }

    fn limited(secs: u64) -> CatalogError {
        CatalogError::RateLimited {
            retry_after: Some(Duration::from_secs(secs)),
        }
    }

    #[tokio::test(start_paused = true)]
    async fn search_repeats_by_itself_after_a_short_wait() {
        let rig = Rig::failing(limited(40)).await;
        assert!(matches!(rig.again(), Some(SearchAgain::ByItself(_))));
        rig.fail_with(None);
        rig.pass(30).await;
        assert_eq!(rig.searches(), 1);
        rig.pass(15).await;
        assert_eq!(rig.searches(), 2);
        assert!(rig.state.borrow().search.results.is_some());
        rig.pass(3600).await;
        assert_eq!(rig.searches(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn search_repeats_by_itself_only_once() {
        let rig = Rig::failing(limited(40)).await;
        rig.pass(45).await;
        assert_eq!(rig.searches(), 2);
        assert!(matches!(rig.again(), Some(SearchAgain::After(_))));
        rig.pass(3600).await;
        assert_eq!(rig.searches(), 2);
        assert_eq!(rig.again(), Some(SearchAgain::Now));
    }

    #[tokio::test(start_paused = true)]
    async fn after_a_long_wait_the_user_repeats_the_search() {
        let quota = CatalogError::QuotaExceeded {
            retry_after: Some(Duration::from_secs(7200)),
        };
        let rig = Rig::failing(quota).await;
        assert!(matches!(rig.again(), Some(SearchAgain::After(_))));
        rig.pass(7205).await;
        assert_eq!((rig.searches(), rig.again()), (1, Some(SearchAgain::Now)));
        rig.fail_with(None);
        rig.search("duck");
        rig.pass(1).await;
        assert_eq!((rig.searches(), rig.again()), (2, None));
    }

    #[tokio::test(start_paused = true)]
    async fn another_query_or_a_closed_page_calls_the_repeat_off() {
        let rig = Rig::failing(limited(40)).await;
        rig.fail_with(None);
        rig.search("goose");
        rig.pass(60).await;
        assert_eq!(rig.searches(), 2);
        assert_eq!(rig.state.borrow().search.query, "goose");

        let rig = Rig::failing(limited(40)).await;
        rig.state.send_modify(|s| s.search = Default::default());
        rig.pass(60).await;
        assert_eq!(rig.searches(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn another_api_key_ends_the_wait() {
        let rig = Rig::failing(limited(7200)).await;
        let key = duckify_domain::ports::ApiKey::default();
        rig.state.send_modify(|s| s.api_key.key = Some(key));
        rig.pass(1).await;
        assert_eq!(rig.again(), Some(SearchAgain::Now));
    }
}
