//! Sastavljanje aplikacije (Factory + Builder).

use crate::demo;
use crate::null_sink::NullSink;
use crate::proxy::ProxyControl;
use crate::settings::{self, Engine, EqHook, FadeHook, SavedOutput};
use anyhow::{bail, Context};
use duckify_app::App;
use duckify_audio_out::{AudioOutput, OutputConfig};
use duckify_domain::ports::{AudioSink, OutputSelector, SecretStore};
use duckify_domain::testing::FakeAuth;
use duckify_domain::AudioFormat;
use duckify_librespot::LibrespotConfig;
use duckify_mixer::{EqControl, EqualPower, FadeControl, FadePolicy, Linear};
use duckify_player::PlayerConfig;
use duckify_storage::{
    AppPaths, Backend, Config, ConfigStore, CrossfadeCurve, KeyringSecretStore, ProxyConfig,
    RedbStore,
};
use duckify_theme::AppearanceMode;
use duckify_webapi::{
    Cached, RateLimited, ReqwestTransport, Retrying, SpotifyShortLinks, WebApiCatalog,
};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone, Debug, Default)]
pub struct Args {
    /// Sinusni tonovi i katalog u memoriji umesto Spotify-a.
    pub demo: bool,
    /// Terminalski interfejs umesto prozora.
    pub cli: bool,
    pub no_audio: bool,
    pub crossfade: Option<Duration>,
    pub verbose: bool,
}

impl Args {
    pub fn parse(args: impl Iterator<Item = String>) -> anyhow::Result<Self> {
        let mut out = Self::default();
        let mut args = args.peekable();
        while let Some(a) = args.next() {
            match a.as_str() {
                "--demo" => out.demo = true,
                "--cli" => out.cli = true,
                "--no-audio" => out.no_audio = true,
                // Read at the very start of `main`.
                duckify_views::BACKGROUND_ARG => {}
                "-v" | "--verbose" => out.verbose = true,
                "--crossfade" => {
                    let secs: f64 = args
                        .next()
                        .context("--crossfade expects a number of seconds")?
                        .parse()?;
                    let fade = Duration::try_from_secs_f64(secs)
                        .context("--crossfade expects zero or more seconds")?;
                    out.crossfade = Some(fade);
                }
                "-h" | "--help" => {
                    println!(
                        "duckify [--cli] [--demo] [--background] [--no-audio] \
                         [--crossfade SECONDS] [-v]"
                    );
                    std::process::exit(0);
                }
                other => bail!("unknown argument: {other}"),
            }
        }
        Ok(out)
    }
}

/// Output device switch, if there is a real output.
pub type Outputs = Option<Arc<dyn OutputSelector>>;

/// Soloist's program, pairing and settings.
pub fn soloist_dir(paths: &AppPaths) -> std::path::PathBuf {
    paths.config_dir.join("soloist")
}

/// Starts Soloist if it is the chosen player and this computer has a build of it.
fn start_soloist(
    args: &Args,
    cfg: &Config,
    paths: Option<&AppPaths>,
    proxy: &ProxyControl,
    output: Option<duckify_soloist::OutputDevice>,
) -> anyhow::Result<Option<duckify_soloist::Soloist>> {
    if args.demo || cfg.backend != Backend::Soloist {
        return Ok(None);
    }
    let Some(paths) = paths.filter(|_| duckify_soloist::supported()) else {
        tracing::warn!("Soloist is not available here, using the built-in player");
        return Ok(None);
    };
    let config = duckify_soloist::SoloistConfig {
        name: duckify_soloist::device_name(cfg.audio.connect_name.as_deref()),
        dir: soloist_dir(paths),
        cache_dir: soloist_cache(paths),
        proxy: proxy.for_requests()?,
        output,
        normalization: cfg.audio.normalization,
    };
    let soloist = duckify_soloist::start(config, tokio::runtime::Handle::current())
        .context("cannot start Soloist")?;
    Ok(Some(soloist))
}

/// Songs Soloist has streamed.
fn soloist_cache(paths: &AppPaths) -> std::path::PathBuf {
    paths.cache_dir.join("soloist")
}

/// Songs the built-in player has streamed.
fn audio_cache(paths: &AppPaths) -> std::path::PathBuf {
    paths.cache_dir.join("audio")
}

/// Deletes the songs of both players, whichever is in use: the other one's stay on the
/// disk when the player is changed. `soloist` is the one that runs. The built-in player
/// downloads again what it does not find.
fn clear_songs(
    paths: &AppPaths,
    soloist: Option<&duckify_soloist::SoloistControl>,
) -> Result<(), String> {
    let remove = |dir: std::path::PathBuf| match std::fs::remove_dir_all(dir) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
        _ => Ok(()),
    };
    let built_in = remove(audio_cache(paths));
    match soloist {
        Some(s) => s.clear_cache(),
        None => remove(soloist_cache(paths)),
    }
    .and(built_in)
}

/// Of an output that plays nothing itself.
const SILENT_BUFFER: Duration = Duration::from_millis(200);

/// Izlaz zvuka po argumentima (Factory).
fn make_output(
    args: &Args,
    cfg: &Config,
    format: AudioFormat,
) -> anyhow::Result<(Box<dyn AudioSink>, Outputs)> {
    let buffer = Duration::from_millis(u64::from(cfg.audio.buffer_ms));
    if args.no_audio {
        return Ok((Box::new(NullSink::new(format, buffer)), None));
    }
    let out_cfg = OutputConfig {
        buffer,
        device: cfg.audio.device.clone(),
    };
    let out = AudioOutput::open(format, out_cfg).context("cannot open audio output")?;
    let switch: Arc<dyn OutputSelector> = Arc::new(SavedOutput(out.device_switch()));
    Ok((Box::new(out), Some(switch)))
}

/// Konfiguracija plejera iz `config.toml`.
fn player_config(cfg: &Config, eq: &EqControl, fade: &FadeControl) -> PlayerConfig {
    let mut player = PlayerConfig::default();
    player.mixer.eq = eq.clone();
    // Smart crossfade measures both tracks first, and may start well before the end
    // when a track ends in silence.
    player.mixer.preload_ahead = Duration::from_secs(40);
    let curve: Arc<dyn duckify_mixer::CrossfadeCurve> = match cfg.crossfade.curve {
        CrossfadeCurve::Linear => Arc::new(Linear),
        CrossfadeCurve::EqualPower | CrossfadeCurve::None => Arc::new(EqualPower),
    };
    player.fade = FadePolicy::controlled(fade.clone(), curve);
    player
}

/// Učitava `config.toml`; ako ne može, radi sa podrazumevanim vrednostima.
pub fn load_config() -> (Config, Option<AppPaths>) {
    let paths = AppPaths::system()
        .map_err(|e| tracing::warn!(error = %e, "no system directories"))
        .ok();
    let cfg = ConfigStore::system()
        .and_then(|s| s.load())
        .map_err(|e| tracing::warn!(error = %e, "config not loaded, using defaults"))
        .unwrap_or_default();
    (cfg, paths)
}

/// Whoever has neither settings nor a cache starts Duckify for the first time, and is to
/// be asked which player to use. Written down, so that it is asked also if this run ends
/// before the answer. Has to come before [`build`], which opens the cache.
pub fn note_new_user(cfg: &mut Config, paths: Option<&AppPaths>) {
    let new = paths.is_some_and(|p| !p.config_file().exists() && !p.cache_file().exists());
    if !new || !duckify_soloist::supported() {
        return;
    }
    cfg.ask_player = true;
    let store = paths.map(|p| ConfigStore::new(p.config_file()));
    if let Some(Err(e)) = store.map(|s| s.update(|c| c.ask_player = true)) {
        tracing::warn!(error = %e, "question about the player not saved");
    }
}

/// Refresh tokens and the proxy password go to the system keyring, never to a file. One
/// store for all: it writes everything it holds at once.
pub fn secrets() -> Arc<KeyringSecretStore> {
    Arc::new(KeyringSecretStore::new())
}

/// The network proxy from `config.toml`; the demo does not use the network.
pub fn proxy_control(args: &Args, secrets: Arc<dyn SecretStore>) -> ProxyControl {
    let store = ConfigStore::system().ok();
    let config = match &store {
        Some(s) if !args.demo => s.proxy(),
        _ => Ok(ProxyConfig::default()),
    };
    ProxyControl::new(config, store, secrets)
}

/// The app, plus the output device switch (none with `--no-audio`, or when the player
/// uses an output of its own that cannot be chosen) and the player choice.
#[allow(clippy::too_many_arguments)]
pub fn build(
    args: &Args,
    cfg: Config,
    paths: Option<AppPaths>,
    eq: &EqControl,
    fade: &FadeControl,
    secrets: Arc<dyn SecretStore>,
    proxy: &ProxyControl,
    may_open_browser: &Arc<AtomicBool>,
) -> anyhow::Result<(App, Outputs, Engine)> {
    // On Windows and Linux Soloist opens the chosen output by itself.
    #[cfg(any(target_os = "linux", target_os = "windows"))]
    let direct = Arc::new(crate::direct_output::DirectOutput::new(
        cfg.audio.device.clone(),
        duckify_audio_out::endpoint_id,
    ));
    // On Linux it can choose only with PipeWire.
    #[cfg(target_os = "linux")]
    let can_choose = cfg.backend == Backend::Soloist && duckify_audio_out::has_pipewire();
    #[cfg(target_os = "windows")]
    let can_choose = true;
    #[cfg(any(target_os = "linux", target_os = "windows"))]
    let device: Option<duckify_soloist::OutputDevice> = can_choose.then(|| {
        let direct = direct.clone();
        Arc::new(move || direct.identifier()) as _
    });
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    let device = None;
    let soloist = start_soloist(args, &cfg, paths.as_ref(), proxy, device)?;
    let engine = Engine::new(&cfg, soloist.as_ref());
    let own_output = soloist.as_ref().is_some_and(|s| s.capture.is_none());
    let (output, outputs): (Box<dyn AudioSink>, Outputs) = if own_output {
        let format = AudioFormat::CD;
        #[cfg(any(target_os = "linux", target_os = "windows"))]
        if can_choose {
            let sink = crate::direct_output::DirectSink::new(format, direct.clone());
            (Box::new(sink), Some(Arc::new(SavedOutput(direct)) as _))
        } else {
            (Box::new(NullSink::new(format, SILENT_BUFFER)), None)
        }
        #[cfg(not(any(target_os = "linux", target_os = "windows")))]
        (Box::new(NullSink::new(format, SILENT_BUFFER)), None)
    } else {
        // Soloist's audio comes at the rate of the output, most often 48 kHz. It is not
        // brought to 44.1 kHz only to be converted back.
        let format = if soloist.is_some() {
            AudioFormat::new(48_000, 2)
        } else {
            AudioFormat::CD
        };
        make_output(args, &cfg, format)?
    };
    let player = player_config(&cfg, eq, fade);
    if args.demo {
        let app = App::builder(
            demo::source(),
            output,
            Arc::new(demo::catalog()),
            Arc::new(FakeAuth::default()),
        )
        .player_config(player)
        .recommendations(Arc::new(demo::recommendations()))
        .personal_playlists(Arc::new(demo::mixes()))
        .artist_profiles(Arc::new(demo::profiles()))
        .build()?;
        return Ok((app, outputs, engine));
    }

    let ls_cfg = LibrespotConfig {
        web_api_client_id: cfg.spotify.web_api_client_id.clone(),
        audio_cache: paths.as_ref().map(audio_cache),
        proxy: proxy.relay().context("cannot start the proxy relay")?,
        may_open_browser: may_open_browser.clone(),
        ..LibrespotConfig::default()
    };
    let spotify = duckify_librespot::connect(ls_cfg, secrets)?;
    let auth = Arc::new(spotify.auth);
    let short_links = SpotifyShortLinks::through(proxy.for_requests()?)?;
    let http = ReqwestTransport::through(proxy.for_requests()?)?;
    let catalog = WebApiCatalog::with_transport(auth.clone(), http);
    let catalog = Cached::new(RateLimited::new(Retrying::new(catalog)));
    let catalog = Arc::new(catalog);
    let (account_cache, limits) = (catalog.clone(), catalog.clone());
    let mut builder = App::builder(spotify.source, output, catalog, auth)
        .player_config(player)
        .recommendations(Arc::new(spotify.recommendations))
        .personal_playlists(Arc::new(spotify.personal))
        .artist_profiles(Arc::new(spotify.profiles))
        .short_links(Arc::new(short_links))
        .clear_api_cache(Arc::new(move || account_cache.clear()))
        .keep_api_key(Arc::new(move |id: &str| {
            limits.inner().lift_blocks();
            settings::save_api_key(id);
        }));
    // Keš na disku: liste za trenutni prikaz i sesija plejera (bez tajni).
    if let Some(p) = &paths {
        match RedbStore::open(p.cache_file()) {
            Ok(store) => {
                let store = Arc::new(store);
                forget_expired(store.clone());
                builder = builder.store(store);
            }
            Err(e) => tracing::warn!(error = %e, "disk cache unavailable"),
        }
    }
    if let Some(s) = soloist {
        let control = s.control;
        let name = Arc::new(move || control.name());
        builder = builder.remote_player(Box::new(s.player), s.capture, name);
    }
    let app = builder.build()?;
    Ok((app, outputs, engine))
}

/// Takes out what no page will ask for again, so the cache does not only grow. In the
/// background: it reads the whole file.
fn forget_expired(store: Arc<RedbStore>) {
    let run = move || match store.purge_expired() {
        Ok(count) => tracing::debug!(count, "expired cache entries removed"),
        Err(e) => tracing::warn!(error = %e, "expired cache entries not removed"),
    };
    let thread = std::thread::Builder::new().name("duckify-cache-purge".into());
    if let Err(e) = thread.spawn(run) {
        tracing::warn!(error = %e, "expired cache entries not removed");
    }
}

/// Opens the system's share window for a link.
fn open_share(
    window: duckify_share::RawWindowHandle,
    at: (f32, f32),
    link: &duckify_views::vm::ShareLink,
) -> Result<(), String> {
    let (title, url) = (&link.title, &link.url);
    duckify_share::show(window, at, &duckify_share::Link { title, url }).map_err(|e| e.to_string())
}

/// Links from the UI to the rest of the app: covers, saving the language, cache folder.
#[allow(clippy::too_many_arguments)]
pub fn ui_hooks(
    args: &Args,
    rt: tokio::runtime::Handle,
    app: duckify_app::AppHandle,
    secrets: Arc<KeyringSecretStore>,
    outputs: Outputs,
    eq: EqControl,
    fade: FadeControl,
    appearance: AppearanceMode,
    accent_palette: duckify_theme::AccentPalette,
    engine: Engine,
    proxy: Arc<ProxyControl>,
) -> anyhow::Result<duckify_views::Hooks> {
    let requests = proxy.for_requests()?;
    // Without capture the audio never passes through Duckify.
    let shaped = !args.no_audio && engine.audio_passes_through();
    // Soloist plays one track at a time, so there is nothing to overlap.
    let crossfade: Option<Arc<dyn duckify_views::CrossfadeHook>> = engine
        .soloist()
        .is_none()
        .then(|| Arc::new(FadeHook(fade)) as _);
    let (changed_tx, hooks_changed) = tokio::sync::mpsc::unbounded_channel();
    let autostart = crate::autostart::hook(args, app.clone());
    let updates = crate::updates::hook(
        args,
        rt.clone(),
        app.clone(),
        requests.clone(),
        secrets.clone(),
        changed_tx.clone(),
    );
    let listenbrainz = crate::listenbrainz::hook(
        args,
        rt.clone(),
        app,
        requests.clone(),
        secrets,
        engine.soloist().is_some(),
        changed_tx.clone(),
    );
    if let Some(s) = engine.soloist() {
        s.on_change(move || {
            let _ = changed_tx.send(());
        });
    }
    let soloist = engine.soloist().cloned();
    let engine: Option<Arc<dyn duckify_views::EngineHook>> =
        (!args.demo && duckify_soloist::supported()).then(|| Arc::new(engine) as _);
    let equalizer: Option<Arc<dyn duckify_views::EqualizerHook>> =
        shaped.then(|| Arc::new(EqHook::new(eq)) as _);
    let lyrics = (!args.demo).then(|| lyrics_lookup(rt.clone(), requests.clone()));
    let store = covers_store(args, rt, requests);
    let clear_cache: Option<Arc<dyn Fn() -> Result<(), String> + Send + Sync>> =
        store.as_ref().map(|(s, _)| {
            let s = s.clone();
            Arc::new(move || {
                let covers = s.clear().map_err(|e| e.to_string());
                AppPaths::system()
                    .map_err(|e| e.to_string())
                    .and_then(|p| clear_songs(&p, soloist.as_ref()))
                    .and(covers)
            }) as _
        });
    Ok(duckify_views::Hooks {
        appearance,
        save_appearance: Some(Arc::new(settings::save_appearance)),
        accent_palette,
        save_accent_palette: Some(Arc::new(settings::save_accent_palette)),
        // The caller has it, from the config.
        home_layout: Default::default(),
        save_home_layout: Some(Arc::new(settings::save_home_layout)),
        now_playing_small: false,
        save_now_playing_small: Some(Arc::new(settings::save_now_playing_small)),
        liquid_glass: None,
        save_liquid_glass: Some(Arc::new(settings::save_liquid_glass)),
        covers: store.map(|(s, ready)| {
            let lookup = move |url: &str| s.local(url);
            (duckify_views::Covers(Arc::new(lookup)), ready)
        }),
        save_language: Some(Arc::new(settings::save_language)),
        cache_dir: AppPaths::system().ok().map(|p| p.cache_dir),
        lyrics,
        equalizer,
        crossfade,
        engine,
        updates,
        autostart,
        restart_path: duckify_update::restart_path(),
        // Linux comes with all kinds of graphics drivers, or with none.
        no_window: cfg!(target_os = "linux").then(|| {
            Arc::new(|e: &str| crate::trouble::not_started(&anyhow::anyhow!("{e}"), true)) as _
        }),
        listenbrainz,
        share: duckify_share::AVAILABLE.then(|| Arc::new(open_share) as _),
        background: None,
        hooks_changed: Some(hooks_changed),
        proxy: (!args.demo).then_some(proxy as _),
        library_layout: (!args.demo)
            .then(|| {
                AppPaths::system()
                    .ok()
                    .map(|p| p.config_dir.join("library.json"))
            })
            .flatten(),
        clear_cache,
        #[cfg(target_os = "linux")]
        give_back_memory: Some(crate::memory::give_back),
        #[cfg(not(target_os = "linux"))]
        give_back_memory: None,
        outputs,
        #[cfg(target_os = "windows")]
        window_handle_ready: None,
        #[cfg(any(target_os = "linux", target_os = "windows"))]
        activation_requests: None,
    })
}

/// Lyrics from LRCLIB, fetched on the app's runtime.
fn lyrics_lookup(
    rt: tokio::runtime::Handle,
    proxy: Option<reqwest::Proxy>,
) -> duckify_views::LyricsLookup {
    let client = duckify_lyrics::LyricsClient::new(proxy);
    Arc::new(move |query| {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let client = client.clone();
        rt.spawn(async move {
            let r = client.fetch(&query).await.map_err(|e| e.to_string());
            if let Err(e) = &r {
                tracing::warn!(error = %e, "lyrics lookup failed");
            }
            let _ = tx.send(r);
        });
        rx
    })
}

/// Omoti sa diska (preuzimaju se u pozadini). U demo režimu nema slika.
fn covers_store(
    args: &Args,
    rt: tokio::runtime::Handle,
    proxy: Option<reqwest::Proxy>,
) -> Option<(
    Arc<duckify_images::CoverStore>,
    tokio::sync::mpsc::UnboundedReceiver<()>,
)> {
    if args.demo {
        return None;
    }
    let dir = AppPaths::system().ok()?.cache_dir.join("covers");
    Some(duckify_images::CoverStore::new(dir, rt, proxy))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clearing_deletes_the_songs_and_keeps_the_sign_in() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::under(dir.path());
        assert_eq!(clear_songs(&paths, None), Ok(()));
        let song = |dir: std::path::PathBuf| {
            std::fs::create_dir_all(dir.join("92")).unwrap();
            std::fs::write(dir.join("92/song"), "audio").unwrap();
        };
        song(audio_cache(&paths));
        song(soloist_cache(&paths));
        let pairing = soloist_dir(&paths).join("data");
        std::fs::create_dir_all(&pairing).unwrap();
        assert_eq!(clear_songs(&paths, None), Ok(()));
        assert_eq!(std::fs::read_dir(&paths.cache_dir).unwrap().count(), 0);
        assert!(pairing.is_dir());
    }

    #[test]
    fn only_a_new_user_is_asked_for_the_player() {
        let asked = |prepare: fn(&AppPaths)| {
            let dir = tempfile::tempdir().unwrap();
            let paths = AppPaths::under(dir.path());
            prepare(&paths);
            let mut cfg = Config::default();
            note_new_user(&mut cfg, Some(&paths));
            let saved = ConfigStore::new(paths.config_file()).load().unwrap();
            assert_eq!(saved.ask_player, cfg.ask_player);
            cfg.ask_player
        };
        assert_eq!(asked(|_| ()), duckify_soloist::supported());
        // Never changed a setting, but has used Duckify.
        assert!(!asked(|p| {
            std::fs::create_dir_all(&p.cache_dir).unwrap();
            std::fs::write(p.cache_file(), "").unwrap();
        }));
        assert!(!asked(|p| {
            std::fs::create_dir_all(&p.config_dir).unwrap();
            std::fs::write(p.config_file(), "version = 1\n").unwrap();
        }));
    }
}
