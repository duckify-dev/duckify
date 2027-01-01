//! Updates of Duckify itself: finds a new release on GitHub, downloads it and puts it
//! in place of the running one.
//!
//! Only the release marked "latest" on GitHub counts, so a prerelease reaches nobody
//! until it is promoted. A package is installed only when its hash is in the release's
//! manifest and the manifest is signed with the key this build was made with
//! (`DUCKIFY_UPDATE_KEY`, see `scripts/update-key.sh`). Builds without a key, releases
//! without a signature and copies that cannot be replaced still hear about a new
//! version, and the user downloads it from its page.
//!
//! On Linux, the system asks for the password before a `.deb` is installed.
//!
//! Does NOT: restart the app or ask the user anything (the UI does).

#[cfg(target_os = "linux")]
mod deb;
mod install;
#[cfg(windows)]
mod registry;
mod release;
mod verify;

#[cfg(target_os = "linux")]
pub use deb::{install_as_root, FLAG as INSTALL_FLAG};
pub use install::appimage;

use release::Release;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tokio::runtime::Handle;
use tokio::task::AbortHandle;

/// The window and the sign-in go first.
const FIRST_CHECK: Duration = Duration::from_secs(5);
const CHECK_EVERY: Duration = Duration::from_secs(12 * 3600);
/// After a check that failed, for example without a network.
const RETRY_AFTER: Duration = Duration::from_secs(30 * 60);

// No `Debug`: the proxy holds a password.
pub struct UpdateConfig {
    /// Version of this build.
    pub current: &'static str,
    /// Public half of the signing key, in hex; `None` = nothing can be verified.
    pub key: Option<&'static str>,
    /// Address to use instead of GitHub, for trying updates out (`scripts/try-update.sh`).
    /// What it offers has to be signed all the same.
    pub source: Option<&'static str>,
    /// Holds the package while it is installed. Emptied at every start.
    pub dir: PathBuf,
    /// `None` = no proxy is set.
    pub proxy: Option<reqwest::Proxy>,
    /// Look for new versions without being asked.
    pub automatic: bool,
    /// Whether this version may be installed right after the start, without a question.
    pub at_start: AtStart,
    /// Called once the new version is in place, before `Status::Installed`. May block.
    pub installed: Box<dyn Fn() + Send + Sync>,
}

pub type AtStart = Box<dyn Fn(&str) -> bool + Send + Sync>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Available {
    pub version: String,
    /// Page of the release, to download it by hand.
    pub page: String,
    pub install: Install,
}

/// How a new version gets on this computer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Install {
    Automatic,
    /// By Duckify, once the system has asked the user for the password.
    WithPassword,
    /// The system cannot ask for the password or did not allow it.
    NotAllowed,
    ByHand,
}

impl Install {
    fn by_duckify(self) -> bool {
        matches!(self, Self::Automatic | Self::WithPassword)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Status {
    /// Not checked yet.
    #[default]
    Unknown,
    Checking,
    UpToDate,
    CheckFailed,
    Available(Available),
    /// 0..=100
    Downloading(Available, u8),
    /// Unpacked and checked next to the app, which is still untouched, or the system is
    /// asking for the password.
    Preparing(Available),
    /// The app is being replaced. Too late to cancel.
    Installing(Available),
    /// The new version is in place and the app has to restart.
    Installed,
    Failed(Available),
}

impl Status {
    fn busy(&self) -> bool {
        matches!(
            self,
            Self::Downloading(..) | Self::Preparing(_) | Self::Installing(_) | Self::Installed
        )
    }
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum UpdateError {
    #[error("network: {0}")]
    Network(#[from] reqwest::Error),
    #[error("the download is larger than expected")]
    TooLarge,
    #[error("unexpected answer: {0}")]
    Answer(String),
    #[error("the signature of the release is not valid")]
    Signature,
    #[error("the package is not the one that was signed")]
    Hash,
    #[error("cancelled")]
    Cancelled,
    /// The password was not given, or there was nobody to ask for it.
    #[error("not allowed by the system: {0}")]
    NotAllowed(String),
    #[error("{0}")]
    Install(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

type OnChange = Box<dyn Fn() + Send + Sync>;

struct Inner {
    config: UpdateConfig,
    automatic: AtomicBool,
    runtime: Handle,
    state: Mutex<State>,
    /// Held while the files of an update are written: a cancelled one may still be
    /// removing its own when the next one starts.
    files: Mutex<()>,
    on_change: Mutex<Option<OnChange>>,
}

#[derive(Default)]
struct State {
    status: Status,
    release: Option<Release>,
    task: Option<AbortHandle>,
    /// Of the update in progress. Aborting its task does not stop the work with files.
    cancelled: Arc<AtomicBool>,
}

#[derive(Clone)]
pub struct Updater(Arc<Inner>);

impl Updater {
    pub fn new(config: UpdateConfig, runtime: Handle) -> Self {
        // The package of the update that brought this version.
        let _ = std::fs::remove_dir_all(&config.dir);
        install::clean_up();
        Self(Arc::new(Inner {
            automatic: AtomicBool::new(config.automatic),
            config,
            runtime,
            state: Mutex::default(),
            files: Mutex::default(),
            on_change: Mutex::default(),
        }))
    }

    /// While `automatic`, checks soon and then again while the app runs. Only the first
    /// check may install what it finds; later the user is in the middle of something.
    pub fn check_regularly(&self) {
        let this = self.clone();
        self.0.runtime.spawn(async move {
            tokio::time::sleep(FIRST_CHECK).await;
            let mut first = true;
            loop {
                let ok = !this.automatic() || this.check_once(false).await;
                if std::mem::take(&mut first) {
                    this.install_at_start();
                }
                tokio::time::sleep(if ok { CHECK_EVERY } else { RETRY_AFTER }).await;
            }
        });
    }

    fn install_at_start(&self) {
        if let Status::Available(a) = self.status() {
            if self.automatic()
                && a.install == Install::Automatic
                && (self.0.config.at_start)(&a.version)
            {
                self.install();
            }
        }
    }

    /// Whether the system asks for the password before an update.
    pub fn asks_password(&self) -> bool {
        #[cfg(target_os = "linux")]
        return deb::program().is_some();
        #[cfg(not(target_os = "linux"))]
        false
    }

    pub fn automatic(&self) -> bool {
        self.0.automatic.load(Ordering::Relaxed)
    }

    pub fn set_automatic(&self, on: bool) {
        if self.0.automatic.swap(on, Ordering::Relaxed) != on && on {
            let this = self.clone();
            self.0.runtime.spawn(async move {
                this.check_once(false).await;
            });
        }
    }

    pub fn status(&self) -> Status {
        self.state().status.clone()
    }

    /// Called from the runtime whenever `status` changes.
    pub fn on_change(&self, f: impl Fn() + Send + Sync + 'static) {
        *lock(&self.0.on_change) = Some(Box::new(f));
    }

    /// Checks because the user asked, so a failure is shown too.
    pub fn check(&self) {
        let this = self.clone();
        self.0.runtime.spawn(async move {
            this.check_once(true).await;
        });
    }

    /// Downloads and installs the version that was found.
    pub fn install(&self) {
        {
            let mut state = self.state();
            let (Status::Available(a) | Status::Failed(a)) = &state.status else {
                return;
            };
            let Some(release) = state.release.clone().filter(|_| a.install.by_duckify()) else {
                return;
            };
            state.status = Status::Downloading(a.clone(), 0);
            let cancelled = Arc::new(AtomicBool::new(false));
            state.cancelled = cancelled.clone();
            // The lock is held, so the task cannot get ahead of `task`.
            let this = self.clone();
            let task = self
                .0
                .runtime
                .spawn(async move { this.run(release, cancelled).await });
            state.task = Some(task.abort_handle());
        }
        self.changed();
    }

    /// Stops the update, until the app starts being replaced.
    pub fn cancel(&self) {
        {
            let mut state = self.state();
            let (Status::Downloading(a, _) | Status::Preparing(a)) = &state.status else {
                return;
            };
            state.status = Status::Available(a.clone());
            state.cancelled.store(true, Ordering::Relaxed);
            if let Some(task) = state.task.take() {
                task.abort();
            }
        }
        self.changed();
    }

    /// `false` = the check failed.
    async fn check_once(&self, asked: bool) -> bool {
        {
            let mut state = self.state();
            if state.status.busy() {
                return true;
            }
            // A regular check goes unnoticed until it finds something.
            if asked {
                state.status = Status::Checking;
            }
        }
        self.changed();
        let found = self.find().await;
        let ok = found.is_ok();
        {
            let mut state = self.state();
            // The user may have started an update in the meantime.
            if state.status.busy() {
                return true;
            }
            match found {
                Ok(Some((release, available))) => {
                    tracing::info!(version = %available.version, install = ?available.install, "new version");
                    state.release = Some(release);
                    state.status = Status::Available(available);
                }
                Ok(None) => state.status = Status::UpToDate,
                Err(e) => {
                    tracing::warn!(error = %e, "update check failed");
                    if state.status == Status::Checking {
                        state.status = Status::CheckFailed;
                    }
                }
            }
        }
        self.changed();
        ok
    }

    async fn find(&self) -> Result<Option<(Release, Available)>, UpdateError> {
        let release = release::latest(&self.client()?, self.0.config.source).await?;
        if !release.newer_than(self.0.config.current)? {
            return Ok(None);
        }
        if release.still_without_package() {
            tracing::info!(version = %release.version, "no package for this computer yet");
            return Ok(None);
        }
        let install = if self.0.config.key.is_none() || !release.installable() {
            Install::ByHand
        } else {
            way()
        };
        let available = Available {
            version: release.version.to_string(),
            page: release.page(),
            install,
        };
        Ok(Some((release, available)))
    }

    async fn run(&self, release: Release, cancelled: Arc<AtomicBool>) {
        let result = self.download_and_install(&release, &cancelled).await;
        {
            let mut state = self.state();
            // Another update may be in progress by now.
            if cancelled.load(Ordering::Relaxed) {
                return;
            }
            let (Status::Downloading(a, _) | Status::Preparing(a) | Status::Installing(a)) =
                &state.status
            else {
                return;
            };
            state.status = match result {
                Ok(()) => Status::Installed,
                // The user closed the system's question.
                Err(UpdateError::Cancelled) => Status::Available(a.clone()),
                Err(UpdateError::NotAllowed(e)) => {
                    tracing::warn!(error = %e, "the system did not allow the update");
                    Status::Available(Available {
                        install: Install::NotAllowed,
                        ..a.clone()
                    })
                }
                Err(e) => {
                    tracing::error!(error = %e, version = %release.version, "update failed");
                    Status::Failed(a.clone())
                }
            };
        }
        self.changed();
    }

    async fn download_and_install(
        &self,
        release: &Release,
        cancelled: &Arc<AtomicBool>,
    ) -> Result<(), UpdateError> {
        let client = self.client()?;
        let key = self.0.config.key.ok_or(UpdateError::Signature)?;
        let manifest = release.manifest(&client).await?;
        let signature = release.signature(&client).await?;
        let hash = verify::signed_hash(key, &manifest, &signature, &release.package_name())?;
        let package = release
            .package(&client, |percent| self.progress(percent))
            .await?;
        if !verify::matches(&package, &hash) {
            return Err(UpdateError::Hash);
        }
        {
            let mut state = self.state();
            let Status::Downloading(a, _) = &state.status else {
                return Ok(());
            };
            state.status = Status::Preparing(a.clone());
        }
        self.changed();
        #[cfg(target_os = "linux")]
        if self.asks_password() {
            let (this, cancelled) = (self.clone(), cancelled.clone());
            let tag = release.tag().to_owned();
            return tokio::task::spawn_blocking(move || {
                let _files = lock(&this.0.files);
                let permit = Permit {
                    updater: &this,
                    cancelled: &cancelled,
                };
                permit.go_on()?;
                let parcel = deb::Parcel {
                    tag: &tag,
                    manifest: &manifest,
                    signature: &signature,
                    package: &package,
                };
                deb::install(&parcel, &permit)?;
                (this.0.config.installed)();
                Ok(())
            })
            .await
            .map_err(|e| UpdateError::Install(e.to_string()))?;
        }
        let (dir, name) = (self.0.config.dir.clone(), release.package_name());
        let version = release.version.to_string();
        let (this, cancelled) = (self.clone(), cancelled.clone());
        tokio::task::spawn_blocking(move || {
            let _files = lock(&this.0.files);
            let permit = Permit {
                updater: &this,
                cancelled: &cancelled,
            };
            permit.go_on()?;
            std::fs::create_dir_all(&dir)?;
            let file = dir.join(name);
            let installed = std::fs::write(&file, package)
                .map_err(UpdateError::from)
                .and_then(|()| install::install(&file, &dir, &version, &permit));
            let _ = std::fs::remove_file(&file);
            installed?;
            (this.0.config.installed)();
            Ok(())
        })
        .await
        .map_err(|e| UpdateError::Install(e.to_string()))?
    }

    fn progress(&self, percent: u8) {
        {
            let mut state = self.state();
            match &mut state.status {
                Status::Downloading(_, p) if *p != percent => *p = percent,
                _ => return,
            }
        }
        self.changed();
    }

    fn client(&self) -> Result<reqwest::Client, UpdateError> {
        let mut client = reqwest::Client::builder();
        if let Some(proxy) = self.0.config.proxy.clone() {
            client = client.proxy(proxy);
        }
        Ok(client
            .https_only(self.0.config.source.is_none())
            .user_agent(concat!("Duckify/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(15))
            .read_timeout(Duration::from_secs(30))
            .build()?)
    }

    fn state(&self) -> MutexGuard<'_, State> {
        lock(&self.0.state)
    }

    fn changed(&self) {
        if let Some(f) = lock(&self.0.on_change).as_ref() {
            f();
        }
    }
}

/// How this copy of the app can be replaced.
fn way() -> Install {
    #[cfg(target_os = "linux")]
    if deb::program().is_some() {
        return if deb::can_ask() {
            Install::WithPassword
        } else {
            Install::NotAllowed
        };
    }
    if install::possible() {
        Install::Automatic
    } else {
        Install::ByHand
    }
}

/// The program to start again after an update, where it is not simply the running one.
pub fn restart_path() -> Option<PathBuf> {
    #[cfg(target_os = "linux")]
    if let Some(program) = deb::program() {
        return Some(program);
    }
    appimage()
}

/// Asked by the installation between its steps.
pub(crate) struct Permit<'a> {
    updater: &'a Updater,
    cancelled: &'a AtomicBool,
}

impl Permit<'_> {
    /// An error once the user has cancelled.
    pub fn go_on(&self) -> Result<(), UpdateError> {
        if self.cancelled.load(Ordering::Relaxed) {
            return Err(UpdateError::Cancelled);
        }
        Ok(())
    }

    /// Asked right before the app is replaced; from here on it cannot be cancelled.
    pub fn replace(&self) -> Result<(), UpdateError> {
        {
            let mut state = self.updater.state();
            // Under the lock, so `cancel` comes either before this or too late.
            self.go_on()?;
            if let Status::Preparing(a) = &state.status {
                state.status = Status::Installing(a.clone());
            }
        }
        self.updater.changed();
        Ok(())
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn updater(status: Status) -> Updater {
        let dir = tempfile::tempdir().unwrap();
        let config = UpdateConfig {
            current: "1.0.0",
            key: Some("00"),
            source: None,
            dir: dir.path().join("update"),
            // Nothing in these tests may reach the network.
            proxy: Some(reqwest::Proxy::all("http://127.0.0.1:9").unwrap()),
            automatic: true,
            at_start: Box::new(|version| version == "1.1.0"),
            installed: Box::new(|| ()),
        };
        let u = Updater::new(config, Handle::current());
        u.state().status = status;
        u
    }

    pub(crate) fn available(install: Install) -> Available {
        Available {
            version: "1.1.0".into(),
            page: "https://example.com".into(),
            install,
        }
    }

    #[tokio::test]
    async fn failed_check_is_shown_only_when_the_user_asked() {
        let found = Status::Available(available(Install::Automatic));
        let u = updater(found.clone());
        assert!(!u.check_once(false).await);
        assert_eq!(u.status(), found, "keeps what an earlier check found");
        assert!(!u.check_once(true).await);
        assert_eq!(u.status(), Status::CheckFailed);
    }

    #[tokio::test]
    async fn check_does_not_disturb_an_update_in_progress() {
        let busy = Status::Downloading(available(Install::Automatic), 40);
        let u = updater(busy.clone());
        assert!(u.check_once(true).await);
        assert_eq!(u.status(), busy);
        u.progress(41);
        assert_eq!(
            u.status(),
            Status::Downloading(available(Install::Automatic), 41)
        );
        u.cancel();
        assert_eq!(u.status(), Status::Available(available(Install::Automatic)));
        u.progress(42);
        assert_eq!(u.status(), Status::Available(available(Install::Automatic)));
    }

    #[tokio::test]
    async fn only_an_automatic_update_is_installed() {
        let u = updater(Status::Available(available(Install::ByHand)));
        u.state().release = Some(Release::for_test("v1.1.0", &[]));
        u.install();
        assert_eq!(u.status(), Status::Available(available(Install::ByHand)));
    }

    #[tokio::test]
    async fn installs_at_start_only_when_allowed() {
        let start = |version: &str, automatic| {
            let found = Available {
                version: version.into(),
                ..available(Install::Automatic)
            };
            let u = updater(Status::Available(found));
            u.state().release = Some(Release::for_test("v1.1.0", &[]));
            u.set_automatic(automatic);
            u.install_at_start();
            matches!(u.status(), Status::Downloading(..))
        };
        assert!(start("1.1.0", true));
        assert!(!start("1.1.0", false), "turned off in Settings");
        assert!(!start("1.2.0", true), "refused by `at_start`");
    }

    #[tokio::test]
    async fn nobody_is_asked_for_a_password_at_start() {
        let u = updater(Status::Available(available(Install::WithPassword)));
        u.state().release = Some(Release::for_test("v1.1.0", &[]));
        u.install_at_start();
        assert_eq!(
            u.status(),
            Status::Available(available(Install::WithPassword))
        );
        u.install();
        assert!(matches!(u.status(), Status::Downloading(..)));
    }

    #[tokio::test]
    async fn cancelled_until_the_app_is_replaced() {
        let u = updater(Status::Preparing(available(Install::Automatic)));
        let cancelled = u.state().cancelled.clone();
        let permit = Permit {
            updater: &u,
            cancelled: &cancelled,
        };
        assert!(permit.go_on().is_ok());
        u.cancel();
        assert_eq!(u.status(), Status::Available(available(Install::Automatic)));
        assert!(permit.go_on().is_err());

        // The next update is not touched by what is left of the cancelled one.
        u.state().status = Status::Preparing(available(Install::Automatic));
        u.state().cancelled = Arc::default();
        assert!(permit.replace().is_err());
        assert_eq!(u.status(), Status::Preparing(available(Install::Automatic)));
    }

    #[tokio::test]
    async fn replacing_the_app_is_not_cancelled() {
        let u = updater(Status::Preparing(available(Install::Automatic)));
        let cancelled = u.state().cancelled.clone();
        let permit = Permit {
            updater: &u,
            cancelled: &cancelled,
        };
        permit.replace().unwrap();
        u.cancel();
        assert_eq!(
            u.status(),
            Status::Installing(available(Install::Automatic))
        );
        assert!(permit.go_on().is_ok());
    }
}
