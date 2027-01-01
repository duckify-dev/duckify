//! Ekrani (MVVM): view modeli + prikaz, nad Zed-ovim GPUI-jem.
//!
//! - `vm`: čiste projekcije `AppState` → podaci za crtanje (testiraju se bez prozora).
//! - `ShellVm`: GPUI Entity sa jednim most taskom koji sluša `watch::Receiver<AppState>`.
//! - `ui`: prikazi koji samo crtaju i zovu `AppHandle` / `ShellVm`.
//!
//! Javni ulaz je [`run`]. Jedan deljeni UI sa platformskim razlikama iz `duckify-theme`
//! (macOS semafor i prozirna traka; Windows naslovna traka sa dugmadima desno,
//! Segoe UI, Ctrl prečice).
//!
//! NE radi: ne sastavlja aplikaciju, ne bira adaptere i ne pokreće tokio runtime
//! (to radi `bin/duckify`). Ne menja stanje mimo `AppHandle`.

#[cfg(any(target_os = "macos", test))]
mod app_menu;
mod appearance;
mod background;
mod cover_colors;
#[cfg(target_os = "macos")]
mod glass;
mod last_page;
mod playlist_cover;
mod shell_vm;
#[cfg_attr(target_os = "linux", path = "tray_linux.rs")]
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
mod tray;
mod ui;
pub mod vm;

pub use shell_vm::{ShellVm, SEEK_STEP};
pub use ui::shell::{bind_keys, Shell};

use duckify_app::AppHandle;
pub use duckify_components::Covers;
use duckify_components::IconAssets;
use duckify_theme::{AccentPalette, AppearanceMode, Metrics, Platform, PlatformChrome, Theme};
use gpui::{
    point, px, size, App, AppContext, BorrowAppContext, Bounds, TaskExt, TitlebarOptions,
    WindowBackgroundAppearance, WindowBounds, WindowOptions,
};
use raw_window_handle::RawWindowHandle;
use tokio::sync::mpsc;

/// Ono što UI dobija od sastavljača aplikacije (`bin/duckify`).
#[derive(Default)]
pub struct Hooks {
    /// Light, dark or as the system; restored from config at startup.
    pub appearance: AppearanceMode,
    /// Saves that choice to config.
    pub save_appearance: Option<std::sync::Arc<dyn Fn(AppearanceMode) + Send + Sync>>,
    /// Accent palette restored from config at startup.
    pub accent_palette: AccentPalette,
    /// Saves an accent palette choice to config.
    pub save_accent_palette: Option<std::sync::Arc<dyn Fn(AccentPalette) + Send + Sync>>,
    /// Order of the sections on Home, restored from config at startup.
    pub home_layout: vm::HomeLayout,
    /// Saves it to config.
    pub save_home_layout: Option<SaveHomeLayout>,
    /// "Now playing" over the queue is one row; restored from config at startup.
    pub now_playing_small: bool,
    /// Saves it to config.
    pub save_now_playing_small: Option<std::sync::Arc<dyn Fn(bool) + Send + Sync>>,
    /// The player bar is glass; `None` = never chosen. Restored from config at startup.
    pub liquid_glass: Option<bool>,
    /// Saves it to config.
    pub save_liquid_glass: Option<std::sync::Arc<dyn Fn(bool) + Send + Sync>>,
    /// Izvor omota i kanal koji javlja da je nova slika stigla (prozor se tada
    /// ponovo iscrta). Bez njega se crtaju samo gradijenti.
    pub covers: Option<(Covers, mpsc::UnboundedReceiver<()>)>,
    /// Pamti izabrani jezik (npr. u `config.toml`).
    pub save_language: Option<std::sync::Arc<dyn Fn(duckify_i18n::Lang) + Send + Sync>>,
    /// Folder sa kešom (prikazuje se u podešavanjima).
    pub cache_dir: Option<std::path::PathBuf>,
    /// Deletes cached covers and songs; gives the error if it fails. Called off the UI
    /// thread: the player may have to stop first.
    pub clear_cache: Option<std::sync::Arc<dyn Fn() -> Result<(), String> + Send + Sync>>,
    /// Gives freed memory back to the system, where that has to be asked for (Linux).
    pub give_back_memory: Option<fn()>,
    /// Equalizer in Settings (absent = no audio output to shape).
    pub equalizer: Option<std::sync::Arc<dyn EqualizerHook>>,
    /// Crossfade in Settings (absent = the player in use cannot do it).
    pub crossfade: Option<std::sync::Arc<dyn CrossfadeHook>>,
    /// Choice of the player and its setup (absent = no choice on this computer).
    pub engine: Option<std::sync::Arc<dyn EngineHook>>,
    /// New versions of Duckify (absent = this copy does not look for them).
    pub updates: Option<std::sync::Arc<dyn UpdateHook>>,
    /// Starting with the system (absent = this copy cannot do it).
    pub autostart: Option<std::sync::Arc<dyn AutostartHook>>,
    /// The file that starts this copy again, if it is not the running program.
    pub restart_path: Option<std::path::PathBuf>,
    /// Recording on ListenBrainz (absent = this copy cannot do it).
    pub listenbrainz: Option<std::sync::Arc<dyn ListenBrainzHook>>,
    /// The system's window for sharing a link (absent = this system has none).
    pub share: Option<ShareWindow>,
    /// Duckify was started with [`BACKGROUND_ARG`] and opens no window by itself. Called
    /// when the user opens the first one: from then on a sign-in may open the browser.
    pub background: Option<std::sync::Arc<dyn Fn() + Send + Sync>>,
    /// Tells the user that no window can be opened, and returns once they know. Duckify
    /// then ends if nothing else is open (absent = it goes on, and only the log has it).
    pub no_window: Option<ShowTrouble>,
    /// The state behind `engine`, `updates` or `listenbrainz` changed; the window is then redrawn.
    pub hooks_changed: Option<mpsc::UnboundedReceiver<()>>,
    /// Network proxy in Settings (absent = nothing here uses the network).
    pub proxy: Option<std::sync::Arc<dyn ProxyHook>>,
    /// Looks up lyrics (LRCLIB) on the app's runtime; the answer comes on the receiver.
    pub lyrics: Option<LyricsLookup>,
    /// Where library folders are kept (`library.json`); without it they last one run.
    pub library_layout: Option<std::path::PathBuf>,
    /// Local output device picker (headphones, speakers...).
    pub outputs: Option<std::sync::Arc<dyn duckify_domain::ports::OutputSelector>>,
    /// Dobavlja Windows HWND kada GPUI kreira glavni prozor (za Windows media controls).
    #[cfg(target_os = "windows")]
    pub window_handle_ready: Option<std::sync::Arc<dyn Fn(usize) + Send + Sync>>,
    /// Signali iz dodatnih pokretanja (Windows, Linux) da prikaže postojeći prozor.
    #[cfg(any(target_os = "linux", target_os = "windows"))]
    pub activation_requests: Option<mpsc::UnboundedReceiver<()>>,
}

impl gpui::Global for Hooks {}

/// Shows a message that is not in a window of Duckify.
pub type ShowTrouble = std::sync::Arc<dyn Fn(&str) + Send + Sync>;

pub type SaveHomeLayout = std::sync::Arc<dyn Fn(&vm::HomeLayout) + Send + Sync>;

/// Something the app was given at the start; nothing when it has no hooks (as in tests).
pub(crate) fn hook<T>(cx: &App, get: impl FnOnce(&Hooks) -> Option<T>) -> Option<T> {
    cx.try_global::<Hooks>().and_then(get)
}

/// Opens the system's share window over the given one, at a point in it (logical pixels
/// from the top left). Called with nothing of GPUI borrowed; gives the error if it fails.
pub type ShareWindow = std::sync::Arc<
    dyn Fn(RawWindowHandle, (f32, f32), &vm::ShareLink) -> Result<(), String> + Send + Sync,
>;

/// The equalizer as Settings sees it; changes apply at once and are remembered.
pub trait EqualizerHook: Send + Sync {
    /// Centre frequency of each band (Hz).
    fn bands(&self) -> Vec<f32>;
    /// Largest boost or cut (dB).
    fn max_db(&self) -> f32;
    fn enabled(&self) -> bool;
    fn set_enabled(&self, on: bool);
    fn gains(&self) -> Vec<f32>;
    fn set_gain(&self, band: usize, db: f32);
    fn profiles(&self) -> vm::EqProfiles;
    /// Picks one of the user's profiles, or none; written by the next `save`.
    fn select_profile(&self, name: Option<String>);
    /// Saves the user's profiles at once. After an error nothing has changed.
    fn set_profiles(&self, profiles: vm::EqProfiles) -> Result<(), String>;
    /// Writes the settings to disk (after a drag ends, not on every step).
    fn save(&self);
}

/// Overlap between tracks as Settings sees it; changes apply from the next
/// transition and are remembered.
pub trait CrossfadeHook: Send + Sync {
    fn enabled(&self) -> bool;
    fn set_enabled(&self, on: bool);
    /// Fits every transition to the two songs; the duration is then not asked for.
    fn smart(&self) -> bool;
    fn set_smart(&self, on: bool);
    /// Chosen duration in whole seconds, also while crossfade is off.
    fn seconds(&self) -> u32;
    fn set_seconds(&self, seconds: u32);
    /// Longest duration offered; the shortest is one second.
    fn max_seconds(&self) -> u32;
}

/// Spotify's own player (Soloist) as an alternative to the built-in one.
pub trait EngineHook: Send + Sync {
    /// The saved choice; used from the next start.
    fn selected(&self) -> bool;
    fn select(&self, soloist: bool);
    /// A new user is still to be asked which player to use; `select` answers it.
    fn undecided(&self) -> bool;
    /// How Soloist evens out the loudness of songs; the built-in player does not.
    fn normalization(&self) -> duckify_domain::Normalization;
    /// Saves it; a Soloist that runs takes it over at once.
    fn set_normalization(&self, normalization: duckify_domain::Normalization);
    /// Name of this computer in Spotify Connect when Soloist plays.
    fn connect_name(&self) -> String;
    /// The name used until the user chooses one.
    fn default_connect_name(&self) -> String;
    /// Saves it, an empty one as the default; a Soloist that runs takes it over at once.
    fn set_connect_name(&self, name: &str);
    /// State of Soloist in this run; `None` = this run uses the built-in player.
    fn status(&self) -> Option<EngineStatus>;
    /// Whether the equalizer and the output picker work with Soloist here.
    fn captures_audio(&self) -> bool;
    /// Soloist was given a key, now or in an earlier run.
    fn key_saved(&self) -> bool;
    /// `false` = this is not an API key.
    fn set_key(&self, key: &str) -> bool;
    fn retry(&self);
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EngineStatus {
    NeedsKey,
    Downloading,
    Starting,
    /// Paired before, but not logged in at the moment.
    Connecting,
    /// Has to be picked once in a Spotify app, under this name.
    Pairing(String),
    Ready,
    Failed(String),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ProxyKind {
    #[default]
    Http,
    Socks5,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProxySettings {
    /// `false` keeps the rest for when it is turned on again.
    pub enabled: bool,
    pub kind: ProxyKind,
    pub host: String,
    pub port: u16,
    /// Empty = the proxy asks for no login.
    pub user: String,
}

/// What is wrong with proxy settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProxyProblem {
    Address,
    Login,
    NotRead(String),
    NotSaved(String),
}

/// The network proxy as Settings sees it. Saved changes are used from the next start.
pub trait ProxyHook: Send + Sync {
    fn saved(&self) -> ProxySettings;
    /// The saved settings cannot be used, so nothing connects until they are fixed.
    fn problem(&self) -> Option<ProxyProblem>;
    /// The saved password, empty if there is none. May wait for the system's keychain.
    fn password(&self) -> String;
    /// May wait for the system's keychain.
    fn save(&self, settings: ProxySettings, password: &str) -> Result<(), ProxyProblem>;
    /// The saved settings are not the ones in use.
    fn restart_needed(&self) -> bool;
}

/// Updates of Duckify itself.
pub trait UpdateHook: Send + Sync {
    fn status(&self) -> UpdateStatus;
    /// Looks for a new version now.
    fn check(&self);
    /// Downloads and installs the version that was found.
    fn install(&self);
    /// Stops the download or the preparation.
    fn cancel(&self);
    /// The system asks for the password before an update, so none is installed unasked.
    fn asks_password(&self) -> bool;
    /// Checks at startup and installs what it finds; otherwise only when asked.
    fn automatic(&self) -> bool;
    /// Remembered.
    fn set_automatic(&self, on: bool);
}

/// Starts Duckify in the background, without a window.
pub const BACKGROUND_ARG: &str = "--background";

/// Duckify opens in the background when the user signs in to the computer.
pub trait AutostartHook: Send + Sync {
    fn state(&self) -> AutostartState;
    /// Tells the user if it does not work.
    fn set(&self, on: bool);
    /// Called once on the main thread, before any window opens.
    fn interface_started(&self);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AutostartState {
    Off,
    On,
    /// Turned on here, but turned off in the system's settings.
    Blocked,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateStatus {
    /// Not checked yet.
    Unknown,
    Checking,
    UpToDate,
    CheckFailed,
    Available(NewVersion),
    /// With the percentage.
    Downloading(NewVersion, u8),
    /// Everything before the app itself is replaced; can still be cancelled.
    Preparing(NewVersion),
    Installing(NewVersion),
    /// The app restarts into it.
    Installed,
    Failed(NewVersion),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewVersion {
    pub version: String,
    /// Where the user can download it.
    pub page: String,
    pub install: UpdateInstall,
}

/// How a new version gets on this computer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdateInstall {
    Automatic,
    /// By Duckify, once the system has asked the user for the password.
    WithPassword,
    /// The system cannot ask for the password or did not allow it.
    NotAllowed,
    ByHand,
}

/// Records what the user listens to on their ListenBrainz profile.
pub trait ListenBrainzHook: Send + Sync {
    fn status(&self) -> ListenBrainzStatus;
    /// Connects with the token from the user's profile page. `false`: it is not a token.
    fn connect(&self, token: &str) -> bool;
    /// Stops checking the token.
    fn cancel(&self);
    fn disconnect(&self);
    /// Whether songs played through Soloist are recorded; `None` = this run does not use it.
    fn records_soloist(&self) -> Option<bool>;
    /// Remembered.
    fn set_records_soloist(&self, on: bool);
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ListenBrainzStatus {
    Disconnected,
    /// The token is being checked.
    Connecting,
    /// ListenBrainz could not be reached to check it.
    Failed,
    /// ListenBrainz does not know it.
    WrongToken,
    Connected {
        user: String,
        /// Songs that could not be sent yet.
        unsent: usize,
    },
    /// ListenBrainz does not accept the token any more.
    Expired {
        user: String,
    },
}

/// Starts a lyrics lookup; `Ok(None)` = no lyrics known for the song.
pub type LyricsLookup = std::sync::Arc<
    dyn Fn(
            duckify_lyrics::LyricsQuery,
        )
            -> tokio::sync::oneshot::Receiver<Result<Option<duckify_lyrics::Lyrics>, String>>
        + Send
        + Sync,
>;

/// Početna veličina prozora.
const WINDOW_SIZE: (f32, f32) = (1280., 820.);
const WINDOW_MIN: (f32, f32) = (880., 560.);

/// Pokreće GPUI aplikaciju i otvara glavni prozor. Na macOS-u aplikacija ostaje
/// aktivna i kada se poslednji prozor zatvori, pa playback može da nastavi u pozadini.
///
/// Mora se zvati na glavnoj niti (macOS to zahteva), dok tokio runtime sa servisima
/// aplikacije radi u pozadinskim nitima (`AppBuilder::build` u `rt.block_on`/`enter`).
///
/// `hooks`: veze ka ostatku aplikacije koje UI sam ne zna (omoti, čuvanje
/// podešavanja, keš na disku).
pub fn run(app: AppHandle, mut hooks: Hooks) {
    let covers = hooks.covers.take();
    let hooks_changed = hooks.hooks_changed.take();
    let quiet = hooks.background.take();
    let autostart = hooks.autostart.clone();
    let restart_path = hooks.restart_path.take();
    #[cfg(any(target_os = "linux", target_os = "windows"))]
    let activation_requests = hooks.activation_requests.take();
    let application = gpui_platform::application().with_assets(IconAssets);
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    let application = application.with_quit_mode(gpui::QuitMode::Explicit);
    #[cfg(target_os = "macos")]
    {
        let reopen_app = app.clone();
        application.on_reopen(move |cx| {
            if main_window(cx).is_none() {
                open_main_window(reopen_app.clone(), cx).detach_and_log_err(cx);
            }
            cx.activate(true);
        });
    }
    application.run(move |cx: &mut App| {
        let appearance = appearance::set_mode(hooks.appearance, cx);
        Theme::with_palette(Platform::current(), appearance, hooks.accent_palette).install(cx);
        cx.set_global(shell_vm::KeptHomeLayout(hooks.home_layout.clone()));
        cx.set_global(shell_vm::KeptNowPlayingSmall(hooks.now_playing_small));
        cx.set_global(shell_vm::KeptLiquidGlass(hooks.liquid_glass));
        cx.set_global(hooks);
        if let Some(path) = restart_path {
            cx.set_restart_path(path);
        }
        if let Some(autostart) = autostart {
            autostart.interface_started();
        }
        if let Some((covers, mut ready)) = covers {
            cx.set_global(covers);
            cx.spawn(async move |cx| {
                while ready.recv().await.is_some() {
                    // Više slika stiže odjednom: jedno crtanje za sve, najviše 10 puta u sekundi.
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(100))
                        .await;
                    while ready.try_recv().is_ok() {}
                    cx.update(|cx| {
                        // Tells whoever waits for a cover, not only the windows.
                        cx.update_global::<Covers, _>(|_, _| ());
                        cx.refresh_windows();
                    });
                }
            })
            .detach();
        }
        if let Some(mut changed) = hooks_changed {
            cx.spawn(async move |cx| {
                while changed.recv().await.is_some() {
                    cx.update(|cx| {
                        // Tells `ShellVm`, not only the windows.
                        cx.update_global::<Hooks, _>(|_, _| ());
                        cx.refresh_windows();
                        restart_into_update(cx);
                    });
                }
            })
            .detach();
        }
        bind_keys(app.clone(), cx);
        background::install(app.clone(), cx);
        #[cfg(target_os = "macos")]
        app_menu::install(app.clone(), cx);
        #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
        {
            let tray_commands = tray::install(app.clone(), cx);
            let tray_app = app.clone();
            cx.spawn(async move |cx| {
                let mut tray_commands = tray_commands;
                while let Some(command) = tray_commands.recv().await {
                    match command {
                        tray::TrayCommand::Show => {
                            cx.update(|cx| show_or_open_main_window(tray_app.clone(), cx));
                        }
                        tray::TrayCommand::Quit => {
                            cx.update(|cx| cx.quit());
                            break;
                        }
                        // Without the icon nothing would show that Duckify still runs.
                        #[cfg(target_os = "linux")]
                        tray::TrayCommand::Visible(visible) => cx.update(|cx| {
                            cx.set_quit_mode(if visible {
                                gpui::QuitMode::Explicit
                            } else {
                                gpui::QuitMode::LastWindowClosed
                            });
                        }),
                    }
                }
            })
            .detach();
        }
        #[cfg(any(target_os = "linux", target_os = "windows"))]
        if let Some(mut activation_requests) = activation_requests {
            let activation_app = app.clone();
            cx.spawn(async move |cx| {
                while activation_requests.recv().await.is_some() {
                    cx.update(|cx| show_or_open_main_window(activation_app.clone(), cx));
                }
            })
            .detach();
        }
        // The window opens from the tray, and on Linux also when Duckify is started again.
        if let Some(allow_browser) = quiet {
            background::start(app.clone(), allow_browser, cx);
            if cfg!(any(
                target_os = "linux",
                target_os = "macos",
                target_os = "windows"
            )) {
                // macOS brings a program that was started directly to the front, also
                // without a window. This gives the front back; activating undoes it.
                #[cfg(target_os = "macos")]
                cx.hide();
                return;
            }
        }
        let opening = open_main_window(app.clone(), cx);
        watch_opening(opening, cx);
        cx.activate(true);
    });
}

/// Restarts once the new version is installed. Not in a window's hands, because
/// the user may have closed it during the download.
fn restart_into_update(cx: &mut App) {
    let updates = crate::hook(cx, |h| h.updates.clone());
    if updates.is_some_and(|u| u.status() == UpdateStatus::Installed) {
        // An update found while Duckify is in the background does not bring it up.
        if cx.windows().is_empty() {
            cx.set_restart_arguments(vec![BACKGROUND_ARG.into()]);
        }
        restart(cx);
    }
}

/// Duckify is about to end and start again.
struct Restarting;

impl gpui::Global for Restarting {}

/// Starts Duckify again. Only once: the path of the AppImage is used up by the first
/// restart, and a second one before the end would start the old, unpacked program.
pub(crate) fn restart(cx: &mut App) {
    if !cx.has_global::<Restarting>() {
        cx.set_global(Restarting);
        cx.restart();
    }
}

/// The full window, if it is open (also minimized); the mini player is not it.
fn main_window(cx: &App) -> Option<gpui::WindowHandle<Shell>> {
    cx.windows().iter().find_map(|w| w.downcast::<Shell>())
}

/// The state of the interface that is in use. The mini player keeps it alive without the
/// full window, and a window opened then goes on with it.
struct CurrentVm(gpui::WeakEntity<ShellVm>);

impl gpui::Global for CurrentVm {}

pub(crate) fn show_or_open_main_window(app: AppHandle, cx: &mut App) {
    if let Some(window) = main_window(cx) {
        if window
            .update(cx, |_, window, cx| {
                cx.activate(true);
                window.activate_window();
            })
            .is_ok()
        {
            return;
        }
    }
    let opening = open_main_window(app, cx);
    watch_opening(opening, cx);
    cx.activate(true);
}

fn watch_opening(opening: gpui::Task<gpui::Result<gpui::WindowHandle<Shell>>>, cx: &mut App) {
    let Some(tell) = crate::hook(cx, |h| h.no_window.clone()) else {
        return opening.detach_and_log_err(cx);
    };
    cx.spawn(async move |cx| {
        let Err(error) = opening.await else {
            return;
        };
        let error = format!("could not open the window: {error:#}");
        cx.background_executor()
            .spawn(async move { tell(&error) })
            .await;
        cx.update(|cx| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        });
    })
    .detach();
}

/// Opens the main window without owning the player lifetime. On macOS the
/// process remains alive after the last window closes, and `on_reopen` calls
/// this again when the Dock icon is activated.
fn open_main_window(
    app: AppHandle,
    cx: &mut App,
) -> gpui::Task<gpui::Result<gpui::WindowHandle<Shell>>> {
    background::end(&app, cx);
    let options = window_options(Platform::current(), cx);
    #[cfg(target_os = "windows")]
    let on_window_handle = crate::hook(cx, |hooks| hooks.window_handle_ready.clone());
    cx.open_window(options, move |window, cx| {
        #[cfg(target_os = "windows")]
        if let Some(on_ready) = &on_window_handle {
            use raw_window_handle::HasWindowHandle;
            if let Ok(handle) = window.window_handle() {
                if let RawWindowHandle::Win32(handle) = handle.as_raw() {
                    on_ready(handle.hwnd.get() as usize);
                }
            }
        }
        appearance::follow_system(window, cx);
        let vm = cx.try_global::<CurrentVm>().and_then(|c| c.0.upgrade());
        let last = last_page::take(cx);
        let vm = vm.unwrap_or_else(|| {
            let history = last.as_ref().map(|l| l.history.clone());
            cx.new(|cx| ShellVm::new(app, history, cx))
        });
        cx.set_global(CurrentVm(vm.downgrade()));
        let shell = cx.new(|cx| Shell::new(vm, last, window, cx));
        cx.observe_release(&shell, |shell, cx| cx.set_global(shell.last_page(cx)))
            .detach();
        shell
    })
}

/// Opcije prozora po platformi.
pub fn window_options(platform: Platform, cx: &App) -> WindowOptions {
    let m = Metrics::for_platform(platform);
    let bounds = Bounds::centered(None, size(px(WINDOW_SIZE.0), px(WINDOW_SIZE.1)), cx);
    let titlebar = match m.chrome {
        PlatformChrome::MacTrafficLights => Some(TitlebarOptions {
            title: Some("Duckify".into()),
            appears_transparent: true,
            // Semafor vertikalno centriran u traci od 52 px.
            traffic_light_position: Some(point(px(18.), (m.titlebar_height - px(12.)) / 2.)),
        }),
        // Windows i Linux: sakrivamo sistemsku traku (bez nje bi bila dva reda min/max/close).
        // Crtamo svoju u `Shell::titlebar`; GPUI preko `WindowControlArea` vraća
        // sistemu prevlačenje, dupli klik, Snap i dugmad prozora.
        PlatformChrome::Caption => Some(TitlebarOptions {
            title: Some("Duckify".into()),
            appears_transparent: true,
            traffic_light_position: None,
        }),
    };
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar,
        window_min_size: Some(size(px(WINDOW_MIN.0), px(WINDOW_MIN.1))),
        window_background: WindowBackgroundAppearance::Opaque,
        app_id: Some("duckify".into()),
        // Linux: we draw the frame, also where the desktop could do it.
        window_decorations: Some(gpui::WindowDecorations::Client),
        icon: window_icon(),
        ..Default::default()
    }
}

/// For X11, where a window brings its own icon. Wayland, like the other systems, takes
/// the one of the installed app.
fn window_icon() -> Option<std::sync::Arc<image::RgbaImage>> {
    #[cfg(target_os = "linux")]
    {
        let png = include_bytes!("../../../../packaging/icons/duckify-256.png");
        let icon = image::load_from_memory(png).ok()?;
        Some(std::sync::Arc::new(icon.into_rgba8()))
    }
    #[cfg(not(target_os = "linux"))]
    None
}
