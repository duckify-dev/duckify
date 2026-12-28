//! What the services keep on disk between runs, as JSON.
//!
//! None of it is needed: without a disk, or with a record that cannot be read, a service
//! asks the server again. So nothing here fails, it only says so in the log.

use duckify_domain::ports::KeyValueStore;
use serde::de::DeserializeOwned;
use serde::Serialize;
use std::sync::Arc;
use std::time::Duration;

/// How long something that can be loaded again stays without being used.
const CACHE_TTL: Duration = Duration::from_secs(30 * 24 * 3600);

/// The store, if there is one.
#[derive(Clone, Default)]
pub(super) struct Disk(Option<Arc<dyn KeyValueStore>>);

impl From<Option<Arc<dyn KeyValueStore>>> for Disk {
    fn from(store: Option<Arc<dyn KeyValueStore>>) -> Self {
        Self(store)
    }
}

impl Disk {
    pub fn is_there(&self) -> bool {
        self.0.is_some()
    }

    pub fn read<T: DeserializeOwned>(&self, key: &str) -> Option<T> {
        let bytes = self.0.as_ref()?.get(key).ok()??;
        serde_json::from_slice(&bytes)
            .map_err(|e| tracing::debug!(error = %e, key, "saved record unreadable"))
            .ok()
    }

    /// Something that can be loaded again.
    pub fn cache(&self, key: &str, value: &impl Serialize) {
        self.write(key, value, Some(CACHE_TTL));
    }

    /// Something that only this computer knows: it does not expire.
    pub fn keep(&self, key: &str, value: &impl Serialize) {
        self.write(key, value, None);
    }

    fn write(&self, key: &str, value: &impl Serialize, ttl: Option<Duration>) {
        let Some(store) = &self.0 else { return };
        let saved = serde_json::to_vec(value)
            .map_err(|e| e.to_string())
            .and_then(|bytes| store.put(key, &bytes, ttl).map_err(|e| e.to_string()));
        if let Err(error) = saved {
            tracing::warn!(%error, key, "record not saved");
        }
    }

    pub fn delete(&self, key: &str) {
        if let Some(store) = &self.0 {
            if let Err(error) = store.delete(key) {
                tracing::warn!(%error, key, "record not deleted");
            }
        }
    }
}

/// Now, as written next to what is saved.
pub(super) fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// Whether what was read at `at_ms` still counts as new.
pub(super) fn is_fresh(at_ms: u64, fresh_for: Duration) -> bool {
    now_ms().saturating_sub(at_ms) < fresh_for.as_millis() as u64
}
