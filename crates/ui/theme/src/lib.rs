//! Tema: boje, razmaci, radijusi, tipografija. Bez magičnih brojeva u komponentama.
//!
//! Jedna deljena tema sa dve platformske varijante:
//! - **macOS**: SF sistemski font 13 px, mekši radijusi (kartice 22 px, okrugla dugmad),
//!   semafor dugmad levo, prozirna donja traka.
//! - **Windows**: Segoe UI 14 px, umereni radijusi (kartice 16 px, dugmad 10 px), dugmad prozora
//!   desno, naslovna traka sa nazad + ime + pretraga i neprovidne pozadine koje dosledno
//!   prate izabranu temu.
//!
//! Paleta je plavo-ljubičasta (indigo akcenat `#5E5CE6` tamno, `#5856D6` svetlo).
//!
//! NE radi: crtanje, raspored, logiku aplikacije. Samo vrednosti.

mod cover;
mod metrics;
mod palette;

pub use cover::CoverColor;
pub use metrics::{Metrics, PlatformChrome};
pub use palette::{cover_gradient, Palette};

/// Accent color family; light/dark appearance remains an independent setting.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum AccentPalette {
    #[default]
    Indigo,
    Green,
    Red,
    Teal,
    Orange,
    Doomsday,
    /// Taken from the cover of the current song; indigo while there is none.
    Cover,
}

use gpui::{px, App, Global, Pixels};

/// Platforma za koju se bira varijanta izgleda.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Platform {
    MacOs,
    Windows,
    Linux,
}

impl Platform {
    /// Platforma na kojoj je program preveden.
    pub const fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::MacOs
        } else if cfg!(target_os = "windows") {
            Self::Windows
        } else {
            Self::Linux
        }
    }

    /// Oznaka modifikatora za prečice u tekstu ("⌘" ili "Ctrl+").
    pub const fn shortcut_prefix(self) -> &'static str {
        match self {
            Self::MacOs => "⌘",
            Self::Windows | Self::Linux => "Ctrl+",
        }
    }
}

/// Svetla ili tamna šema.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Appearance {
    #[default]
    Dark,
    Light,
    /// Dark on pure black, where an OLED screen turns its pixels off.
    Black,
}

impl Appearance {
    /// Light text on a dark background.
    pub const fn is_dark(self) -> bool {
        !matches!(self, Self::Light)
    }

    pub const fn toggled(self) -> Self {
        match self {
            Self::Dark | Self::Black => Self::Light,
            Self::Light => Self::Dark,
        }
    }
}

/// What the user chose: always one appearance, or the one of the system.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum AppearanceMode {
    System,
    #[default]
    Dark,
    Light,
    Black,
}

impl AppearanceMode {
    /// The appearance to show while the system has `system`.
    pub const fn resolve(self, system: Appearance) -> Appearance {
        match self {
            Self::System => system,
            Self::Dark => Appearance::Dark,
            Self::Light => Appearance::Light,
            Self::Black => Appearance::Black,
        }
    }
}

/// Kompletna tema: boje + mere za jednu platformu i šemu.
#[derive(Clone, Debug, PartialEq)]
pub struct Theme {
    pub platform: Platform,
    pub appearance: Appearance,
    pub accent_palette: AccentPalette,
    /// Color used by [`AccentPalette::Cover`].
    pub cover: Option<CoverColor>,
    pub colors: Palette,
    pub metrics: Metrics,
}

impl Theme {
    pub fn new(platform: Platform, appearance: Appearance) -> Self {
        Self::with_palette(platform, appearance, AccentPalette::Indigo)
    }

    pub fn with_palette(
        platform: Platform,
        appearance: Appearance,
        accent_palette: AccentPalette,
    ) -> Self {
        Self {
            platform,
            appearance,
            accent_palette,
            cover: None,
            colors: Palette::new(appearance).with_accent(accent_palette, appearance),
            metrics: Metrics::for_platform(platform),
        }
    }

    /// The same theme with the color of another cover (`None` = no usable cover).
    pub fn with_cover(&self, cover: Option<CoverColor>) -> Self {
        let mut theme = Self::with_palette(self.platform, self.appearance, self.accent_palette);
        theme.cover = cover;
        if let (AccentPalette::Cover, Some(cover)) = (self.accent_palette, cover) {
            theme.colors = theme.colors.with_cover(cover, self.appearance);
        }
        theme
    }

    /// Tema za trenutnu platformu.
    pub fn for_current_platform(appearance: Appearance) -> Self {
        Self::new(Platform::current(), appearance)
    }

    pub fn is_windows(&self) -> bool {
        self.platform == Platform::Windows
    }

    /// Width of the line around panels: on pure black they are as black as the page.
    pub fn panel_border(&self) -> Pixels {
        match self.appearance {
            Appearance::Black => px(1.),
            Appearance::Dark | Appearance::Light => Pixels::ZERO,
        }
    }

    /// Postavlja temu kao globalnu vrednost GPUI aplikacije.
    pub fn install(self, cx: &mut App) {
        cx.set_global(self);
    }

    /// Menja šemu (svetla/tamna) u globalnoj temi.
    pub fn set_appearance(cx: &mut App, appearance: Appearance) {
        let old = cx.global::<Theme>();
        let new =
            Theme::with_palette(old.platform, appearance, old.accent_palette).with_cover(old.cover);
        cx.set_global(new);
    }

    pub fn set_accent_palette(cx: &mut App, palette: AccentPalette) {
        let (platform, appearance) = {
            let old = cx.global::<Theme>();
            (old.platform, old.appearance)
        };
        cx.set_global(Theme::with_palette(platform, appearance, palette));
    }
}

impl Default for Theme {
    fn default() -> Self {
        Self::for_current_platform(Appearance::Dark)
    }
}

impl Global for Theme {}

/// Kratak pristup temi iz bilo kog konteksta: `cx.theme()`.
pub trait ActiveTheme {
    fn theme(&self) -> &Theme;
}

impl ActiveTheme for App {
    fn theme(&self) -> &Theme {
        self.global::<Theme>()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn platform_variants_differ() {
        let mac = Theme::new(Platform::MacOs, Appearance::Dark);
        let win = Theme::new(Platform::Windows, Appearance::Dark);
        assert_ne!(mac.metrics.font_family, win.metrics.font_family);
        assert!(win.metrics.radius_xl < mac.metrics.radius_xl);
        assert_eq!(mac.metrics.chrome, PlatformChrome::MacTrafficLights);
        assert_eq!(win.metrics.chrome, PlatformChrome::Caption);
    }

    #[test]
    fn cover_changes_only_the_cover_palette() {
        let cover = CoverColor::from_rgb(&[220, 60, 30].repeat(64), 8);
        assert!(cover.is_some());
        for appearance in [Appearance::Dark, Appearance::Light, Appearance::Black] {
            let theme = |palette| Theme::with_palette(Platform::MacOs, appearance, palette);
            let green = theme(AccentPalette::Green);
            assert_eq!(green.with_cover(cover).colors, green.colors);
            let auto = theme(AccentPalette::Cover);
            assert_eq!(auto.colors, theme(AccentPalette::Indigo).colors);
            let colored = auto.with_cover(cover);
            assert_ne!(colored.colors, auto.colors);
            assert_eq!(colored.with_cover(None).colors, auto.colors);
        }
    }

    #[test]
    fn appearance_toggles() {
        assert_eq!(Appearance::Dark.toggled(), Appearance::Light);
        assert_eq!(Appearance::Light.toggled(), Appearance::Dark);
    }

    #[test]
    fn only_the_system_mode_follows_the_system() {
        for system in [Appearance::Dark, Appearance::Light] {
            assert_eq!(AppearanceMode::System.resolve(system), system);
            assert_eq!(AppearanceMode::Dark.resolve(system), Appearance::Dark);
            assert_eq!(AppearanceMode::Light.resolve(system), Appearance::Light);
            assert_eq!(AppearanceMode::Black.resolve(system), Appearance::Black);
        }
    }

    #[test]
    fn shortcut_prefix() {
        assert_eq!(Platform::MacOs.shortcut_prefix(), "⌘");
        assert_eq!(Platform::Windows.shortcut_prefix(), "Ctrl+");
    }
}
