//! Podešavanja, podeljena na grupe: svaka je naslov i kartica sa redovima.

use super::section_label;
use crate::shell_vm::{Dropdown, ShellVm};
use crate::vm::Route;
use crate::vm::{AccountAction, SettingsVm};
use duckify_components::{Icon, IconName, PillButton, PillStyle, Spinner};
use duckify_i18n::{t as t_, Lang};
use duckify_theme::{AccentPalette, AppearanceMode, Theme};
use gpui::{
    anchored, deferred, div, point, prelude::*, px, relative, Animation, AnimationExt, AnyElement,
    App, BoxShadow, Context, Div, Entity, FontWeight, Hsla, MouseButton, Pixels, SharedString,
    Stateful, Window,
};
use std::rc::Rc;
use std::sync::Arc;

/// Card with the rows of one group.
pub(super) fn rows(t: &Theme) -> Div {
    let m = &t.metrics;
    div()
        .flex()
        .flex_col()
        .p(m.space_3)
        .rounded(m.radius_xl)
        .bg(t.colors.card)
        .border(t.panel_border())
        .border_color(t.colors.card_border)
}

/// [`rows`] with a thin line between one and the next.
pub(super) struct Card {
    card: Div,
    line: Hsla,
    inset: Pixels,
    empty: bool,
}

impl Card {
    pub fn new(t: &Theme) -> Self {
        Self {
            card: rows(t),
            line: t.colors.separator,
            inset: t.metrics.space_3,
            empty: true,
        }
    }

    pub fn row(mut self, row: impl IntoElement) -> Self {
        if !self.empty {
            let line = div().flex_none().h(px(1.)).mx(self.inset).my(px(3.));
            self.card = self.card.child(line.bg(self.line));
        }
        self.card = self.card.child(row);
        self.empty = false;
        self
    }

    /// For rows that are not always there.
    pub fn rows<R: IntoElement>(self, rows: impl IntoIterator<Item = R>) -> Self {
        rows.into_iter().fold(self, Self::row)
    }

    pub fn finish(self) -> Div {
        self.card
    }
}

/// Named group of settings; `rows` is its card.
pub(super) fn group(t: &Theme, title: String, rows: Div) -> Div {
    let m = &t.metrics;
    div()
        .flex()
        .flex_col()
        .gap(m.space_3)
        // In line with the text in the card.
        .child(section_label(t, title).px(m.space_3 * 2.))
        .child(rows)
}

/// Height of a row with one line of text.
pub(super) fn row_height(t: &Theme) -> Pixels {
    t.metrics.pill_height + px(4.)
}

pub(super) fn row(t: &Theme, label: &str, value: impl IntoElement) -> Div {
    let (c, m) = (t.colors, t.metrics.clone());
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap(m.space_4)
        .h(row_height(t))
        .px(m.space_3)
        .text_size(m.text_base)
        .child(div().text_color(c.text).child(label.to_string()))
        .child(value)
}

/// A row with a short line under its name, for what the name cannot say: a limit, a
/// consequence, or what went wrong.
pub(super) fn row_with_hint(t: &Theme, label: &str, hint: String, value: impl IntoElement) -> Div {
    let (c, m) = (t.colors, t.metrics.clone());
    div()
        .flex()
        // In a narrow window wide buttons go under the text instead of squeezing it.
        .flex_wrap()
        .items_center()
        .gap_x(m.space_6)
        .gap_y(m.space_3)
        .min_h(row_height(t))
        .px(m.space_3)
        .py(m.space_2 + m.space_1)
        .child(
            div()
                .flex_1()
                .flex_basis(px(200.))
                .min_w(Pixels::ZERO)
                .child(
                    div()
                        .text_size(m.text_base)
                        .text_color(c.text)
                        .child(label.to_string()),
                )
                .child(
                    div()
                        .text_size(m.text_xs)
                        .line_height(relative(1.35))
                        .text_color(c.text_muted)
                        .whitespace_normal()
                        .child(hint),
                ),
        )
        .child(
            div()
                .flex_none()
                .ml_auto()
                .text_size(m.text_base)
                .child(value),
        )
}

/// Row that opens a screen of its own, with the current choice next to the arrow.
pub(super) fn nav_row(
    id: &'static str,
    label: &str,
    value: Option<String>,
    route: Route,
    shell: &Entity<ShellVm>,
    t: &Theme,
) -> impl IntoElement {
    let (c, m) = (t.colors, t.metrics.clone());
    let shell = shell.clone();
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_between()
        .gap(m.space_4)
        .px(m.space_3)
        .h(row_height(t))
        .rounded(m.radius_lg)
        .text_size(m.text_base)
        .focusable()
        .focus(|style| style.bg(c.hover))
        .cursor_pointer()
        .hover(|d| d.bg(c.hover))
        .child(div().text_color(c.text).child(label.to_string()))
        .child(
            div()
                .flex()
                .items_center()
                .gap(m.space_2)
                .when_some(value, |d, value| {
                    d.child(
                        div()
                            .text_size(m.text_small)
                            .text_color(c.text_muted)
                            .child(value),
                    )
                })
                .child(
                    Icon::new(IconName::ChevronRight)
                        .size(m.icon_sm)
                        .color(c.text_muted),
                ),
        )
        .on_click(move |_, _, cx| shell.update(cx, |s, cx| s.navigate(route.clone(), cx)))
}

/// One of the choices that stand side by side on a settings screen.
pub(super) fn choice_card(
    t: &Theme,
    id: &'static str,
    title: String,
    about: String,
    chosen: bool,
) -> Stateful<Div> {
    let (c, m) = (t.colors, t.metrics.clone());
    div()
        .id(id)
        .flex()
        .flex_1()
        .min_w(px(0.))
        .flex_col()
        .gap(m.space_1)
        .px(m.space_6)
        .py(m.space_4)
        .rounded(m.radius_xl)
        .border_1()
        .border_color(if chosen { c.accent } else { c.separator })
        .cursor_pointer()
        .map(|d| {
            if chosen {
                d.bg(c.selected)
            } else {
                d.hover(|s| s.bg(c.hover))
            }
        })
        .child(
            div()
                .text_size(m.text_base)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(if chosen { c.accent_text } else { c.text })
                .child(title),
        )
        .child(
            div()
                .text_size(m.text_small)
                .text_color(c.text_muted)
                .child(about),
        )
}

/// Card that holds the controls of a settings screen.
pub(super) fn panel(t: &Theme) -> Div {
    let m = &t.metrics;
    div()
        .flex()
        .flex_col()
        .gap(m.space_4)
        .p(m.space_6)
        .rounded(m.radius_xl)
        .bg(t.colors.card)
        .border(t.panel_border())
        .border_color(t.colors.card_border)
}

/// Right side of the account row: what can be done now, one clear step at a time.
fn account_action(action: &AccountAction, shell: &Entity<ShellVm>, t: &Theme) -> Div {
    let m = t.metrics.clone();
    let pill = |id: &'static str, label: String, f: fn(&mut ShellVm, &mut Context<ShellVm>)| {
        let shell = shell.clone();
        PillButton::new(id, label)
            .compact()
            .on_click(move |_, cx| shell.update(cx, f))
    };
    let warning = || {
        Icon::new(IconName::Warning)
            .size(m.icon_sm)
            .color(t.colors.danger)
    };
    let login = |label| pill("login", label, |s, _| s.app().login()).style(PillStyle::Primary);
    let d = div().flex().items_center().gap(m.space_3);
    match action {
        AccountAction::LogIn => d.child(login(t_("settings.login"))),
        AccountAction::Cancel => d
            .child(Spinner::new("account-busy").size(m.icon_sm))
            .child(pill("login-cancel", t_("auth.cancel"), |s, _| {
                s.app().cancel_login()
            })),
        AccountAction::LogOut => d.child(pill("logout", t_("settings.logout"), |s, cx| {
            s.ask_logout(cx)
        })),
        AccountAction::Wait => d.child(Spinner::new("account-busy").size(m.icon_sm)),
        AccountAction::RetryLogin(label) => d.child(warning()).child(login(label.clone())),
        AccountAction::RetryLogout => d
            .child(warning())
            .child(pill("logout-retry", t_("auth.retry"), |s, _| {
                s.app().logout()
            }))
            .child(login(t_("settings.login"))),
    }
}

/// Height of a choice in a dropdown.
const OPTION: Pixels = px(30.);

/// A setting with a few fixed choices, shown as a dropdown.
pub(super) struct Choice<T> {
    pub which: Dropdown,
    pub options: Vec<(T, String)>,
    pub chosen: T,
    /// The text of the closed dropdown, when it is not the chosen option.
    pub shown: Option<String>,
}

impl<T: Copy + PartialEq + 'static> Choice<T> {
    pub fn new(
        which: Dropdown,
        options: impl IntoIterator<Item = T>,
        label: impl Fn(T) -> String,
        chosen: T,
    ) -> Self {
        Self {
            which,
            options: options.into_iter().map(|o| (o, label(o))).collect(),
            chosen,
            shown: None,
        }
    }

    /// `open` is the dropdown that is open now. A pick closes it.
    pub fn render(
        self,
        open: Option<Dropdown>,
        shell: &Entity<ShellVm>,
        t: &Theme,
        on_pick: impl Fn(T, &mut ShellVm, &mut Context<ShellVm>) + 'static,
    ) -> Div {
        let which = self.which;
        let (values, labels): (Vec<T>, Vec<String>) = self.options.into_iter().unzip();
        let index = values.iter().position(|v| *v == self.chosen);
        let index = index.unwrap_or_default();
        let shown = self.shown.or_else(|| labels.get(index).cloned());
        let (toggle, pick) = (shell.clone(), shell.clone());
        settings_dropdown(
            which.id(),
            shown.unwrap_or_default(),
            labels,
            index,
            open == Some(which),
            t,
            move |open, _, cx| toggle.update(cx, |s, cx| s.set_dropdown(which, open, cx)),
            move |index, _, cx| {
                pick.update(cx, |s, cx| {
                    s.set_dropdown(which, false, cx);
                    if let Some(value) = values.get(index) {
                        on_pick(*value, s, cx);
                    }
                })
            },
        )
    }
}

#[allow(clippy::too_many_arguments)]
fn settings_dropdown(
    id: &'static str,
    selected: String,
    options: Vec<String>,
    selected_index: usize,
    open: bool,
    t: &Theme,
    on_toggle: impl Fn(bool, &mut Window, &mut App) + 'static,
    on_select: impl Fn(usize, &mut Window, &mut App) + 'static,
) -> Div {
    let (c, m) = (t.colors, t.metrics.clone());
    let on_toggle = Rc::new(on_toggle);
    let on_select = Rc::new(on_select);
    let toggle = on_toggle.clone();
    let outside = on_toggle.clone();
    let trigger = div()
        .id(format!("{id}-trigger"))
        .flex()
        .items_center()
        .gap(m.space_2)
        .min_w(px(160.))
        .h(m.pill_height)
        .justify_between()
        .pl(m.space_4)
        .pr(m.space_3)
        .py(m.space_1)
        .rounded(m.control_radius(m.pill_height))
        .border_1()
        .border_color(if open { c.accent } else { c.separator })
        .bg(c.hover)
        .cursor_pointer()
        .text_color(c.text)
        .text_size(m.text_small)
        .child(selected)
        .child(Icon::new(IconName::ChevronDown).size(m.icon_sm))
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            toggle(!open, window, cx)
        });
    let menu = div()
        .id(format!("{id}-menu"))
        .mt(m.space_1)
        .min_w(px(160.))
        .p(m.space_2)
        .rounded(m.control_radius(OPTION) + m.space_2)
        .border_1()
        .border_color(c.separator)
        .bg(c.window_bg)
        .on_mouse_down_out(move |_, window, cx| outside(false, window, cx))
        .shadow(vec![BoxShadow {
            color: c.bar_shadow,
            offset: point(px(0.), px(4.)),
            blur_radius: px(12.),
            spread_radius: px(0.),
            inset: false,
        }])
        .occlude()
        .children(options.into_iter().enumerate().map(|(index, label)| {
            let select = on_select.clone();
            div()
                .id(format!("{id}-option-{index}"))
                .px(m.space_3)
                .h(OPTION)
                .flex()
                .items_center()
                .rounded(m.control_radius(OPTION))
                .text_size(m.text_small)
                .when(index == selected_index, |d| {
                    d.bg(c.selected)
                        .text_color(c.accent_text)
                        .font_weight(FontWeight::SEMIBOLD)
                })
                .when(index != selected_index, |d| d.text_color(c.text))
                .cursor_pointer()
                .hover(|d| d.bg(c.hover))
                .child(label)
                .on_click(move |_, window, cx| select(index, window, cx))
        }))
        .with_animation(
            SharedString::from(format!("settings-dropdown-{id}")),
            Animation::new(std::time::Duration::from_millis(140))
                .with_easing(gpui::ease_out_quint()),
            |d, progress| d.opacity(progress).top(px(-4. * (1. - progress))),
        );
    div().flex().flex_col().child(trigger).when(open, |d| {
        d.child(
            deferred(
                anchored()
                    .offset(point(px(0.), m.pill_height + m.space_1))
                    .snap_to_window()
                    // Keeps the list above the player bar: glass there would lie over it.
                    .child(div().pb(m.bar_clearance()).child(menu)),
            )
            .with_priority(1),
        )
    })
}

/// What Settings shows besides [`SettingsVm`]. A part this copy of Duckify does not have
/// is absent, and its row is not shown.
pub struct Parts {
    /// The dropdown that is open.
    pub open: Option<Dropdown>,
    /// What to say about the user's API key, if there has to be one.
    pub api_key: Option<String>,
    /// The cache folder and its size, once measured.
    pub cache: Option<(std::path::PathBuf, Option<u64>)>,
    pub equalizer: bool,
    pub crossfade: Option<Arc<dyn crate::CrossfadeHook>>,
    pub engine: Option<Arc<dyn crate::EngineHook>>,
    pub engine_mark: super::soloist_setup::Mark,
    pub proxy: Option<Arc<dyn crate::ProxyHook>>,
    pub updates: Option<Arc<dyn crate::UpdateHook>>,
    pub autostart: Option<Arc<dyn crate::AutostartHook>>,
    pub listenbrainz: Option<Arc<dyn crate::ListenBrainzHook>>,
}

fn theme_choice(chosen: AppearanceMode) -> Choice<AppearanceMode> {
    let modes = [
        AppearanceMode::System,
        AppearanceMode::Dark,
        AppearanceMode::Light,
        AppearanceMode::Black,
    ];
    let label = |mode| {
        t_(match mode {
            AppearanceMode::System => "settings.theme_system",
            AppearanceMode::Dark => "settings.theme_dark",
            AppearanceMode::Light => "settings.theme_light",
            AppearanceMode::Black => "settings.theme_black",
        })
    };
    Choice::new(Dropdown::Theme, modes, label, chosen)
}

fn palette_choice(chosen: AccentPalette) -> Choice<AccentPalette> {
    let palettes = [
        AccentPalette::Cover,
        AccentPalette::Indigo,
        AccentPalette::Green,
        AccentPalette::Red,
        AccentPalette::Teal,
        AccentPalette::Orange,
        AccentPalette::Doomsday,
    ];
    let label = |palette| {
        t_(match palette {
            AccentPalette::Cover => "settings.palette_cover",
            AccentPalette::Indigo => "settings.palette_indigo",
            AccentPalette::Green => "settings.palette_green",
            AccentPalette::Red => "settings.palette_red",
            AccentPalette::Teal => "settings.palette_teal",
            AccentPalette::Orange => "settings.palette_orange",
            AccentPalette::Doomsday => "settings.palette_doomsday",
        })
    };
    Choice::new(Dropdown::Palette, palettes, label, chosen)
}

fn language_choice(chosen: Lang) -> Choice<Lang> {
    let label = |lang: Lang| lang.native_name().to_string();
    Choice::new(Dropdown::Language, Lang::ALL.iter().copied(), label, chosen)
}

pub fn render(vm: &SettingsVm, parts: Parts, shell: &Entity<ShellVm>, t: &Theme) -> AnyElement {
    let Parts {
        open,
        api_key,
        cache,
        equalizer,
        crossfade,
        engine,
        engine_mark,
        proxy,
        updates,
        autostart,
        listenbrainz,
    } = parts;
    let (c, m) = (t.colors, t.metrics.clone());
    let muted = |s: String| div().text_color(c.text_muted).child(s);

    let account_action = account_action(&vm.action, shell, t);
    let theme_select = theme_choice(vm.appearance)
        .render(open, shell, t, |mode, s, cx| s.set_appearance(mode, cx));
    let palette_select =
        palette_choice(vm.accent_palette).render(open, shell, t, |palette, s, cx| {
            s.set_accent_palette(palette, cx)
        });
    let lang_select =
        language_choice(duckify_i18n::lang())
            .render(open, shell, t, |lang, s, cx| s.set_language(lang, cx));

    let account = Card::new(t).row(row(
        t,
        &vm.account,
        div()
            .flex()
            .items_center()
            .gap(m.space_3)
            .when_some(vm.premium, |d, p| {
                d.child(
                    muted(t_(if p {
                        "settings.premium"
                    } else {
                        "settings.free"
                    }))
                    .text_size(m.text_small),
                )
            })
            .child(account_action),
    ));
    let account = account.rows(api_key.map(|key| {
        let shell = shell.clone();
        let change = PillButton::new("api-key-change", t_("api_key.change"))
            .compact()
            .on_click(move |_, cx| shell.update(cx, |s, cx| s.open_api_key(cx)));
        let value = div()
            .flex()
            .items_center()
            .gap(m.space_3)
            .child(muted(key).text_size(m.text_small))
            .child(change);
        row(t, &t_("api_key.name"), value)
    }));
    let general = Card::new(t)
        .row(row(t, &t_("settings.language"), lang_select))
        .rows(autostart.map(|a| super::autostart::entry(&a, t)))
        .row(super::shortcuts::entry(shell, t));
    let appearance = Card::new(t)
        .row(row(t, &t_("settings.theme"), theme_select))
        .row(row(t, &t_("settings.color_palette"), palette_select))
        .row(super::home_layout::entry(shell, t));
    let playback = Card::new(t)
        .row(row(
            t,
            &t_("settings.output_device"),
            muted(vm.device.clone()).text_size(m.text_small),
        ))
        .rows(equalizer.then(|| {
            nav_row(
                "settings-equalizer",
                &t_("settings.equalizer"),
                None,
                Route::SettingsEqualizer,
                shell,
                t,
            )
        }))
        .row(super::crossfade::entry(crossfade.as_ref(), shell, t))
        .row(super::sleep_timer::entry(vm.sleep, open, shell, t));
    let network_title = if proxy.is_some() {
        "settings.network_storage"
    } else {
        "settings.storage"
    };
    let network = Card::new(t)
        .rows(proxy.map(|proxy| super::proxy::entry(&proxy, shell, t)))
        .row(cache_row(cache, shell, t));

    div()
        .flex()
        .flex_col()
        .p(m.space_8)
        .max_w(gpui::px(720.))
        .gap(m.space_6)
        .child(
            div()
                .text_size(m.text_display * 0.7)
                .font_weight(FontWeight::BOLD)
                .text_color(c.text)
                .child(t_("settings.title")),
        )
        .child(group(t, t_("settings.account"), account.finish()))
        .child(group(t, t_("settings.general"), general.finish()))
        .child(group(t, t_("settings.appearance"), appearance.finish()))
        .child(group(t, t_("settings.playback"), playback.finish()))
        .when_some(engine, |d, engine| {
            d.child(
                super::engine::render(&engine, shell, t, engine_mark.strength, open)
                    .id("settings-engine")
                    .anchor_scroll(Some(engine_mark.anchor)),
            )
        })
        .children(listenbrainz.map(|l| super::listenbrainz::render(&l, shell, t)))
        .child(group(t, t_(network_title), network.finish()))
        // Stays last: "About Duckify" in the menu scrolls to the end.
        .child(super::about::render(updates.as_ref(), shell, t))
        .into_any_element()
}

/// How much is kept on the disk. The folder itself is a click away.
fn cache_row(
    cache: Option<(std::path::PathBuf, Option<u64>)>,
    shell: &Entity<ShellVm>,
    t: &Theme,
) -> Div {
    let title = t_("settings.cache");
    let Some((dir, bytes)) = cache else {
        let value = div()
            .text_color(t.colors.text_muted)
            .child(t_("settings.cache_unavailable"));
        return row(t, &title, value);
    };
    // Still being measured.
    let size = bytes.map_or_else(|| "…".into(), format_size);
    let clear = shell.clone();
    let buttons = div()
        .flex()
        .gap(t.metrics.space_3)
        .child(
            PillButton::new("cache-open", t_("settings.open_folder"))
                .compact()
                .on_click(move |_, cx| {
                    let _ = std::fs::create_dir_all(&dir);
                    cx.open_with_system(&dir);
                }),
        )
        .child(
            PillButton::new("cache-clear", t_("settings.clear_cache"))
                .compact()
                .on_click(move |_, cx| clear.update(cx, |s, cx| s.clear_cache(cx))),
        );
    row_with_hint(t, &title, size, buttons)
}

fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut size = bytes as f64;
    let mut unit = 0;
    while size >= 1024.0 && unit < UNITS.len() - 1 {
        size /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} {}", UNITS[unit])
    } else {
        format!("{size:.1} {}", UNITS[unit])
    }
}
