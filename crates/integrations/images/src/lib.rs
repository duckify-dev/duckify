//! Omoti: preuzima slike sa Spotify CDN-a i čuva ih na disku.
//!
//! [`CoverStore::local`] odmah vraća putanju ako je slika već na disku; ako nije,
//! pokreće preuzimanje u pozadini i vraća `None` (UI do tada crta gradijent).
//! Kad preuzimanje završi, šalje signal na kanal iz [`CoverStore::new`], pa UI
//! ponovo iscrta prozor.
//!
//! Cleanup: at startup files unused for [`MAX_IDLE`] are deleted, and if the folder
//! is still over [`MAX_BYTES`] the least recently used go first. A file counts as
//! used when it is shown (its mtime is refreshed once per session).
//!
//! A file that is not a picture (empty after a power cut, for example) counts as
//! missing: it is downloaded again and replaced.
//!
//! NE radi: ne menja veličinu slika (Spotify već nudi 64/300/640 px, bira se
//! najmanja dovoljna).

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};
use tokio::io::AsyncWriteExt;
use tokio::runtime::Handle;
use tokio::sync::{mpsc, Semaphore};

/// Najviše istovremenih preuzimanja (lista od 500 pesama ne sme da zatrpa mrežu).
const MAX_PARALLEL: usize = 6;
/// Covers not shown for this long are deleted at startup.
pub const MAX_IDLE: Duration = Duration::from_secs(45 * 24 * 3600);
/// Upper bound for the cover folder; the least recently used go first.
pub const MAX_BYTES: u64 = 400 * 1024 * 1024;
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(30);
/// Omot koji nije preuzet (npr. bez mreže) traži se ponovo tek posle ovoliko.
const RETRY_AFTER: Duration = Duration::from_secs(60);
/// Enough bytes to recognize any picture format.
const SIGNATURE: u64 = 32;

pub struct CoverStore {
    dir: PathBuf,
    client: reqwest::Client,
    rt: Handle,
    limit: Arc<Semaphore>,
    /// URL → putanja za slike za koje znamo da su na disku.
    known: Mutex<HashMap<String, PathBuf>>,
    /// URL-ovi koji se preuzimaju (`None`) ili kad su poslednji put propali.
    started: Mutex<HashMap<String, Option<Instant>>>,
    ready: mpsc::UnboundedSender<()>,
}

impl CoverStore {
    /// `dir` je folder keša; `rt` je tokio runtime u kome idu preuzimanja.
    /// Kanal dobija `()` posle svake preuzete slike.
    /// `proxy`: `None` = the system's, if it has one.
    pub fn new(
        dir: impl Into<PathBuf>,
        rt: Handle,
        proxy: Option<reqwest::Proxy>,
    ) -> (Arc<Self>, mpsc::UnboundedReceiver<()>) {
        let (ready, rx) = mpsc::unbounded_channel();
        let dir = dir.into();
        let prune_dir = dir.clone();
        rt.spawn_blocking(move || {
            let removed = prune(&prune_dir, MAX_IDLE, MAX_BYTES, SystemTime::now());
            if removed > 0 {
                tracing::info!(removed, "old covers removed");
            }
        });
        let mut client = reqwest::Client::builder();
        if let Some(proxy) = proxy {
            client = client.proxy(proxy);
        }
        let store = Arc::new(Self {
            dir,
            client: client.build().unwrap_or_default(),
            rt,
            limit: Arc::new(Semaphore::new(MAX_PARALLEL)),
            known: Mutex::default(),
            started: Mutex::default(),
            ready,
        });
        (store, rx)
    }

    /// Putanja slike na disku, ili `None` dok se ne preuzme.
    pub fn local(self: &Arc<Self>, url: &str) -> Option<PathBuf> {
        if let Some(p) = self.known.lock().ok()?.get(url) {
            return Some(p.clone());
        }
        match self.started.lock().ok()?.get(url) {
            Some(None) => return None,
            Some(Some(failed)) if failed.elapsed() < RETRY_AFTER => return None,
            _ => {}
        }
        let path = self.dir.join(file_name(url)?);
        if is_picture(&path) {
            self.known
                .lock()
                .ok()?
                .insert(url.to_string(), path.clone());
            // Mark as used (once per session) so cleanup keeps it.
            let p = path.clone();
            self.rt.spawn_blocking(move || touch(&p));
            return Some(path);
        }
        self.started.lock().ok()?.insert(url.to_string(), None);
        let (this, url) = (self.clone(), url.to_string());
        self.rt.spawn(async move {
            let Ok(_permit) = this.limit.clone().acquire_owned().await else {
                return;
            };
            match this.download(&url, &path).await {
                Ok(()) => {
                    if let Ok(mut k) = this.known.lock() {
                        k.insert(url, path);
                    }
                    let _ = this.ready.send(());
                }
                Err(e) => {
                    tracing::debug!(%url, error = %e, "cover not downloaded");
                    if let Ok(mut s) = this.started.lock() {
                        s.insert(url, Some(Instant::now()));
                    }
                }
            }
        });
        None
    }

    /// Folder with the cover files.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Deletes every cover; they are downloaded again when shown.
    pub fn clear(&self) -> std::io::Result<()> {
        if let Ok(mut k) = self.known.lock() {
            k.clear();
        }
        if let Ok(mut s) = self.started.lock() {
            s.clear();
        }
        match std::fs::remove_dir_all(&self.dir) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }

    async fn download(&self, url: &str, path: &Path) -> Result<(), String> {
        tracing::debug!(target: "api", "GET {url}");
        let bytes = self
            .client
            .get(url)
            // Veza koja stane inače bi zauvek držala jedno od `MAX_PARALLEL` mesta.
            .timeout(DOWNLOAD_TIMEOUT)
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(|e| e.to_string())?
            .bytes()
            .await
            .map_err(|e| e.to_string())?;
        if image::guess_format(&bytes).is_err() {
            return Err(format!("not a picture ({} bytes)", bytes.len()));
        }
        tokio::fs::create_dir_all(&self.dir)
            .await
            .map_err(|e| e.to_string())?;
        // Prvo privremeni fajl, pa preimenovanje: UI nikad ne vidi pola slike.
        let tmp = path.with_extension("part");
        write_synced(&tmp, &bytes)
            .await
            .map_err(|e| e.to_string())?;
        tokio::fs::rename(&tmp, path)
            .await
            .map_err(|e| e.to_string())
    }
}

/// Returns once the bytes are on the disk itself. Without that, a power cut soon after
/// the rename can leave an empty file under the final name.
async fn write_synced(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut file = tokio::fs::File::create(path).await?;
    file.write_all(bytes).await?;
    file.sync_all().await
}

/// Whether the file starts like a picture. Reads only the first bytes, because it is
/// called while drawing.
fn is_picture(path: &Path) -> bool {
    let mut start = Vec::new();
    std::fs::File::open(path)
        .and_then(|f| f.take(SIGNATURE).read_to_end(&mut start))
        .is_ok()
        && image::guess_format(&start).is_ok()
}

fn touch(path: &Path) {
    if let Ok(f) = std::fs::File::options().write(true).open(path) {
        let _ = f.set_modified(SystemTime::now());
    }
}

/// Deletes leftovers (`.part`), files idle longer than `max_idle`, then the least
/// recently used until the folder fits in `max_bytes`. Returns how many were removed.
pub fn prune(dir: &Path, max_idle: Duration, max_bytes: u64, now: SystemTime) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut files: Vec<(PathBuf, SystemTime, u64)> = Vec::new();
    let mut removed = 0;
    for e in entries.flatten() {
        let path = e.path();
        let Ok(meta) = e.metadata() else { continue };
        if !meta.is_file() {
            continue;
        }
        let mtime = meta.modified().unwrap_or(now);
        let idle = now.duration_since(mtime).unwrap_or_default();
        let partial = path.extension().is_some_and(|x| x == "part");
        if partial || idle > max_idle {
            if std::fs::remove_file(&path).is_ok() {
                removed += 1;
            }
            continue;
        }
        files.push((path, mtime, meta.len()));
    }
    let mut total: u64 = files.iter().map(|f| f.2).sum();
    files.sort_by_key(|f| f.1);
    for (path, _, len) in files {
        if total <= max_bytes {
            break;
        }
        if std::fs::remove_file(&path).is_ok() {
            total -= len;
            removed += 1;
        }
    }
    removed
}

/// File name for a URL. Most of Spotify's pictures are `https://i.scdn.co/image/<ID>`,
/// where the ID names the file. Others end with something they share: every mix cover
/// (`https://pickasso.spotifycdn.com/image/.../en`) ends with the language. Those are
/// named by a hash of the whole URL.
fn file_name(url: &str) -> Option<String> {
    let path = url.split(['?', '#']).next()?;
    let (_, path) = path.split_once("://")?.1.split_once('/')?;
    let safe = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    match path.strip_prefix("image/") {
        Some(id) if !id.is_empty() && id.chars().all(safe) => Some(format!("{id}.jpg")),
        _ if path.is_empty() => None,
        _ => Some(format!("url-{:016x}.jpg", fnv1a(url))),
    }
}

/// FNV-1a: unlike the hash of the standard library, always the same for the same text.
fn fnv1a(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// The start of a JPEG file.
    const JPEG: &[u8] = b"\xff\xd8\xff\xe0\x00\x10JFIF\x00\x01";

    /// Keeps the requests to the test's own server off the proxy of the system.
    fn no_proxy() -> reqwest::Proxy {
        reqwest::Proxy::custom(|_| None::<reqwest::Url>)
    }

    #[test]
    fn file_name_from_spotify_url() {
        assert_eq!(
            file_name("https://i.scdn.co/image/ab67616d00001e02ff9ca10b55ce82ae553c8228")
                .as_deref(),
            Some("ab67616d00001e02ff9ca10b55ce82ae553c8228.jpg")
        );
        assert_eq!(file_name("https://x/"), None);
        assert_eq!(file_name("x"), None);
    }

    #[test]
    fn covers_that_end_the_same_get_different_files() {
        let mix = |id: &str| {
            file_name(&format!(
                "https://pickasso.spotifycdn.com/image/ab67c0de0000deef/dt/v1/img/daily/1/{id}/en"
            ))
            .unwrap()
        };
        assert_ne!(mix("ab67"), mix("ab68"));
        assert_eq!(mix("ab67"), mix("ab67"));
        // Nothing of the URL gets into the name, so it can't lead out of the folder.
        for url in ["https://x/image/..", "https://x/a/../b", "https://x/a b"] {
            let name = file_name(url).unwrap();
            assert!(
                name.starts_with("url-") && !name.contains(['/', ' ']),
                "{name}"
            );
        }
    }

    #[tokio::test]
    async fn cached_file_is_returned_without_download() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("abc123.jpg"), JPEG).unwrap();
        let (store, _rx) = CoverStore::new(dir.path(), Handle::current(), None);
        let p = store.local("https://i.scdn.co/image/abc123");
        assert_eq!(p, Some(dir.path().join("abc123.jpg")));
    }

    /// Serves `body` to every request and returns the address of a cover there.
    fn serve(body: &'static [u8]) -> String {
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = server.local_addr().unwrap();
        std::thread::spawn(move || {
            for stream in server.incoming() {
                let mut stream = stream.unwrap();
                let _ = stream.read(&mut [0; 4096]);
                let head = format!(
                    "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(&[head.as_bytes(), body].concat());
            }
        });
        format!("http://{address}/image/abc123")
    }

    #[tokio::test]
    async fn damaged_file_is_downloaded_again() {
        for damaged in [&b""[..], &[0; 5000], b"<html></html>"] {
            let dir = tempfile::tempdir().unwrap();
            let file = dir.path().join("abc123.jpg");
            std::fs::write(&file, damaged).unwrap();
            let (store, mut ready) =
                CoverStore::new(dir.path(), Handle::current(), Some(no_proxy()));
            let url = serve(JPEG);
            assert_eq!(store.local(&url), None);
            let arrived = tokio::time::timeout(Duration::from_secs(10), ready.recv()).await;
            assert_eq!(arrived, Ok(Some(())));
            assert_eq!(store.local(&url), Some(file.clone()));
            assert_eq!(std::fs::read(&file).unwrap(), JPEG);
        }
    }

    #[tokio::test]
    async fn answer_that_is_not_a_picture_is_not_kept() {
        for answer in [&b""[..], b"<html></html>"] {
            let dir = tempfile::tempdir().unwrap();
            let (store, _ready) = CoverStore::new(dir.path(), Handle::current(), Some(no_proxy()));
            let url = serve(answer);
            assert_eq!(store.local(&url), None);
            while store.started.lock().unwrap().get(&url) == Some(&None) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert_eq!(store.local(&url), None);
            assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
        }
    }

    #[tokio::test]
    async fn failed_cover_is_tried_again_only_after_a_while() {
        let dir = tempfile::tempdir().unwrap();
        let (store, _rx) = CoverStore::new(dir.path(), Handle::current(), None);
        let url = "http://127.0.0.1:1/abc";
        let state = || store.started.lock().unwrap().get(url).copied();
        assert_eq!(store.local(url), None);
        while state() == Some(None) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let failed = state().flatten().expect("neuspeh je zapamćen");
        store.local(url);
        assert_eq!(state(), Some(Some(failed)), "prerano ponovljeno");

        let Some(long_ago) = failed.checked_sub(RETRY_AFTER) else {
            return;
        };
        store
            .started
            .lock()
            .unwrap()
            .insert(url.into(), Some(long_ago));
        store.local(url);
        assert_eq!(state(), Some(None), "nije ponovljeno");
    }

    #[test]
    fn prune_removes_idle_partial_and_oldest_over_limit() {
        let dir = tempfile::tempdir().unwrap();
        let now = SystemTime::now();
        let day = Duration::from_secs(24 * 3600);
        let file = |name: &str, age_days: u32, len: usize| {
            let p = dir.path().join(name);
            std::fs::write(&p, vec![0u8; len]).unwrap();
            let f = std::fs::File::options().write(true).open(&p).unwrap();
            f.set_modified(now - day * age_days).unwrap();
        };
        file("idle.jpg", 100, 10);
        file("half.part", 0, 10);
        file("old.jpg", 10, 10);
        file("mid.jpg", 5, 10);
        file("new.jpg", 1, 10);
        let removed = prune(dir.path(), day * 45, 20, now);
        assert_eq!(removed, 3);
        let mut left: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        left.sort();
        assert_eq!(left, ["mid.jpg", "new.jpg"]);
    }
}
