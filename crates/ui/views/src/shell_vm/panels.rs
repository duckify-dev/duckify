//! The panels on the right: the queue and the devices.

use super::*;
use gpui::{App, Global};

/// "Now playing" over the queue is one row. Outside [`ShellVm`], which does not outlive
/// the window.
pub(crate) struct KeptNowPlayingSmall(pub bool);

impl Global for KeptNowPlayingSmall {}

impl ShellVm {
    pub fn queue_open(&self) -> bool {
        self.queue_open
    }

    pub fn queue_scroll(&self) -> &crate::ui::queue_scroll::QueueScroll {
        &self.queue_scroll
    }

    pub fn queue_drag(&self) -> &crate::ui::queue_drag::QueueDrag {
        &self.queue_drag
    }

    /// "Now playing" over the queue is one row, so that the queue gets the room.
    pub fn now_playing_small(&self, cx: &App) -> bool {
        cx.try_global::<KeptNowPlayingSmall>().is_some_and(|k| k.0)
    }

    pub fn now_fold(&self) -> &crate::ui::queue_now::NowFold {
        &self.now_fold
    }

    /// Between the large cover and one row, and remembers it.
    pub fn toggle_now_playing(&mut self, cx: &mut Context<Self>) {
        let small = self.now_playing_small(cx);
        self.now_fold.turn(small);
        if let Some(save) = crate::hook(cx, |h| h.save_now_playing_small.clone()) {
            save(!small);
        }
        cx.set_global(KeptNowPlayingSmall(!small));
        cx.notify();
    }

    /// Toggle the queue, remembering an open devices panel underneath it. Lyrics that
    /// fill the window make room for it.
    pub fn toggle_queue(&mut self, cx: &mut Context<Self>) {
        let hidden = std::mem::take(&mut self.lyrics_full);
        if hidden && self.queue_open {
            cx.notify();
            return;
        }
        if self.queue_open {
            self.restore_side_panel();
            // The output may have changed while the queue covered the panel.
            if self.devices.is_some() {
                self.devices = Some(self.read_outputs(cx));
            }
        } else {
            // Only the panel closed now can lie under this one.
            self.side_panel_stack.clear();
            if let Some(devices) = self.devices.take() {
                self.side_panel_stack.push(SidePanel::Devices(devices));
            }
            self.show_queue();
        }
        cx.notify();
    }

    pub(super) fn show_queue(&mut self) {
        self.queue_open = true;
        self.queue_scroll = Default::default();
    }

    /// Restore the panel below the active one, or close the side panel area.
    pub(super) fn restore_side_panel(&mut self) {
        self.queue_open = false;
        self.devices = None;

        match self.side_panel_stack.pop() {
            Some(SidePanel::Queue) => self.show_queue(),
            Some(SidePanel::Devices(devices)) => self.devices = Some(devices),
            None => {}
        }
    }

    pub fn devices_menu(&self) -> Option<&DevicesMenu> {
        self.devices.as_ref()
    }

    /// Toggle devices, remembering an open queue panel underneath it. Lyrics that fill
    /// the window make room for it.
    pub fn toggle_devices(&mut self, cx: &mut Context<Self>) {
        let hidden = std::mem::take(&mut self.lyrics_full);
        if self.devices.is_some() {
            if !hidden {
                self.restore_side_panel();
            }
            cx.notify();
            return;
        }
        self.side_panel_stack.clear();
        if self.queue_open {
            self.side_panel_stack.push(SidePanel::Queue);
        }
        self.queue_open = false;
        self.app.load_devices();
        self.devices = Some(self.read_outputs(cx));
        cx.notify();
    }

    /// Opens the devices panel on the Connect tab, or moves the open one there.
    pub fn show_connect_devices(&mut self, cx: &mut Context<Self>) {
        if self.devices.is_none() || self.lyrics_full {
            self.toggle_devices(cx);
        }
        if self.devices.as_ref().map(|d| d.tab) != Some(DevicesTab::Connect) {
            self.set_devices_tab(DevicesTab::Connect, cx);
        }
    }

    /// Name of the other device that plays, if it is known.
    pub fn playing_on(&self) -> Option<&str> {
        self.playing_on.as_deref()
    }

    /// Local outputs as the system reports them now.
    pub(super) fn read_outputs(&self, cx: &Context<Self>) -> DevicesMenu {
        let tab = self.devices.as_ref().map_or_else(
            || DevicesTab::opening(self.state.plays_elsewhere()),
            |d| d.tab,
        );
        let Some(o) = crate::hook(cx, |h| h.outputs.clone()) else {
            return DevicesMenu {
                tab,
                ..DevicesMenu::default()
            };
        };
        DevicesMenu::read(o.as_ref(), tab)
    }

    pub fn close_devices(&mut self, cx: &mut Context<Self>) {
        if self.devices.is_some() {
            self.restore_side_panel();
            cx.notify();
        }
    }

    pub fn set_devices_tab(&mut self, tab: DevicesTab, cx: &mut Context<Self>) {
        if let Some(d) = self.devices.as_mut() {
            d.tab = tab;
            if tab == DevicesTab::Connect {
                self.app.load_devices();
            }
            cx.notify();
        }
    }

    /// Plays on `device` (`None` = follow the system default); the panel stays open.
    pub fn select_output(&mut self, device: Option<String>, cx: &mut Context<Self>) {
        if let Some(o) = crate::hook(cx, |h| h.outputs.clone()) {
            o.select(device.clone());
        }
        if self.devices.is_some() {
            let mut fresh = self.read_outputs(cx);
            // The switch happens in the background: show the choice at once.
            fresh.selected = device;
            self.devices = Some(fresh);
        }
        cx.notify();
    }

    /// Continues the current track on a Spotify Connect device.
    pub fn play_on_device(&mut self, id: String, cx: &mut Context<Self>) {
        self.app.play_on_device(id);
        cx.notify();
    }

    /// Duckify's own row in the Connect list: takes over what another device plays,
    /// or continues the paused track. `id` is our own device.
    pub fn play_here(&mut self, id: Option<String>, cx: &mut Context<Self>) {
        if self.state.plays_elsewhere() {
            if let Some(id) = id {
                self.app.play_on_device(id);
            }
        } else if !matches!(
            self.state.playback.status,
            PlaybackStatus::Playing | PlaybackStatus::Loading | PlaybackStatus::Buffering
        ) {
            self.app.resume();
        }
        cx.notify();
    }

    /// Reads the account's Connect devices again.
    pub fn refresh_devices(&mut self, cx: &mut Context<Self>) {
        self.app.load_devices();
        if self.devices.is_some() {
            self.devices = Some(self.read_outputs(cx));
        }
        cx.notify();
    }

    pub fn remove_from_queue(&mut self, location: QueueLocation, cx: &mut Context<Self>) {
        self.menu = None;
        self.app.remove_from_queue(location);
        cx.notify();
    }

    /// The held song was let go: it moves to where its silhouette is.
    pub fn drop_in_queue(&mut self, cx: &mut Context<Self>) {
        let vm = crate::vm::QueueVm::from_state(&self.state);
        if let Some((from, to)) = self.queue_drag.release(&vm) {
            self.app.move_in_queue(from, to);
        }
        cx.notify();
    }
}
