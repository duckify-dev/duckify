//! Settings the user changes while Duckify runs: the hooks the views call, each of which
//! also writes the choice to `config.toml`.

use crate::wiring::{soloist_dir, Args};
use duckify_domain::ports::OutputSelector;
use duckify_domain::{Normalization, StorageError};
use duckify_mixer::{EqControl, FadeControl};
use duckify_storage::{
    AccentPalette as ConfigAccentPalette, AppPaths, Backend, Config, ConfigStore, CrossfadeConfig,
    CrossfadeCurve, Theme as ConfigTheme, UiConfig,
};
use duckify_theme::AppearanceMode;
use duckify_views::vm::{EqProfile, EqProfiles, HomeLayout};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

/// Writes a change to `config.toml`. Without it the choice lasts until Duckify is closed,
/// so a failure is only logged; `what` names the setting there.
pub fn save(what: &str, change: impl FnOnce(&mut Config)) {
    if let Err(e) = ConfigStore::system().and_then(|s| s.update(change)) {
        tracing::warn!(error = %e, "{what} not saved");
    }
}

pub fn save_api_key(id: &str) {
    save("API key", |c| {
        c.spotify.web_api_client_id = Some(id.to_string())
    });
}

pub fn save_language(lang: duckify_i18n::Lang) {
    save("language", |c| {
        c.ui.language = Some(lang.code().to_string())
    });
}

pub fn save_appearance(mode: AppearanceMode) {
    save("theme", |c| c.ui.theme = appearance_to_config(mode));
}

pub fn save_accent_palette(palette: duckify_theme::AccentPalette) {
    save("accent palette", |c| {
        c.ui.palette = accent_palette_to_config(palette)
    });
}

pub fn save_home_layout(layout: &HomeLayout) {
    // Only what the user changed: the default may be another one in a later version.
    let (order, hidden) = if *layout == HomeLayout::default() {
        Default::default()
    } else {
        layout.ids()
    };
    save("home sections", |c| {
        c.ui.home_sections = order;
        c.ui.home_hidden = hidden;
    });
}

pub fn save_now_playing_small(small: bool) {
    save("size of now playing", |c| c.ui.now_playing_small = small);
}

pub fn save_liquid_glass(on: bool) {
    save("liquid glass", |c| {
        if cfg!(target_os = "macos") {
            c.ui.liquid_glass_macos = Some(on);
        } else {
            c.ui.liquid_glass = on;
        }
    });
}

/// `None` = never chosen.
pub fn liquid_glass_from_config(ui: &UiConfig) -> Option<bool> {
    if cfg!(target_os = "macos") {
        ui.liquid_glass_macos
    } else {
        Some(ui.liquid_glass)
    }
}

pub fn appearance_from_config(theme: ConfigTheme) -> AppearanceMode {
    match theme {
        ConfigTheme::System => AppearanceMode::System,
        ConfigTheme::Dark => AppearanceMode::Dark,
        ConfigTheme::Light => AppearanceMode::Light,
        ConfigTheme::Black => AppearanceMode::Black,
    }
}

fn appearance_to_config(mode: AppearanceMode) -> ConfigTheme {
    match mode {
        AppearanceMode::System => ConfigTheme::System,
        AppearanceMode::Dark => ConfigTheme::Dark,
        AppearanceMode::Light => ConfigTheme::Light,
        AppearanceMode::Black => ConfigTheme::Black,
    }
}

pub fn accent_palette_from_config(palette: ConfigAccentPalette) -> duckify_theme::AccentPalette {
    use duckify_theme::AccentPalette as T;
    use ConfigAccentPalette as C;
    match palette {
        C::Indigo => T::Indigo,
        C::Green => T::Green,
        C::Red => T::Red,
        C::Teal => T::Teal,
        C::Orange => T::Orange,
        C::Doomsday => T::Doomsday,
        C::Cover => T::Cover,
    }
}

fn accent_palette_to_config(palette: duckify_theme::AccentPalette) -> ConfigAccentPalette {
    use duckify_theme::AccentPalette as T;
    use ConfigAccentPalette as C;
    match palette {
        T::Indigo => C::Indigo,
        T::Green => C::Green,
        T::Red => C::Red,
        T::Teal => C::Teal,
        T::Orange => C::Orange,
        T::Doomsday => C::Doomsday,
        T::Cover => C::Cover,
    }
}

/// Settings' view of the player choice.
pub struct Engine {
    selected: Mutex<Backend>,
    /// A new user has not picked the player yet.
    undecided: AtomicBool,
    normalization: Mutex<Normalization>,
    /// Chosen by the user; `None` = named after the computer.
    connect_name: Mutex<Option<String>>,
    /// Only when this run plays through Soloist.
    soloist: Option<duckify_soloist::SoloistControl>,
    captures: bool,
}

impl Engine {
    pub fn new(cfg: &Config, soloist: Option<&duckify_soloist::Soloist>) -> Self {
        Self {
            selected: Mutex::new(cfg.backend),
            undecided: AtomicBool::new(cfg.ask_player),
            normalization: Mutex::new(cfg.audio.normalization),
            connect_name: Mutex::new(cfg.audio.connect_name.clone()),
            captures: soloist.map_or_else(duckify_soloist::can_capture, |s| s.capture.is_some()),
            soloist: soloist.map(|s| s.control.clone()),
        }
    }

    pub fn soloist(&self) -> Option<&duckify_soloist::SoloistControl> {
        self.soloist.as_ref()
    }

    /// Whether the audio passes through Duckify, so that it can be shaped.
    pub fn audio_passes_through(&self) -> bool {
        self.soloist.is_none() || self.captures
    }
}

impl duckify_views::EngineHook for Engine {
    fn selected(&self) -> bool {
        *self.selected.lock().unwrap_or_else(|p| p.into_inner()) == Backend::Soloist
    }

    fn select(&self, soloist: bool) {
        let backend = if soloist {
            Backend::Soloist
        } else {
            Backend::Librespot
        };
        *self.selected.lock().unwrap_or_else(|p| p.into_inner()) = backend;
        self.undecided.store(false, Ordering::Relaxed);
        save("player choice", |c| {
            c.backend = backend;
            c.ask_player = false;
        });
    }

    fn undecided(&self) -> bool {
        self.undecided.load(Ordering::Relaxed)
    }

    fn normalization(&self) -> Normalization {
        *self.normalization.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn set_normalization(&self, normalization: Normalization) {
        *self.normalization.lock().unwrap_or_else(|p| p.into_inner()) = normalization;
        if let Some(s) = &self.soloist {
            s.set_normalization(normalization);
        }
        save("normalization", |c| c.audio.normalization = normalization);
    }

    fn connect_name(&self) -> String {
        let chosen = self.connect_name.lock().unwrap_or_else(|p| p.into_inner());
        duckify_soloist::device_name(chosen.as_deref())
    }

    fn default_connect_name(&self) -> String {
        duckify_soloist::device_name(None)
    }

    fn set_connect_name(&self, name: &str) {
        let name = duckify_soloist::device_name(Some(name));
        let chosen = Some(name.clone()).filter(|n| *n != self.default_connect_name());
        *self.connect_name.lock().unwrap_or_else(|p| p.into_inner()) = chosen.clone();
        if let Some(s) = &self.soloist {
            s.set_name(name);
        }
        save("device name", |c| c.audio.connect_name = chosen);
    }

    fn status(&self) -> Option<duckify_views::EngineStatus> {
        use duckify_soloist::Status as S;
        use duckify_views::EngineStatus as E;
        let soloist = self.soloist.as_ref()?;
        Some(match soloist.status() {
            S::NeedsKey => E::NeedsKey,
            S::Downloading => E::Downloading,
            S::Starting => E::Starting,
            S::Connecting => E::Connecting,
            S::Pairing => E::Pairing(soloist.name()),
            S::Ready => E::Ready,
            S::Failed(e) => E::Failed(e),
        })
    }

    fn captures_audio(&self) -> bool {
        self.captures
    }

    fn key_saved(&self) -> bool {
        AppPaths::system().is_ok_and(|p| duckify_soloist::has_key(&soloist_dir(&p)))
    }

    fn set_key(&self, key: &str) -> bool {
        let key = key.trim();
        if let Some(s) = self
            .soloist
            .as_ref()
            .filter(|_| duckify_soloist::valid_key(key))
        {
            s.set_key(key.to_owned());
            return true;
        }
        false
    }

    fn retry(&self) {
        if let Some(s) = &self.soloist {
            s.retry();
        }
    }
}

/// Device switch that also remembers the choice in `config.toml`.
pub struct SavedOutput<T>(pub T);

impl<T: OutputSelector> OutputSelector for SavedOutput<T> {
    fn devices(&self) -> Vec<String> {
        self.0.devices()
    }

    fn current(&self) -> Option<String> {
        self.0.current()
    }

    fn system_default(&self) -> Option<String> {
        self.0.system_default()
    }

    fn selected(&self) -> Option<String> {
        self.0.selected()
    }

    fn select(&self, device: Option<String>) {
        self.0.select(device.clone());
        save("output device", |c| c.audio.device = device);
    }
}

/// Equalizer settings from `config.toml`, shared by the mixer and Settings.
pub fn eq_control(cfg: &Config) -> EqControl {
    let eq = EqControl::default();
    for (i, g) in cfg
        .audio
        .eq_gains
        .iter()
        .take(duckify_mixer::EQ_BANDS.len())
        .enumerate()
    {
        eq.set_gain(i, *g);
    }
    eq.set_enabled(cfg.audio.eq_enabled);
    eq
}

/// The user's equalizer profiles from `config.toml`, each with a gain for every band.
fn eq_profiles(cfg: &Config) -> EqProfiles {
    let mut profiles = EqProfiles::default();
    for p in &cfg.audio.eq_profiles {
        // A file edited by hand can hold anything.
        if p.name.trim().is_empty() || profiles.get(&p.name).is_some() {
            continue;
        }
        let max = duckify_mixer::EQ_MAX_DB;
        let mut gains = p.gains.clone();
        gains.resize(duckify_mixer::EQ_BANDS.len(), 0.0);
        for g in &mut gains {
            *g = if g.is_finite() {
                g.clamp(-max, max)
            } else {
                0.0
            };
        }
        let name = p.name.clone();
        profiles.list.push(EqProfile { name, gains });
    }
    profiles.selected = cfg.audio.eq_profile.clone();
    profiles
}

/// Settings' view of the equalizer; `save` writes `config.toml`.
pub struct EqHook {
    control: EqControl,
    profiles: Mutex<EqProfiles>,
}

impl EqHook {
    pub fn new(control: EqControl) -> Self {
        let cfg = ConfigStore::system().and_then(|s| s.load());
        let profiles = Mutex::new(cfg.map(|c| eq_profiles(&c)).unwrap_or_default());
        Self { control, profiles }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, EqProfiles> {
        self.profiles.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Writes the bands and the choice, and the profiles only if they are given.
    fn write(
        &self,
        selected: Option<String>,
        list: Option<&[EqProfile]>,
    ) -> Result<(), StorageError> {
        let (on, gains) = (self.control.enabled(), self.control.gains().to_vec());
        let flat = gains.iter().all(|g| *g == 0.0);
        ConfigStore::system()?.update(|c| {
            c.audio.eq_enabled = on;
            c.audio.eq_gains = if flat { Vec::new() } else { gains };
            c.audio.eq_profile = selected;
            if let Some(list) = list {
                let saved = list.iter().map(|p| duckify_storage::EqProfile {
                    name: p.name.clone(),
                    gains: p.gains.clone(),
                });
                c.audio.eq_profiles = saved.collect();
            }
        })?;
        Ok(())
    }
}

impl duckify_views::EqualizerHook for EqHook {
    fn bands(&self) -> Vec<f32> {
        duckify_mixer::EQ_BANDS.to_vec()
    }
    fn max_db(&self) -> f32 {
        duckify_mixer::EQ_MAX_DB
    }
    fn enabled(&self) -> bool {
        self.control.enabled()
    }
    fn set_enabled(&self, on: bool) {
        self.control.set_enabled(on);
        self.save();
    }
    fn gains(&self) -> Vec<f32> {
        self.control.gains().to_vec()
    }
    fn set_gain(&self, band: usize, db: f32) {
        self.control.set_gain(band, db);
    }
    fn profiles(&self) -> EqProfiles {
        self.lock().clone()
    }
    fn select_profile(&self, name: Option<String>) {
        self.lock().selected = name;
    }
    fn set_profiles(&self, profiles: EqProfiles) -> Result<(), String> {
        self.write(profiles.selected.clone(), Some(&profiles.list))
            .map_err(|e| e.to_string())?;
        *self.lock() = profiles;
        Ok(())
    }
    fn save(&self) {
        let selected = self.lock().selected.clone();
        if let Err(e) = self.write(selected, None) {
            tracing::warn!(error = %e, "equalizer not saved");
        }
    }
}

/// Offered when crossfade is turned on for the first time.
const DEFAULT_CROSSFADE: Duration = Duration::from_secs(5);

/// Crossfade from `config.toml`, shared by the player and Settings; `--crossfade`
/// has priority.
pub fn fade_control(args: &Args, cfg: &Config) -> FadeControl {
    if let Some(d) = args.crossfade {
        return FadeControl::new(!d.is_zero(), d);
    }
    let saved = Duration::from_secs_f32(cfg.crossfade.seconds);
    let duration = if saved.is_zero() {
        DEFAULT_CROSSFADE
    } else {
        saved
    };
    let fade = FadeControl::new(cfg.crossfade.active(), duration);
    fade.set_smart(cfg.crossfade.smart);
    fade
}

/// Settings' view of crossfade; every change is written to `config.toml`.
pub struct FadeHook(pub FadeControl);

impl FadeHook {
    fn save(&self) {
        let (on, seconds) = (self.0.enabled(), self.0.duration().as_secs_f32());
        let smart = self.0.smart();
        save("crossfade", |c| {
            c.crossfade.enabled = on;
            c.crossfade.smart = smart;
            c.crossfade.seconds = seconds;
            // `none` in the file is another way to say "off".
            if on && c.crossfade.curve == CrossfadeCurve::None {
                c.crossfade.curve = CrossfadeCurve::default();
            }
        });
    }
}

impl duckify_views::CrossfadeHook for FadeHook {
    fn enabled(&self) -> bool {
        self.0.enabled()
    }

    fn set_enabled(&self, on: bool) {
        if on && self.0.duration().is_zero() {
            self.0.set_duration(DEFAULT_CROSSFADE);
        }
        self.0.set_enabled(on);
        self.save();
    }

    fn smart(&self) -> bool {
        self.0.smart()
    }

    fn set_smart(&self, on: bool) {
        self.0.set_smart(on);
        self.save();
    }

    fn seconds(&self) -> u32 {
        (self.0.duration().as_secs_f32().round() as u32).clamp(1, self.max_seconds())
    }

    fn set_seconds(&self, seconds: u32) {
        let duration = Duration::from_secs(u64::from(seconds.clamp(1, self.max_seconds())));
        // A drag reports every pixel; only a new value is worth a write.
        if duration != self.0.duration() {
            self.0.set_duration(duration);
            self.save();
        }
    }

    fn max_seconds(&self) -> u32 {
        CrossfadeConfig::MAX_SECONDS as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whoever had the old Bass boost must land on the one Settings offers.
    #[test]
    fn bass_boost_is_the_same_everywhere() {
        let offered = duckify_views::vm::EQ_PRESETS;
        let (_, gains) = offered.iter().find(|(key, _)| *key == "eq.bass").unwrap();
        assert_eq!(*gains, duckify_storage::BASS_BOOST);
    }

    #[test]
    fn profiles_edited_by_hand_are_made_usable() {
        let mut cfg = Config::default();
        let profile = |name: &str, gains: &[f32]| duckify_storage::EqProfile {
            name: name.into(),
            gains: gains.to_vec(),
        };
        cfg.audio.eq_profiles = vec![
            profile("a", &[99.0, f32::NAN]),
            profile("a", &[1.0]),
            profile(" ", &[1.0]),
            profile("b", &[1.0; 20]),
        ];
        let p = eq_profiles(&cfg);
        assert_eq!(p.list.len(), 2);
        assert_eq!(p.list[0].gains[..3], [12.0, 0.0, 0.0]);
        assert!(p.list.iter().all(|p| p.gains.len() == 10));
    }
}
