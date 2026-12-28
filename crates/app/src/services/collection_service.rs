//! Albums in the user's library and the artists they follow.
//!
//! Both lists are kept whole, also on disk, and are read from the server again only
//! when a page that shows them opens. Changes show at once and go back if Spotify
//! refuses them.
//!
//! Following needs a permission that logins saved by older versions do not have. The
//! user is asked for it only when they follow someone, and the change is made after.

use super::library_service::LIST_CACHE_TTL;
use crate::bus::EventBus;
use crate::store::{Action, FollowAccess, Loadable, SessionStatus};
use duckify_domain::ports::{Collection, KeyValueStore};
use duckify_domain::{Album, Artist, CatalogError, PageReq, UserId};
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
/// Disk key of both lists.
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
            Self::Album(a, true) => ("notice.album_saved", &a.name),
            Self::Album(a, false) => ("notice.album_removed", &a.name),
            Self::Artist(a, true) => ("notice.followed", &a.name),
            Self::Artist(a, false) => ("notice.unfollowed", &a.name),
        };
        duckify_i18n::tf(key, &[("name", name)])
    }

    fn failed_text(&self, e: &CatalogError) -> String {
        let action = duckify_i18n::t(match self {
            Self::Album(_, true) => "notice.action_save_album",
            Self::Album(_, false) => "notice.action_remove_album",
            Self::Artist(_, true) => "notice.action_follow",
            Self::Artist(_, false) => "notice.action_unfollow",
        });
        duckify_i18n::tf("notice.failed", &[("action", &action), ("error", e)])
    }
}

/// Both lists as shown and as saved on disk; `None` = not known yet.
#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
struct Lists {
    owner: Option<UserId>,
    /// Saved last first.
    albums: Option<Arc<Vec<Album>>>,
    /// By name: Spotify's own order means nothing to the user.
    artists: Option<Arc<Vec<Artist>>>,
}

impl Lists {
    /// Makes the change in the list it is about, if that one is known.
    fn apply(&mut self, change: &Change) {
        match change {
            Change::Album(album, on) => {
                if let Some(list) = self.albums.as_mut() {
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
    Albums(Result<Option<Vec<Album>>, CatalogError>),
    Artists(Result<Vec<Artist>, CatalogError>),
    Changed(Change, Result<(), CatalogError>),
}

pub struct CollectionService<C> {
    inbox: mpsc::UnboundedReceiver<CollectionRequest>,
    catalog: Arc<C>,
    bus: EventBus,
    events: broadcast::Receiver<Action>,
    disk: Option<Arc<dyn KeyValueStore>>,
    lists: Lists,
    /// Somebody is logged in, so requests can be sent.
    logged_in: bool,
    /// Asked for before the login ended.
    wanted: bool,
    /// When each list was last read from the server.
    albums_at: Option<Instant>,
    artists_at: Option<Instant>,
    loading_albums: bool,
    loading_artists: bool,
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
            disk,
            lists: Lists::default(),
            logged_in: false,
            wanted: false,
            albums_at: None,
            artists_at: None,
            loading_albums: false,
            loading_artists: false,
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
        self.lists = self.read().unwrap_or_default();
        self.show();
        loop {
            tokio::select! {
                req = self.inbox.recv() => match req {
                    Some(CollectionRequest::Load) => self.load(),
                    Some(CollectionRequest::Change(c)) => self.change(c),
                    Some(CollectionRequest::RefuseFollowing) => self.pending = None,
                    Some(CollectionRequest::ClearCache) => {
                        self.albums_at = None;
                        self.artists_at = None;
                        self.delete();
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
                        self.delete();
                    }
                    Ok(Action::FollowAccess(FollowAccess::Allowed)) => self.allowed(),
                    Err(broadcast::error::RecvError::Closed) => break,
                    _ => {}
                },
            }
        }
    }

    // --- disk ---

    fn read(&self) -> Option<Lists> {
        let bytes = self.disk.as_ref()?.get(KEY).ok()??;
        serde_json::from_slice(&bytes)
            .map_err(|e| tracing::debug!(error = %e, "saved albums and artists unreadable"))
            .ok()
    }

    fn write(&self) {
        let Some(disk) = &self.disk else { return };
        let r = serde_json::to_vec(&self.lists)
            .map_err(|e| e.to_string())
            .and_then(|b| {
                disk.put(KEY, &b, Some(LIST_CACHE_TTL))
                    .map_err(|e| e.to_string())
            });
        if let Err(e) = r {
            tracing::warn!(error = %e, "albums and artists not saved");
        }
    }

    fn delete(&self) {
        if let Some(disk) = &self.disk {
            let _ = disk.delete(KEY);
        }
    }

    // --- login ---

    /// Forgets everything about the login, also requests under way.
    fn stop(&mut self) {
        self.tasks = JoinSet::new();
        self.changes = None;
        (self.answers_tx, self.answers) = mpsc::unbounded_channel();
        self.albums_at = None;
        self.artists_at = None;
        self.loading_albums = false;
        self.loading_artists = false;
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

    fn show(&self) {
        self.show_albums();
        self.show_artists();
    }

    fn show_albums(&self) {
        let list = loadable(self.lists.albums.clone(), self.loading_albums);
        self.bus.publish(Action::SavedAlbums(list));
    }

    fn show_artists(&self) {
        let list = loadable(self.lists.artists.clone(), self.loading_artists);
        self.bus.publish(Action::FollowedArtists(list));
    }

    // --- reading ---

    fn load(&mut self) {
        if !self.logged_in {
            self.wanted = true;
            return;
        }
        self.load_albums();
        // Without the permission the answer is known.
        if self.may_follow != Some(false) {
            self.load_artists();
        }
    }

    fn load_albums(&mut self) {
        if self.loading_albums || self.albums_at.is_some_and(|t| t.elapsed() < FRESH) {
            return;
        }
        self.loading_albums = true;
        self.show_albums();
        let (c, known) = (self.catalog.clone(), self.lists.albums.clone());
        self.tasks
            .spawn(async move { Answer::Albums(read_albums(&*c, known).await) });
    }

    fn load_artists(&mut self) {
        if self.loading_artists || self.artists_at.is_some_and(|t| t.elapsed() < FRESH) {
            return;
        }
        self.loading_artists = true;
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

    fn show_change(&self, change: &Change) {
        match change {
            Change::Album(..) => self.show_albums(),
            Change::Artist(..) => self.show_artists(),
        }
    }

    /// The change waits until the user allows following.
    fn ask(&mut self, change: Change) {
        self.pending = Some(change);
        self.bus.publish(Action::FollowAccess(FollowAccess::Asking));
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
            Answer::Albums(r) => {
                self.loading_albums = false;
                match r {
                    Ok(list) => {
                        self.albums_at = Some(Instant::now());
                        if let Some(list) = list {
                            self.lists.albums = Some(Arc::new(list));
                            self.repeat_recent();
                            self.write();
                        }
                        self.show_albums();
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, "saved albums not loaded");
                        self.show_albums();
                        if self.lists.albums.is_none() {
                            let failed = Loadable::Failed(e.to_string());
                            self.bus.publish(Action::SavedAlbums(failed));
                        }
                    }
                }
            }
            Answer::Artists(r) => {
                self.loading_artists = false;
                match r {
                    Ok(mut list) => {
                        by_name(&mut list);
                        self.artists_at = Some(Instant::now());
                        self.lists.artists = Some(Arc::new(list));
                        self.repeat_recent();
                        self.write();
                        self.show_artists();
                        self.may_follow = Some(true);
                        self.bus
                            .publish(Action::FollowAccess(FollowAccess::Allowed));
                    }
                    Err(CatalogError::Forbidden) if self.may_follow != Some(true) => {
                        self.show_artists();
                        // The user may have been asked already, after a change.
                        if self.may_follow.is_none() {
                            self.may_follow = Some(false);
                            self.bus.publish(Action::FollowAccess(FollowAccess::Needed));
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
                self.write();
                // Made before the list was known: now it can be read.
                match change {
                    Change::Album(..) if self.lists.albums.is_none() => self.load_albums(),
                    Change::Artist(..) if self.lists.artists.is_none() => self.load_artists(),
                    _ => {}
                }
            }
            Answer::Changed(change, Err(e)) => {
                if let Some(at) = self.recent.iter().position(|(_, c)| *c == change) {
                    self.recent.remove(at);
                }
                self.lists.apply(&change.undone());
                self.show_change(&change);
                let artist = matches!(change, Change::Artist(..));
                if artist && e == CatalogError::Forbidden && self.may_follow != Some(true) {
                    self.may_follow = Some(false);
                    self.ask(change);
                    return;
                }
                // What is on the server is not certain: read it at the next chance.
                if artist {
                    self.artists_at = None;
                } else {
                    self.albums_at = None;
                }
                self.bus.publish(Action::Notice(change.failed_text(&e)));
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

/// All saved albums, or `None` if they are still the `known` ones. Any change shows in
/// their number or on the first page: a newly saved album comes first.
async fn read_albums<C: Collection>(
    catalog: &C,
    known: Option<Arc<Vec<Album>>>,
) -> Result<Option<Vec<Album>>, CatalogError> {
    let page = catalog.saved_albums(PageReq::first(ALBUMS_PAGE)).await?;
    if known.is_some_and(|k| k.len() == page.total as usize && k.starts_with(&page.items)) {
        return Ok(None);
    }
    let mut next = page.next();
    let mut all = page.items;
    for _ in 1..MAX_PAGES {
        let Some(req) = next else { break };
        let page = catalog.saved_albums(req).await?;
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
