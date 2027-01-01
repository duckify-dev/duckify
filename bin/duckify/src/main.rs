//! Duckify: composition root. Jedino mesto koje zna za sve konkretne tipove.
//!
//! Podrazumevano otvara GPUI prozor; `--cli` daje terminalski interfejs.
//! `--demo` koristi sinusne tonove i katalog u memoriji umesto Spotify-a.

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod autostart;
mod cli;
mod demo;
#[cfg(any(target_os = "linux", target_os = "windows", test))]
mod direct_output;
#[cfg(target_os = "linux")]
mod graphics_linux;
mod handover;
#[cfg_attr(target_os = "linux", path = "instance_linux.rs")]
#[cfg(any(target_os = "linux", target_os = "windows"))]
mod instance;
mod listenbrainz;
mod logging;
mod media;
#[cfg_attr(target_os = "linux", path = "memory_linux.rs")]
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod memory;
mod null_sink;
mod proxy;
mod settings;
mod trouble;
mod updates;
mod wiring;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
#[cfg(not(target_os = "windows"))]
use std::time::Duration;

#[cfg(target_os = "macos")]
#[global_allocator]
static ALLOCATOR: memory::ReturnsBigBlocks = memory::ReturnsBigBlocks;

fn main() -> anyhow::Result<()> {
    // Started by the system as root; nothing else of Duckify may run then.
    #[cfg(target_os = "linux")]
    if std::env::args().nth(1).as_deref() == Some(duckify_update::INSTALL_FLAG) {
        return duckify_update::install_as_root(env!("CARGO_PKG_VERSION"), updates::key())
            .map_err(anyhow::Error::msg);
    }
    #[cfg(target_os = "linux")]
    graphics_linux::avoid_broken_drivers();
    // Before the log, which the version that started this one is still writing.
    if std::env::args().nth(1).as_deref() == Some(handover::FLAG) {
        return handover::take();
    }
    let result = run();
    if let Err(e) = &result {
        // Nobody asked for a window or an alert when it starts with the system.
        let quiet = |a: String| a == "--cli" || a == duckify_views::BACKGROUND_ARG;
        trouble::not_started(e, !std::env::args().any(quiet));
    }
    result
}

fn run() -> anyhow::Result<()> {
    // The system starts Duckify this way, and the user may have been faster.
    let background = std::env::args().any(|a| a == duckify_views::BACKGROUND_ARG);
    #[cfg(target_os = "macos")]
    if background && duckify_autostart::runs_already() {
        return Ok(());
    }

    #[cfg(target_os = "windows")]
    let (_instance, activation_requests) = match instance::acquire(!background)? {
        Some(primary) => primary,
        None => return Ok(()),
    };

    let args = wiring::Args::parse(std::env::args().skip(1))?;
    #[cfg(target_os = "linux")]
    if !args.cli
        && ["WAYLAND_DISPLAY", "DISPLAY"]
            .iter()
            .all(|v| std::env::var_os(v).is_none())
    {
        anyhow::bail!("there is no screen to open a window on (see also --cli)");
    }
    // In a terminal it can run next to the window.
    #[cfg(target_os = "linux")]
    let activation = match args.cli {
        true => None,
        false => match instance::acquire(!background)? {
            None => return Ok(()),
            primary => primary,
        },
    };
    logging::init(args.verbose);
    trouble::log_panics();
    // librespot uključuje rustls `ring`, a reqwest `aws-lc-rs`; kad su oba u
    // grafu, rustls ne može sam da izabere, pa ga biramo ovde, pre bilo kakve mreže.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    tracing::info!("Duckify {}", env!("CARGO_PKG_VERSION"));
    tracing::info!(
        os = std::env::consts::OS,
        arch = std::env::consts::ARCH,
        "runtime platform"
    );

    // Servisi rade na tokio runtime-u u pozadini; glavna nit ostaje za GPUI (macOS).
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let _guard = rt.enter();
    let (mut cfg, paths) = wiring::load_config();
    if !args.demo && !args.cli {
        wiring::note_new_user(&mut cfg, paths.as_ref());
    }
    let appearance = settings::appearance_from_config(cfg.ui.theme);
    let accent_palette = settings::accent_palette_from_config(cfg.ui.palette);
    let home_layout =
        duckify_views::vm::HomeLayout::from_ids(&cfg.ui.home_sections, &cfg.ui.home_hidden);
    let now_playing_small = cfg.ui.now_playing_small;
    let liquid_glass = settings::liquid_glass_from_config(&cfg.ui);
    if let Some(lang) = cfg
        .ui
        .language
        .as_deref()
        .and_then(duckify_i18n::Lang::from_code)
    {
        duckify_i18n::set_lang(lang);
    }
    let eq = settings::eq_control(&cfg);
    let fade = settings::fade_control(&args, &cfg);
    let secrets = wiring::secrets();
    let proxy = std::sync::Arc::new(wiring::proxy_control(&args, secrets.clone()));
    // Nobody is there to sign in, so that waits for the first window.
    let browser = Arc::new(AtomicBool::new(args.cli || !background));
    let (app, outputs, engine) = wiring::build(
        &args,
        cfg,
        paths,
        &eq,
        &fade,
        secrets.clone(),
        &proxy,
        &browser,
    )?;
    let handle = app.handle();

    if args.cli {
        let _media = media::spawn(handle.clone(), None, None);
        return rt.block_on(cli::run(handle));
    }

    // Medijski tasteri na macOS-u stižu tek kad GPUI pokrene run loop, pa ih
    // kačimo malo posle starta prozora.
    handle.login();
    let mut hooks = wiring::ui_hooks(
        &args,
        rt.handle().clone(),
        handle.clone(),
        secrets,
        outputs,
        eq,
        fade,
        appearance,
        accent_palette,
        engine,
        proxy,
    )?;
    hooks.home_layout = home_layout;
    hooks.now_playing_small = now_playing_small;
    hooks.liquid_glass = liquid_glass;
    if background {
        hooks.background = Some(Arc::new(move || browser.store(true, Ordering::SeqCst)));
    }
    #[cfg(target_os = "windows")]
    {
        hooks.activation_requests = Some(activation_requests);
        let media_handle = handle.clone();
        let runtime = rt.handle().clone();
        // Prozor se zatvara i ponovo otvara iz tray-a: tasteri prelaze na novi, a
        // stara veza se gasi da se svaki pritisak ne bi izvršio više puta.
        let media =
            std::sync::Arc::new(tokio::sync::Mutex::new(None::<tokio::task::JoinHandle<()>>));
        hooks.window_handle_ready = Some(std::sync::Arc::new(move |hwnd| {
            let (media_handle, media) = (media_handle.clone(), media.clone());
            runtime.spawn(async move {
                let mut current = media.lock().await;
                if let Some(old) = current.take() {
                    old.abort();
                    let _ = old.await;
                }
                *current = Some(media::spawn(media_handle, Some(hwnd), None));
            });
        }));
        duckify_views::run(handle, hooks);
        drop(app);
        drop(_guard);
        rt.shutdown_background();
    }
    #[cfg(not(target_os = "windows"))]
    {
        let media_handle = handle.clone();
        #[cfg(target_os = "linux")]
        let raise = activation.map(|(show, requests)| {
            hooks.activation_requests = Some(requests);
            let raise: media::Raise = Arc::new(move || {
                let _ = show.send(());
            });
            raise
        });
        #[cfg(not(target_os = "linux"))]
        let raise = None;
        rt.spawn(async move {
            tokio::time::sleep(Duration::from_millis(500)).await;
            let _media = media::spawn(media_handle, None, raise);
            std::future::pending::<()>().await;
        });
        duckify_views::run(handle, hooks);
    }
    #[cfg(not(target_os = "windows"))]
    drop(app);
    Ok(())
}
