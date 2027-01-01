//! Playback controls in the system tray of a Linux desktop (StatusNotifierItem).
//!
//! Not every desktop has such a tray: GNOME shows one only with an extension, which
//! Ubuntu brings along. [`TrayCommand::Visible`] tells whether the icon is there.

use duckify_app::AppHandle;
use gpui::App;
use ksni::blocking::TrayMethods;
use ksni::menu::StandardItem;
use ksni::MenuItem;
use ksni::Tray as _;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::mpsc;

pub(crate) enum TrayCommand {
    Show,
    Quit,
    Visible(bool),
}

struct Tray {
    app: AppHandle,
    commands: mpsc::UnboundedSender<TrayCommand>,
    icon: ksni::Icon,
    missing: AtomicBool,
}

pub fn install(app: AppHandle, _: &mut App) -> mpsc::UnboundedReceiver<TrayCommand> {
    let (commands, receiver) = mpsc::unbounded_channel();
    let tray = Tray {
        app,
        commands,
        icon: icon(),
        missing: AtomicBool::new(false),
    };
    // Waits for D-Bus, so not on the thread of the interface.
    let started = std::thread::Builder::new()
        .name("duckify-tray".into())
        .spawn(move || {
            let commands = tray.commands.clone();
            // The tray may come after Duckify, when both start with the system.
            match tray.assume_sni_available(true).spawn() {
                Ok(handle) => {
                    // Without a tray, `tray_unavailable` was called before this.
                    handle.update(|t| {
                        if !t.missing.load(Ordering::Relaxed) {
                            t.tray_available();
                        }
                    });
                }
                Err(error) => {
                    tracing::warn!(%error, "could not create playback tray icon");
                    let _ = commands.send(TrayCommand::Visible(false));
                }
            }
        });
    if let Err(error) = started {
        tracing::warn!(%error, "could not create playback tray icon");
    }
    receiver
}

impl Tray {
    fn send(&self, command: TrayCommand) {
        let _ = self.commands.send(command);
    }
}

impl ksni::Tray for Tray {
    /// A press of the icon shows the window, as in other Linux programs; the menu is on
    /// the other button.
    const MENU_ON_ACTIVATE: bool = false;

    fn id(&self) -> String {
        "duckify".into()
    }

    fn title(&self) -> String {
        "Duckify".into()
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        vec![self.icon.clone()]
    }

    fn activate(&mut self, _x: i32, _y: i32, _: Option<String>) {
        self.send(TrayCommand::Show);
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        vec![
            item("Show Duckify", |t| t.send(TrayCommand::Show)),
            MenuItem::Separator,
            item("Previous", |t| t.app.previous()),
            item("Play / Pause", |t| t.app.toggle_pause()),
            item("Next", |t| t.app.next()),
            MenuItem::Separator,
            item("Mute / Unmute", |t| t.app.toggle_mute()),
            MenuItem::Separator,
            item("Quit Duckify", |t| t.send(TrayCommand::Quit)),
        ]
    }

    fn tray_available(&self) {
        self.missing.store(false, Ordering::Relaxed);
        self.send(TrayCommand::Visible(true));
    }

    fn tray_unavailable(&self, reason: ksni::Error) -> bool {
        tracing::info!(%reason, "no system tray");
        self.missing.store(true, Ordering::Relaxed);
        self.send(TrayCommand::Visible(false));
        // Keeps waiting for one.
        true
    }
}

fn item(label: &str, pressed: fn(&mut Tray)) -> MenuItem<Tray> {
    StandardItem {
        label: label.into(),
        activate: Box::new(move |tray, _| pressed(tray)),
        ..Default::default()
    }
    .into()
}

fn icon() -> ksni::Icon {
    let image = image::load_from_memory(include_bytes!(
        "../../../../packaging/icons/duckify-tray-windows.png"
    ))
    .expect("embedded tray icon should be a valid PNG")
    .into_rgba8();
    let (width, height) = (image.width() as i32, image.height() as i32);
    let mut data = image.into_raw();
    // The tray takes ARGB.
    for pixel in data.chunks_exact_mut(4) {
        pixel.rotate_right(1);
    }
    ksni::Icon {
        width,
        height,
        data,
    }
}
