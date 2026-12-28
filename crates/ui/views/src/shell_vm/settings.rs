//! Choices made in Settings, their dropdowns and the cache on disk.

use super::*;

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
}
