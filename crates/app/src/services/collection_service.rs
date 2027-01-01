//! Albums in the user's library, and the podcasts and artists they follow.
//!
//! The lists are kept whole, also on disk, and are read from the server again only
//! when a page that shows them opens. Changes show at once and go back if Spotify
//! refuses them.
//!
//! Following needs a permission that logins saved by older versions do not have. The
//! user is asked for it only when they follow someone, and the change is made after.

use super::disk::Disk;
use super::support::failed;
use crate::bus::EventBus;
use crate::store::{Access, Action, Loadable, OpenPage, SessionStatus};
use duckify_domain::ports::{Collection, KeyValueStore, Permission};
use duckify_domain::{Album, AlbumId, Artist, CatalogError, Page, PageReq, UserId};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{broadcast, mpsc};
use tokio::task::JoinSet;
use tokio::time::Instant;

/// How long the lists are shown without asking the server again.
const FRESH: Duration = Duration::from_secs(5 * 60);
/// A list read this soon after a change may not have it yet.
const SETTLE: Duration = Duration::from_secs(60);
const ALBUMS_PAGE: u32 = 50;
/// Against a list without an end.
const MAX_PAGES: usize = 200;
/// Disk key of all the lists.
const KEY: &str = "collection";

#[derive(Clone, Debug, PartialEq)]
pub enum CollectionRequest {
    /// A page that shows the lists has opened.
    Load,
    Change(Change),
    /// The user does not want to allow following.
    RefuseFollowing,
    ClearCache,
}

/// Something put into the library (`true`) or taken out of it.
#[derive(Clone, Debug, PartialEq)]
pub enum Change {
    /// Or a podcast.
    Album(Album, bool),
    Artist(Artist, bool),
}

impl Change {
    fn undone(&self) -> Self {
        match self {
            Self::Album(a, on) => Self::Album(a.clone(), !on),
            Self::Artist(a, on) => Self::Artist(a.clone(), !on),
        }
    }

    async fn send<C: Collection>(&self, catalog: &C) -> Result<(), CatalogError> {
        match self {
            Self::Album(a, on) => catalog.set_album_saved(&a.id, *on).await,
            Self::Artist(a, on) => catalog.set_followed(&a.id, *on).await,
        }
    }

    fn done_text(&self) -> String {
        let (key, name) = match self {
            Self::Album(a, true) if a.id.is_show() => ("notice.followed", &a.name),
            Self::Album(a, false) if a.id.is_show() => ("notice.unfollowed", &a.name),
            Self::Album(a, true) => ("notice.album_saved", &a.name),
            Self::Album(a, false) => ("notice.album_removed", &a.name),
            Self::Artist(a, true) => ("notice.followed", &a.name),
            Self::Artist(a, false) => ("notice.unfollowed", &a.name),
        };
        duckify_i18n::tf(key, &[("name", name)])
    }

    fn failed(&self, e: &CatalogError) -> Action {
        let action = match self {
            Self::Album(a, true) if a.id.is_show() => "notice.action_follow_show",
            Self::Album(a, false) if a.id.is_show() => "notice.action_unfollow_show",
            Self::Album(_, true) => "notice.action_save_album",
            Self::Album(_, false) => "notice.action_remove_album",
            Self::Artist(_, true) => "notice.action_follow",
            Self::Artist(_, false) => "notice.action_unfollow",
        };
        failed(action, e)
    }
}

/// Two of the lists hold albums, for a podcast is one too.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shelf {
    Albums,
    Shows,
}

impl Shelf {
    const ALL: [Self; 2] = [Self::Albums, Self::Shows];

    fn of(id: &AlbumId) -> Self {
        if id.is_show() {
            Self::Shows
        } else {
            Self::Albums
        }
    }

    fn action(self, list: Loadable<Arc<Vec<Album>>>) -> Action {
        match self {
            Self::Albums => Action::SavedAlbums(list),
            Self::Shows => Action::SavedShows(list),
        }
    }

    async fn page<C: Collection>(
        self,
        catalog: &C,
        page: PageReq,
    ) -> Result<Page<Album>, CatalogError> {
        match self {
            Self::Albums => catalog.saved_albums(page).await,
            Self::Shows => catalog.saved_shows(page).await,
        }
    }
}

/// How a list stands with the server.
#[derive(Clone, Copy, Default)]
struct Reading {
    /// When it was last read.
    at: Option<Instant>,
    under_way: bool,
}

impl Reading {
    fn is_needed(&self) -> bool {
        !self.under_way && !self.at.is_some_and(|t| t.elapsed() < FRESH)
    }
}

/// The lists as shown and as saved on disk; `None` = not known yet.
#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
struct Lists {
    owner: Option<UserId>,
    /// Saved last first.
    albums: Option<Arc<Vec<Album>>>,
    /// Followed last first.
    shows: Option<Arc<Vec<Album>>>,
    /// By name: Spotify's own order means nothing to the user.
    artists: Option<Arc<Vec<Artist>>>,
}

impl Lists {
    fn shelf(&mut self, shelf: Shelf) -> &mut Option<Arc<Vec<Album>>> {
        match shelf {
            Shelf::Albums => &mut self.albums,
            Shelf::Shows => &mut self.shows,
        }
    }

    /// Makes the change in the list it is about, if that one is known.
    fn apply(&mut self, change: &Change) {
        match change {
            Change::Album(album, on) => {
                if let Some(list) = self.shelf(Shelf::of(&album.id)) {
                    let list = Arc::make_mut(list);
                    let at = list.iter().position(|a| a.id == album.id);
                    match (at, on) {
                        (None, true) => list.insert(0, album.clone()),
                        (Some(at), false) => drop(list.remove(at)),
                        _ => {}
                    }
                }
            }
            Change::Artist(artist, on) => {
                if let Some(list) = self.artists.as_mut() {
                    let list = Arc::make_mut(list);
                    list.retain(|a| a.id != artist.id);
                    if *on {
                        list.push(artist.clone());
                        by_name(list);
                    }
                }
            }
        }
    }
}

fn by_name(artists: &mut [Artist]) {
    artists.sort_by_cached_key(|a| a.name.to_lowercase());
}

enum Answer {
    /// `None` = the list on screen is still right.
    Albums(Shelf, Result<Option<Vec<Album>>, CatalogError>),
    Artists(Result<Vec<Artist>, CatalogError>),
    Changed(Change, Result<(), CatalogError>),
}

pub struct CollectionService<C> {
    inbox: mpsc::UnboundedReceiver<CollectionRequest>,
    catalog: Arc<C>,
    bus: EventBus,
    events: broadcast::Receiver<Action>,
    disk: Disk,
    lists: Lists,
    /// Somebody is logged in, so requests can be sent.
    logged_in: bool,
    /// Asked for before the login ended.
    wanted: bool,
    /// By [`Shelf`].
    shelves: [Reading; 2],
    artists: Reading,
    /// `None` = not known yet whether the login allows following.
    may_follow: Option<bool>,
    /// To be made once following is allowed.
    pending: Option<Change>,
    /// Changes made lately, oldest first.
    recent: Vec<(Instant, Change)>,
    /// Sends the changes one at a time, in their order.
    changes: Option<mpsc::UnboundedSender<Change>>,
    /// Requests of this login; the end of the login stops them.
    tasks: JoinSet<Answer>,
    answers_tx: mpsc::UnboundedSender<Answer>,
    answers: mpsc::UnboundedReceiver<Answer>,
}

impl<C: Collection + 'static> CollectionService<C> {
    pub fn new(
        inbox: mpsc::UnboundedReceiver<CollectionRequest>,
        catalog: Arc<C>,
        bus: EventBus,
        disk: Option<Arc<dyn KeyValueStore>>,
    ) -> Self {
        let (answers_tx, answers) = mpsc::unbounded_channel();
        Self {
            inbox,
            catalog,
            events: bus.subscribe(),
            bus,
            disk: disk.into(),
            lists: Lists::default(),
            logged_in: false,
            wanted: false,
            shelves: Default::default(),
            artists: Reading::default(),
            may_follow: None,
            pending: None,
            recent: Vec::new(),
            changes: None,
            tasks: JoinSet::new(),
            answers_tx,
            answers,
        }
    }

    pub async fn run(mut self) {
        self.lists = self.disk.read::<Lists>(KEY).unwrap_or_default();
        self.show();
        loop {
            tokio::select! {
                req = self.inbox.recv() => match req {
                    Some(CollectionRequest::Load) => self.load(),
                    Some(CollectionRequest::Change(c)) => self.change(c),
                    Some(CollectionRequest::RefuseFollowing) => self.pending = None,
                    Some(CollectionRequest::ClearCache) => {
                        self.outdated();
                        self.disk.delete(KEY);
                    }
                    None => break,
                },
                Some(Ok(answer)) = self.tasks.join_next() => self.answered(answer),
                Some(answer) = self.answers.recv() => self.answered(answer),
                ev = self.events.recv() => match ev {
                    Ok(Action::Session(SessionStatus::LoggedIn(p))) => self.logged_in(p.id),
                    Ok(Action::SignedOut) => {
                        self.stop();
                        self.logged_in = false;
                        self.lists = Lists::default();
                        self.disk.delete(KEY);
                    }
                    Ok(Action::Reload(
                        OpenPage::Library | OpenPage::List(_) | OpenPage::Artist(_),
                    )) => {
                        self.outdated();
                        self.load();
                    }
                    Ok(Action::Access(Permission::Following, Access::Allowed)) => self.allowed(),
                    Err(broadcast::error::RecvError::Closed) => break,
                    _ => {}
                },
            }
        }
    }

    // --- login ---

    /// Forgets everything about the login, also requests under way.
    fn stop(&mut self) {
        self.tasks = JoinSet::new();
        self.changes = None;
        (self.answers_tx, self.answers) = mpsc::unbounded_channel();
        self.shelves = Default::default();
        self.artists = Reading::default();
        self.may_follow = None;
        self.pending = None;
        self.recent.clear();
    }

    fn logged_in(&mut self, account: UserId) {
        self.stop();
        if self.lists.owner.as_ref() != Some(&account) {
            self.lists = Lists {
                owner: Some(account),
                ..Lists::default()
            };
        }
        self.logged_in = true;
        // Again also when they are on screen: a login that ended took them away.
        self.show();
        if std::mem::take(&mut self.wanted) {
            self.load();
        }
    }

    fn show(&mut self) {
        for shelf in Shelf::ALL {
            self.show_albums(shelf);
        }
        self.show_artists();
    }

    fn show_albums(&mut self, shelf: Shelf) {
        let loading = self.shelves[shelf as usize].under_way;
        let list = loadable(self.lists.shelf(shelf).clone(), loading);
        self.bus.publish(shelf.action(list));
    }

    fn show_artists(&self) {
        let list = loadable(self.lists.artists.clone(), self.artists.under_way);
        self.bus.publish(Action::FollowedArtists(list));
    }

    // --- reading ---

    /// The next [`Self::load`] reads the lists again, however new they are.
    fn outdated(&mut self) {
        self.shelves.iter_mut().for_each(|s| s.at = None);
        self.artists.at = None;
    }

    fn load(&mut self) {
        if !self.logged_in {
            self.wanted = true;
            return;
        }
        for shelf in Shelf::ALL {
            self.load_albums(shelf);
        }
        // Without the permission the answer is known.
        if self.may_follow != Some(false) {
            self.load_artists();
        }
    }

    fn load_albums(&mut self, shelf: Shelf) {
        let reading = &mut self.shelves[shelf as usize];
        if !reading.is_needed() {
            return;
        }
        reading.under_way = true;
        self.show_albums(shelf);
        let (c, known) = (self.catalog.clone(), self.lists.shelf(shelf).clone());
        self.tasks
            .spawn(async move { Answer::Albums(shelf, read_albums(&*c, shelf, known).await) });
    }

    fn load_artists(&mut self) {
        if !self.artists.is_needed() {
            return;
        }
        self.artists.under_way = true;
        self.show_artists();
        let c = self.catalog.clone();
        self.tasks
            .spawn(async move { Answer::Artists(read_artists(&*c).await) });
    }

    // --- changes ---

    fn change(&mut self, change: Change) {
        if !self.logged_in {
            return;
        }
        if matches!(change, Change::Artist(..)) && self.may_follow == Some(false) {
            self.ask(change);
            return;
        }
        self.lists.apply(&change);
        self.show_change(&change);
        self.recent.push((Instant::now(), change.clone()));
        let changes = self.changes.get_or_insert_with(|| {
            let (tx, mut rx) = mpsc::unbounded_channel::<Change>();
            let (c, answers) = (self.catalog.clone(), self.answers_tx.clone());
            // Ends with the sender or when nobody reads the answers any more.
            tokio::spawn(async move {
                while let Some(change) = rx.recv().await {
                    let r = change.send(&*c).await;
                    if answers.send(Answer::Changed(change, r)).is_err() {
                        break;
                    }
                }
            });
            tx
        });
        let _ = changes.send(change);
    }

    fn show_change(&mut self, change: &Change) {
        match change {
            Change::Album(a, _) => self.show_albums(Shelf::of(&a.id)),
            Change::Artist(..) => self.show_artists(),
        }
    }

    /// The change waits until the user allows following.
    fn ask(&mut self, change: Change) {
        self.pending = Some(change);
        self.bus
            .publish(Action::Access(Permission::Following, Access::Asking));
    }

    fn allowed(&mut self) {
        // Also comes back from `answered`.
        if self.may_follow == Some(true) {
            return;
        }
        self.may_follow = Some(true);
        if let Some(change) = self.pending.take() {
            self.change(change);
        }
        self.load_artists();
    }

    // --- answers ---

    fn answered(&mut self, answer: Answer) {
        match answer {
            Answer::Albums(shelf, r) => {
                self.shelves[shelf as usize].under_way = false;
                match r {
                    Ok(list) => {
                        self.shelves[shelf as usize].at = Some(Instant::now());
                        if let Some(list) = list {
                            *self.lists.shelf(shelf) = Some(Arc::new(list));
                            self.repeat_recent();
                            self.disk.cache(KEY, &self.lists);
                        }
                        self.show_albums(shelf);
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, ?shelf, "saved albums not loaded");
                        self.show_albums(shelf);
                        if self.lists.shelf(shelf).is_none() {
                            let failed = Loadable::Failed(e.to_string());
                            self.bus.publish(shelf.action(failed));
                        }
                    }
                }
            }
            Answer::Artists(r) => {
                self.artists.under_way = false;
                match r {
                    Ok(mut list) => {
                        by_name(&mut list);
                        self.artists.at = Some(Instant::now());
                        self.lists.artists = Some(Arc::new(list));
                        self.repeat_recent();
                        self.disk.cache(KEY, &self.lists);
                        self.show_artists();
                        self.may_follow = Some(true);
                        self.bus
                            .publish(Action::Access(Permission::Following, Access::Allowed));
                    }
                    Err(CatalogError::Forbidden) if self.may_follow != Some(true) => {
                        self.show_artists();
                        // The user may have been asked already, after a change.
                        if self.may_follow.is_none() {
                            self.may_follow = Some(false);
                            self.bus
                                .publish(Action::Access(Permission::Following, Access::Needed));
                        }
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, "followed artists not loaded");
                        self.show_artists();
                        if self.lists.artists.is_none() {
                            let failed = Loadable::Failed(e.to_string());
                            self.bus.publish(Action::FollowedArtists(failed));
                        }
                    }
                }
            }
            Answer::Changed(change, Ok(())) => {
                self.bus.publish(Action::Toast(change.done_text()));
                self.disk.cache(KEY, &self.lists);
                // Made before the list was known: now it can be read.
                match change {
                    Change::Album(a, _) => {
                        let shelf = Shelf::of(&a.id);
                        if self.lists.shelf(shelf).is_none() {
                            self.load_albums(shelf);
                        }
                    }
                    Change::Artist(..) if self.lists.artists.is_none() => self.load_artists(),
                    Change::Artist(..) => {}
                }
            }
            Answer::Changed(change, Err(e)) => {
                if let Some(at) = self.recent.iter().position(|(_, c)| *c == change) {
                    self.recent.remove(at);
                }
                self.lists.apply(&change.undone());
                self.show_change(&change);
                // What is on the server is not certain: read it at the next chance.
                match &change {
                    Change::Artist(..)
                        if e == CatalogError::Forbidden && self.may_follow != Some(true) =>
                    {
                        self.may_follow = Some(false);
                        self.ask(change);
                        return;
                    }
                    Change::Artist(..) => self.artists.at = None,
                    Change::Album(a, _) => self.shelves[Shelf::of(&a.id) as usize].at = None,
                }
                self.bus.publish(change.failed(&e));
            }
        }
    }

    /// A list just read may be older than the user's last changes.
    fn repeat_recent(&mut self) {
        self.recent.retain(|(at, _)| at.elapsed() < SETTLE);
        for (_, change) in &self.recent {
            self.lists.apply(change);
        }
    }
}

fn loadable<T>(list: Option<T>, loading: bool) -> Loadable<T> {
    match list {
        Some(list) => Loadable::Loaded(list),
        None if loading => Loadable::Loading,
        None => Loadable::NotLoaded,
    }
}

/// All albums of the shelf, or `None` if they are still the `known` ones. Any change shows in
/// their number or on the first page: a newly saved album comes first.
async fn read_albums<C: Collection>(
    catalog: &C,
    shelf: Shelf,
    known: Option<Arc<Vec<Album>>>,
) -> Result<Option<Vec<Album>>, CatalogError> {
    let page = shelf.page(catalog, PageReq::first(ALBUMS_PAGE)).await?;
    if known.is_some_and(|k| k.len() == page.total as usize && k.starts_with(&page.items)) {
        return Ok(None);
    }
    let mut next = page.next();
    let mut all = page.items;
    for _ in 1..MAX_PAGES {
        let Some(req) = next else { break };
        let page = shelf.page(catalog, req).await?;
        next = page.next();
        all.extend(page.items);
    }
    Ok(Some(all))
}

async fn read_artists<C: Collection>(catalog: &C) -> Result<Vec<Artist>, CatalogError> {
    let mut all = Vec::new();
    let mut after = None;
    for _ in 0..MAX_PAGES {
        let page = catalog.followed_artists(after.as_ref()).await?;
        all.extend(page.items);
        after = page.next;
        if after.is_none() {
            break;
        }
    }
    Ok(all)
}
