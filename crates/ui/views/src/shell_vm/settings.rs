//! Choices made in Settings, their dropdowns and the cache on disk.

use super::*;
use gpui::{App, Global};

/// How Home is laid out. Outside [`ShellVm`], which does not outlive the window.
pub(crate) struct KeptHomeLayout(pub HomeLayout);

impl Global for KeptHomeLayout {}

/// Whether the user wants the player bar to be glass, once chosen.
pub(crate) struct KeptLiquidGlass(pub Option<bool>);

impl Global for KeptLiquidGlass {}

/// A list of choices in Settings that opens under its button.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dropdown {
    Language,
    Theme,
    Palette,
    Normalization,
    Sleep,
}

impl Dropdown {
    /// Name of its elements on the page.
    pub fn id(self) -> &'static str {
        match self {
            Self::Language => "language",
            Self::Theme => "theme",
            Self::Palette => "palette",
            Self::Normalization => "normalization",
            Self::Sleep => "sleep-timer",
        }
    }
}

impl ShellVm {
    /// Size of the cache folder for Settings; `None` until it is measured.
    pub fn cache_bytes(&self) -> Option<u64> {
        self.cache_bytes
    }

    /// Thousands of files may have to be read: done in the background.
    pub(super) fn measure_cache(&mut self, cx: &mut Context<Self>) {
        let Some(dir) = crate::hook(cx, |h| h.cache_dir.clone()) else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let size = cx
                .background_executor()
                .spawn(async move { dir_size(&dir) });
            let bytes = size.await;
            let _ = this.update(cx, |vm, cx| {
                vm.cache_bytes = Some(bytes);
                cx.notify();
            });
        })
        .detach();
    }

    /// Clears cached lists, covers and songs (the last two via the app's hook, in the
    /// background); covers reload when shown.
    pub fn clear_cache(&mut self, cx: &mut Context<Self>) {
        if self.clearing_cache {
            return;
        }
        self.app.clear_list_cache();
        let Some(clear) = crate::hook(cx, |h| h.clear_cache.clone()) else {
            return;
        };
        self.clearing_cache = true;
        self.cache_bytes = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let cleared = cx.background_executor().spawn(async move { clear() });
            if let Err(e) = cleared.await {
                tracing::warn!(error = %e, "cache not cleared");
            }
            let _ = this.update(cx, |vm, cx| {
                vm.clearing_cache = false;
                vm.measure_cache(cx);
                cx.refresh_windows();
            });
        })
        .detach();
    }

    /// The dropdown of Settings that is open; at most one is.
    pub fn dropdown(&self) -> Option<Dropdown> {
        self.dropdown
    }

    /// Opens or closes a dropdown. Closing one that is not open leaves the others alone.
    pub fn set_dropdown(&mut self, which: Dropdown, open: bool, cx: &mut Context<Self>) {
        let was = self.dropdown;
        if open {
            self.dropdown = Some(which);
        } else if was == Some(which) {
            self.dropdown = None;
        }
        if self.dropdown != was {
            cx.notify();
        }
    }

    /// Menja jezik UI-ja odmah i pamti izbor (ako je sastavljač dao gde).
    pub fn set_language(&mut self, lang: duckify_i18n::Lang, cx: &mut Context<Self>) {
        duckify_i18n::set_lang(lang);
        #[cfg(target_os = "macos")]
        crate::app_menu::refresh(cx);
        if let Some(save) = crate::hook(cx, |h| h.save_language.clone()) {
            save(lang);
        }
        cx.refresh_windows();
        cx.notify();
    }

    /// The user's choice in Settings.
    pub fn set_appearance(&mut self, mode: AppearanceMode, cx: &mut Context<Self>) {
        let appearance = crate::appearance::set_mode(mode, cx);
        self.show_appearance(appearance, cx);
        if let Some(save) = crate::hook(cx, |h| h.save_appearance.clone()) {
            save(mode);
        }
    }

    pub(crate) fn show_appearance(&mut self, appearance: Appearance, cx: &mut Context<Self>) {
        self.cover_colors.stop_fade();
        Theme::set_appearance(cx, appearance);
        cx.notify();
    }

    pub fn set_accent_palette(&mut self, palette: AccentPalette, cx: &mut Context<Self>) {
        self.cover_colors = CoverColors::default();
        if palette == AccentPalette::Cover {
            self.follow_cover(cx);
        } else {
            Theme::set_accent_palette(cx, palette);
        }
        if let Some(save) = crate::hook(cx, |h| h.save_accent_palette.clone()) {
            save(palette);
        }
        cx.notify();
    }

    /// The player bar is glass. Until the user chooses, only where the system has its own.
    pub fn liquid_glass(&self, cx: &App) -> bool {
        #[cfg(target_os = "macos")]
        let native = crate::glass::available();
        #[cfg(not(target_os = "macos"))]
        let native = false;
        let chosen = cx.try_global::<KeptLiquidGlass>().and_then(|k| k.0);
        chosen.unwrap_or(native)
    }

    pub fn set_liquid_glass(&mut self, on: bool, cx: &mut Context<Self>) {
        if let Some(save) = crate::hook(cx, |h| h.save_liquid_glass.clone()) {
            save(on);
        }
        cx.set_global(KeptLiquidGlass(Some(on)));
        cx.notify();
    }

    pub fn home_layout(&self, cx: &App) -> HomeLayout {
        cx.try_global::<KeptHomeLayout>()
            .map(|kept| kept.0.clone())
            .unwrap_or_default()
    }

    /// Shows Home this way from now on, and remembers it.
    pub fn set_home_layout(&mut self, layout: HomeLayout, cx: &mut Context<Self>) {
        if layout != self.home_layout(cx) {
            if let Some(save) = crate::hook(cx, |h| h.save_home_layout.clone()) {
                save(&layout);
            }
            cx.set_global(KeptHomeLayout(layout));
        }
        cx.notify();
    }

    pub fn show_home_section(&mut self, section: HomeSection, shown: bool, cx: &mut Context<Self>) {
        let mut layout = self.home_layout(cx);
        layout.show(section, shown);
        self.set_home_layout(layout, cx);
    }

    pub fn section_drag(&self) -> Option<SectionDrag> {
        self.section_drag
    }

    pub fn start_section_drag(&mut self, section: HomeSection, cx: &mut Context<Self>) {
        self.section_drag = Some(SectionDrag { section, to: None });
        cx.notify();
    }

    pub fn drag_section_to(&mut self, to: Option<usize>, cx: &mut Context<Self>) {
        if let Some(drag) = &mut self.section_drag {
            drag.to = to;
            cx.notify();
        }
    }

    /// The dragged section was let go over the list.
    pub fn drop_section(&mut self, cx: &mut Context<Self>) {
        if let Some(drag) = self.section_drag.take() {
            self.set_home_layout(drag.applied(&self.home_layout(cx)), cx);
        }
    }

    /// The drag ended, wherever that was.
    pub fn end_section_drag(&mut self) {
        self.section_drag = None;
    }
}
