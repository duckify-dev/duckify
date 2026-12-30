//! Pretraga sa debounce-om: upit se šalje tek kad korisnik prestane da kuca.
//! A link to Spotify is not searched for: what it leads to is opened.

use crate::bus::EventBus;
use crate::store::{Action, AppState, LinkProblem, RecentSearch};
use duckify_domain::ports::{
    AlbumReader, ArtistReader, CatalogSearch, PlaylistReader, ShortLinks, TrackReader,
};
use duckify_domain::{CatalogError, PageReq, PlaylistId, SearchKinds, SearchResults, SpotifyLink};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{mpsc, watch};

/// Najkraći upit koji ide na mrežu.
const MIN_QUERY_CHARS: usize = 2;

/// Spotify's own playlists have IDs that start like this.
const SPOTIFYS_PLAYLIST: &str = "37i9dQZF1";

pub struct SearchService<C> {
    inbox: mpsc::UnboundedReceiver<String>,
    bus: EventBus,
    debounce: Duration,
    lookup: Lookup<C>,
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
        loop {
            let mut query = match waiting.take() {
                Some(q) => q,
                None => match self.inbox.recv().await {
                    Some(q) => q,
                    None => return,
                },
            };
            // Čekaj tišinu; svaki novi upit poništava prethodni.
            loop {
                tokio::select! {
                    next = self.inbox.recv() => match next {
                        Some(q) => query = q,
                        None => return,
                    },
                    () = tokio::time::sleep(self.debounce) => break,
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
                answer = self.lookup.answer(&query) => self.bus.publish(answer),
            }
        }
    }
}

impl<C> Lookup<C>
where
    C: CatalogSearch + TrackReader + AlbumReader + ArtistReader + PlaylistReader,
{
    async fn answer(&self, query: &str) -> Action {
        let query = query.to_string();
        let Some(link) = SpotifyLink::parse(&query) else {
            let result = search(&*self.catalog, &query).await;
            return Action::SearchFinished { query, result };
        };
        let result = match self.follow(link).await {
            Ok(found) => Ok(found),
            Err(NotOpened::Problem(problem)) => Err(problem),
            // It may well open another time.
            Err(NotOpened::Failed(e)) => {
                return Action::SearchFinished {
                    query,
                    result: Err(e),
                }
            }
        };
        Action::LinkFollowed { query, result }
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
            SpotifyLink::Podcast => return Err(LinkProblem::Podcast.into()),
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
}
