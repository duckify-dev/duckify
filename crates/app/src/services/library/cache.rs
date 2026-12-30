//! Cache of whole lists: in memory, and on disk (if there is one) so they are there at the
//! next start too.

use super::super::disk::{self, now_ms, Disk};
use crate::store::{CachedList, CachedPlaylists, ListSource};
use duckify_domain::ports::KeyValueStore;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Disk key of the playlist list, shown at the next start before the login ends.
const PLAYLISTS_KEY: &str = "playlists";

/// Ključ liste u kešu (memorija i disk).
fn cache_key(source: &ListSource) -> String {
    match source {
        ListSource::Saved => "list:saved".into(),
        ListSource::Playlist(id) => format!("list:playlist:{id}"),
        ListSource::Album(id) => format!("list:album:{id}"),
    }
}

/// Keš celih lista: u memoriji, i (ako je dat) na disku da preživi restart.
#[derive(Clone, Default)]
pub struct ListCache {
    /// `None` = used since the start, but now only on disk.
    memory: Arc<Mutex<HashMap<String, Option<CachedList>>>>,
    disk: Disk,
}

impl ListCache {
    pub fn new(disk: Option<Arc<dyn KeyValueStore>>) -> Self {
        Self {
            memory: Arc::default(),
            disk: disk.into(),
        }
    }

    pub fn get(&self, source: &ListSource) -> Option<CachedList> {
        let key = cache_key(source);
        if let Some(Some(l)) = self.memory.lock().ok()?.get(&key) {
            return Some(l.clone());
        }
        let mut list: CachedList = self.disk.read(&key)?;
        let undated = !list.dated && !matches!(source, ListSource::Album(_));
        let no_episodes = !list.episodes && list.scanned as usize > list.tracks.len();
        if undated || no_episodes || (list.scanned == 0 && !list.is_complete()) {
            // Zapis starije verzije: ne zna se odakle treba nastaviti, ili kad je
            // koja pesma dodata, ili su epizode izostavljene.
            list.fetched_at_ms = 0;
            list.version = None;
        }
        if let Ok(mut m) = self.memory.lock() {
            m.insert(key, Some(list.clone()));
        }
        Some(list)
    }

    /// Označava listu zastarelom (posle izmene), pa se sledeći put preuzima ponovo.
    pub fn mark_stale(&self, source: &ListSource) {
        if let Some(mut l) = self.get(source) {
            l.fetched_at_ms = 0;
            l.version = None;
            self.put(source, l);
        }
    }

    /// The cached list was confirmed current: restart its freshness window.
    pub fn touch(&self, source: &ListSource) {
        if let Some(mut l) = self.get(source) {
            l.fetched_at_ms = now_ms();
            self.put(source, l);
        }
    }

    pub(super) fn playlists(&self) -> Option<CachedPlaylists> {
        self.disk.read(PLAYLISTS_KEY)
    }

    pub(super) fn put_playlists(&self, list: &CachedPlaylists) {
        self.disk.cache(PLAYLISTS_KEY, list);
    }

    /// Leaves the lists only on disk; without one they stay. So does `kept`, which
    /// shares its songs with the list on screen.
    pub(super) fn free_memory(&self, kept: Option<&ListSource>) {
        if !self.disk.is_there() {
            return;
        }
        if let Ok(mut m) = self.memory.lock() {
            let kept = kept.map(cache_key);
            m.iter_mut()
                .filter(|(key, _)| Some(*key) != kept.as_ref())
                .for_each(|(_, l)| *l = None);
        }
    }

    /// Forgets every list used since the start (memory and disk), the playlist list
    /// and the liked songs. Other lists on disk expire by themselves.
    pub fn clear(&self) {
        let keys: Vec<String> = self
            .memory
            .lock()
            .map(|mut m| m.drain().map(|(k, _)| k).collect())
            .unwrap_or_default();
        let always = ["list:saved", PLAYLISTS_KEY];
        for key in keys.iter().map(String::as_str).chain(always) {
            self.disk.delete(key);
        }
    }

    pub fn put(&self, source: &ListSource, list: CachedList) {
        self.save(source, list, true);
    }

    /// `to_disk`: a long list that is still loading does not have to be written after
    /// every page.
    pub(super) fn save(&self, source: &ListSource, list: CachedList, to_disk: bool) {
        let key = cache_key(source);
        if to_disk {
            self.disk.cache(&key, &list);
        }
        if let Ok(mut m) = self.memory.lock() {
            m.insert(key, Some(list));
        }
    }
}

/// Koliko dugo se keširana lista smatra svežom (bez ponovnog preuzimanja).
const LIST_FRESH: Duration = Duration::from_secs(15 * 60);

pub(super) fn is_fresh(c: &CachedList) -> bool {
    c.fetched_at_ms > 0 && disk::is_fresh(c.fetched_at_ms, LIST_FRESH)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use duckify_domain::testing::fake_track;

    pub fn cached(tracks: usize, scanned: u32, total: u32) -> CachedList {
        CachedList {
            title: None,
            album: None,
            tracks: Arc::new(
                (0..tracks)
                    .map(|i| fake_track(&format!("t{i}"), "a", "x", "y"))
                    .collect(),
            ),
            total,
            scanned,
            fetched_at_ms: now_ms(),
            version: Some("v".into()),
            dated: true,
            episodes: true,
        }
    }

    #[test]
    fn freed_memory_keeps_the_open_list() {
        /// Has nothing, so what is found was in memory.
        struct Empty;
        impl KeyValueStore for Empty {
            fn get(&self, _: &str) -> Result<Option<Vec<u8>>, duckify_domain::StorageError> {
                Ok(None)
            }
            fn put(
                &self,
                _: &str,
                _: &[u8],
                _: Option<std::time::Duration>,
            ) -> Result<(), duckify_domain::StorageError> {
                Ok(())
            }
            fn delete(&self, _: &str) -> Result<(), duckify_domain::StorageError> {
                Ok(())
            }
        }
        let cache = ListCache::new(Some(Arc::new(Empty)));
        let open = ListSource::Playlist("p".into());
        cache.put(&open, cached(48, 48, 80));
        cache.put(&ListSource::Saved, cached(10, 10, 10));
        cache.free_memory(Some(&open));
        assert_eq!(cache.get(&open).unwrap().tracks.len(), 48);
        assert!(cache.get(&ListSource::Saved).is_none());
    }

    #[test]
    fn partial_list_saved_by_an_older_version_is_fetched_again() {
        struct Disk(Vec<u8>);
        impl KeyValueStore for Disk {
            fn get(&self, _: &str) -> Result<Option<Vec<u8>>, duckify_domain::StorageError> {
                Ok(Some(self.0.clone()))
            }
            fn put(
                &self,
                _: &str,
                _: &[u8],
                _: Option<std::time::Duration>,
            ) -> Result<(), duckify_domain::StorageError> {
                Ok(())
            }
            fn delete(&self, _: &str) -> Result<(), duckify_domain::StorageError> {
                Ok(())
            }
        }
        let load = |list: &CachedList| {
            let mut json = serde_json::to_value(list).unwrap();
            json.as_object_mut().unwrap().remove("scanned");
            let disk = Disk(serde_json::to_vec(&json).unwrap());
            ListCache::new(Some(Arc::new(disk)))
                .get(&ListSource::Saved)
                .unwrap()
        };
        assert!(!is_fresh(&load(&cached(48, 0, 80))));
        assert!(is_fresh(&load(&cached(48, 0, 48))));
        // Without the dates its songs cannot be sorted by them.
        let undated = CachedList {
            dated: false,
            ..cached(48, 0, 48)
        };
        assert!(!is_fresh(&load(&undated)));
        // It left the episodes out, so they are missing from the list.
        let older = |loaded, scanned| CachedList {
            episodes: false,
            ..cached(loaded, scanned, 48)
        };
        let read = |list: &CachedList| {
            let disk = Disk(serde_json::to_vec(list).unwrap());
            let cache = ListCache::new(Some(Arc::new(disk)));
            cache.get(&ListSource::Saved).unwrap()
        };
        assert!(!is_fresh(&read(&older(46, 48))));
        assert!(is_fresh(&read(&older(48, 48))));
    }
}
