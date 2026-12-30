//! `RateLimited<T>`: klijentski limit (token bucket) + poštovanje 429 i `Retry-After`.
//!
//! Svaki zahtev prvo uzima žeton iz zajedničke kofe (`burst` žetona, puni se
//! `rate_per_sec` u sekundi), pa ni nalet klikova ne pravi nalet zahteva: Spotify
//! za nalet kažnjava satima (`Retry-After` od više sati).
//!
//! Posle 429 svi zahtevi kroz ovaj dekorator čekaju dok blokada ne prođe
//! (ne samo onaj koji je dobio 429), pa se zahtev ponovi. Ako servis traži
//! čekanje duže od `max_wait`, greška se odmah vraća pozivaocu, a novi zahtevi
//! do isteka blokade ne idu na mrežu.
//!
//! A used up quota (`QuotaExceeded`) is about one kind of request: only that one is held
//! back, and it is not repeated.

use super::delegate_ports;
use duckify_domain::CatalogError;
use std::collections::HashMap;
use std::future::Future;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;
use tokio::time::Instant;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RateLimitConfig {
    /// Koliko puta se zahtev ponavlja posle 429.
    pub max_retries: u32,
    /// Čekanje kad servis ne pošalje `Retry-After`.
    pub default_wait: Duration,
    /// Najduže čekanje koje ima smisla u UI-ju; preko toga greška ide gore.
    pub max_wait: Duration,
    /// Prosečan broj zahteva u sekundi (klijentski limit).
    pub rate_per_sec: f64,
    /// Koliko zahteva sme odjednom pre nego što limit počne da usporava.
    pub burst: f64,
}

impl Default for RateLimitConfig {
    fn default() -> Self {
        Self {
            max_retries: 3,
            default_wait: Duration::from_secs(1),
            max_wait: Duration::from_secs(30),
            rate_per_sec: 2.5,
            burst: 6.0,
        }
    }
}

pub struct RateLimited<T> {
    inner: T,
    config: RateLimitConfig,
    blocked_until: Mutex<Option<Instant>>,
    /// Operations whose quota is used up, and until when.
    used_up: Mutex<HashMap<&'static str, Instant>>,
    bucket: Mutex<Bucket>,
}

/// Kofa žetona: `tokens` se puni do `burst` brzinom `rate_per_sec`.
struct Bucket {
    tokens: f64,
    last: Instant,
}

impl<T> RateLimited<T> {
    pub fn new(inner: T) -> Self {
        Self::with_config(inner, RateLimitConfig::default())
    }

    pub fn with_config(inner: T, config: RateLimitConfig) -> Self {
        Self {
            inner,
            config,
            blocked_until: Mutex::new(None),
            used_up: Mutex::default(),
            bucket: Mutex::new(Bucket {
                tokens: config.burst,
                last: Instant::now(),
            }),
        }
    }

    pub fn inner(&self) -> &T {
        &self.inner
    }

    /// Another API key is in use: Spotify's blocks were about the previous one.
    pub fn lift_blocks(&self) {
        *self.blocked_until.lock().unwrap_or_else(|p| p.into_inner()) = None;
        self.quotas().clear();
    }

    fn quotas(&self) -> MutexGuard<'_, HashMap<&'static str, Instant>> {
        self.used_up.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Time until `name` has a quota again.
    fn quota_wait(&self, name: &str) -> Option<Duration> {
        let until = *self.quotas().get(name)?;
        let left = until.checked_duration_since(Instant::now())?;
        (!left.is_zero()).then_some(left)
    }

    /// Preostalo vreme blokade, ako postoji.
    fn remaining(&self) -> Option<Duration> {
        let now = Instant::now();
        let guard = self.blocked_until.lock().unwrap_or_else(|p| p.into_inner());
        guard.and_then(|until| until.checked_duration_since(now).filter(|d| !d.is_zero()))
    }

    /// Čeka slobodan žeton (klijentski limit) i uzima ga.
    async fn acquire(&self) {
        if self.config.rate_per_sec <= 0.0 {
            return;
        }
        loop {
            let wait = {
                let mut b = self.bucket.lock().unwrap_or_else(|p| p.into_inner());
                let now = Instant::now();
                let refill = now.duration_since(b.last).as_secs_f64() * self.config.rate_per_sec;
                b.tokens = (b.tokens + refill).min(self.config.burst);
                b.last = now;
                if b.tokens >= 1.0 {
                    b.tokens -= 1.0;
                    return;
                }
                Duration::from_secs_f64((1.0 - b.tokens) / self.config.rate_per_sec)
            };
            tokio::time::sleep(wait).await;
        }
    }

    fn block_for(&self, wait: Duration) {
        let until = Instant::now() + wait;
        let mut guard = self.blocked_until.lock().unwrap_or_else(|p| p.into_inner());
        match *guard {
            Some(cur) if cur >= until => {}
            _ => *guard = Some(until),
        }
    }

    async fn run<R, F, Fut>(
        &self,
        name: &'static str,
        _idempotent: bool,
        f: F,
    ) -> Result<R, CatalogError>
    where
        F: Fn() -> Fut,
        Fut: Future<Output = Result<R, CatalogError>>,
    {
        // 429 znači da zahtev nije obrađen, pa je ponavljanje bezbedno i za izmene.
        let mut retries = 0;
        let mut allowed = false;
        loop {
            if let Some(left) = self.quota_wait(name) {
                return Err(CatalogError::QuotaExceeded {
                    retry_after: Some(left),
                });
            }
            if let Some(left) = self.remaining() {
                if left > self.config.max_wait {
                    return Err(CatalogError::RateLimited {
                        retry_after: Some(left),
                    });
                }
                tokio::time::sleep(left).await;
                continue;
            }
            if !allowed {
                // Spotify may block everything while this one waits for its turn.
                self.acquire().await;
                allowed = true;
                continue;
            }
            allowed = false;
            match f().await {
                Err(CatalogError::RateLimited { retry_after }) => {
                    let wait = retry_after.unwrap_or(self.config.default_wait);
                    self.block_for(wait);
                    if retries >= self.config.max_retries || wait > self.config.max_wait {
                        return Err(CatalogError::RateLimited { retry_after });
                    }
                    tracing::warn!(?wait, "web api: 429, waiting");
                    retries += 1;
                }
                Err(CatalogError::QuotaExceeded { retry_after }) => {
                    tracing::warn!(name, ?retry_after, "web api: quota used up");
                    if let Some(wait) = retry_after {
                        self.quotas().insert(name, Instant::now() + wait);
                    }
                    return Err(CatalogError::QuotaExceeded { retry_after });
                }
                r => return r,
            }
        }
    }
}

delegate_ports!(RateLimited);
