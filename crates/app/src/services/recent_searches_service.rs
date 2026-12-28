//! What the user searched for or opened from the results lately, newest first.
//!
//! Kept on this computer only, for the account that is logged in: another account does
//! not see it, and a logout deletes it.

use crate::bus::EventBus;
use crate::store::{Action, RecentSearch, SessionStatus};
use duckify_domain::ports::KeyValueStore;
use duckify_domain::UserId;
use std::sync::Arc;
use tokio::sync::{broadcast, mpsc};

const MOST: usize = 14;
const KEY: &str = "recent_searches";

#[derive(Clone, Debug)]
pub enum RecentRequest {
    /// Puts it on top, also when it is already in the list.
    Add(RecentSearch),
    Remove(RecentSearch),
    Clear,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Saved {
    owner: UserId,
    items: Vec<RecentSearch>,
}

pub struct RecentSearchesService {
    inbox: mpsc::UnboundedReceiver<RecentRequest>,
    bus: EventBus,
    events: broadcast::Receiver<Action>,
    disk: Option<Arc<dyn KeyValueStore>>,
    /// `None` until someone logs in; nothing is remembered before that.
    shown: Option<Saved>,
}

impl RecentSearchesService {
    pub fn new(
        inbox: mpsc::UnboundedReceiver<RecentRequest>,
        bus: EventBus,
        disk: Option<Arc<dyn KeyValueStore>>,
    ) -> Self {
        Self {
            inbox,
            events: bus.subscribe(),
            bus,
            disk,
            shown: None,
        }
    }

    pub async fn run(mut self) {
        loop {
            tokio::select! {
                // A request never overtakes the login or logout before it.
                biased;
                ev = self.events.recv() => match ev {
                    Ok(Action::Session(SessionStatus::LoggedIn(p))) => self.logged_in(p.id),
                    Ok(Action::SignedOut) => {
                        self.shown = None;
                        if let Some(disk) = &self.disk {
                            if let Err(e) = disk.delete(KEY) {
                                tracing::warn!(error = %e, "recent searches not deleted");
                            }
                        }
                        self.publish();
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                    _ => {}
                },
                req = self.inbox.recv() => match req {
                    Some(req) => self.change(req),
                    None => break,
                },
            }
        }
    }

    fn logged_in(&mut self, account: UserId) {
        if !self.shown.as_ref().is_some_and(|s| s.owner == account) {
            let saved = self.read().filter(|s| s.owner == account);
            self.shown = Some(saved.unwrap_or(Saved {
                owner: account,
                items: Vec::new(),
            }));
        }
        self.publish();
    }

    fn change(&mut self, req: RecentRequest) {
        let Some(Saved { items, .. }) = &mut self.shown else {
            return;
        };
        match req {
            RecentRequest::Add(item) => {
                items.retain(|i| !i.is_same(&item));
                items.insert(0, item);
                items.truncate(MOST);
            }
            RecentRequest::Remove(item) => items.retain(|i| !i.is_same(&item)),
            RecentRequest::Clear => items.clear(),
        }
        self.write();
        self.publish();
    }

    fn publish(&self) {
        let items = self.shown.as_ref().map(|s| s.items.clone());
        self.bus
            .publish(Action::RecentSearches(Arc::new(items.unwrap_or_default())));
    }

    fn read(&self) -> Option<Saved> {
        let bytes = self.disk.as_ref()?.get(KEY).ok()??;
        serde_json::from_slice(&bytes)
            .map_err(|e| tracing::debug!(error = %e, "saved recent searches unreadable"))
            .ok()
    }

    fn write(&self) {
        let (Some(disk), Some(shown)) = (&self.disk, &self.shown) else {
            return;
        };
        let saved = serde_json::to_vec(shown)
            .map_err(|e| e.to_string())
            .and_then(|b| disk.put(KEY, &b, None).map_err(|e| e.to_string()));
        if let Err(e) = saved {
            tracing::warn!(error = %e, "recent searches not saved");
        }
    }
}
