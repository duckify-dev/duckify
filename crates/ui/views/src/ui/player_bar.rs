//! Donja traka (jedan red, providna, lebdi iznad sadržaja). Kontrole su u sredini, levo i desno
//! su jednako široki, a napredak ima ograničenu širinu.

use super::{hover_name, links, mini_player};
use crate::shell_vm::{Named, ShellVm};
use crate::vm::NowPlayingVm;
use duckify_app::{AppHandle, RepeatMode, ShuffleMode};
use duckify_components::{Cover, Icon, IconButton, IconName, ThinSlider, SPOTIFY_ICON_PATH};
use duckify_theme::{Appearance, PlatformChrome, Theme};
use gpui::{
    div, point, prelude::*, px, relative, svg, App, BoxShadow, Div, Entity, FontWeight, Hsla,
    MouseButton, Pixels, Stateful,
};

/// Use the lower half of the fader for more practical listening levels.
fn volume_from_slider(position: f32) -> f32 {
    position.clamp(0.0, 1.0).powi(2)
}

fn slider_from_volume(volume: f32) -> f32 {
    volume.clamp(0.0, 1.0).sqrt()
}

/// What the bar is drawn on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Surface {
    /// Its own background, at the bottom of the content. `frosted`: on glass that shows
    /// what is behind it, blurred.
    Painted { frosted: bool },
    /// Liquid Glass of macOS, in a window that is exactly as large as the bar.
    #[cfg(target_os = "macos")]
    Glass,
}

impl Surface {
    /// The bar has a window of its own.
    fn is_glass(self) -> bool {
        !matches!(self, Self::Painted { .. })
    }

    /// Covers show through the bar, so what is on it needs stronger colors.
    fn shows_through(self) -> bool {
        !matches!(self, Self::Painted { frosted: false })
    }
}

/// Height of the quality badge.
const BADGE: Pixels = px(24.);

/// Oznaka kvaliteta (npr. „Ogg Vorbis · 320 kbps“).
fn quality_badge(q: String, t: &Theme) -> Div {
    let (c, m) = (t.colors, t.metrics.clone());
    div()
        .flex_none()
        .px(m.space_2 + m.space_1)
        .h(BADGE)
        .flex()
        .items_center()
        .rounded(m.control_radius(BADGE))
        .border_1()
        .border_color(c.separator)
        .text_size(m.text_xs)
        .font_weight(FontWeight::MEDIUM)
        .text_color(c.text_muted)
        .whitespace_nowrap()
        .child(q)
}

/// The badge that shows above an icon while the pointer is over it.
fn hover_badge(text: String, t: &Theme) -> Div {
    let c = t.colors;
    quality_badge(text, t).bg(c.bar).shadow(vec![BoxShadow {
        color: c.bar_shadow,
        offset: point(px(0.), px(2.)),
        blur_radius: px(8.),
        spread_radius: px(0.),
        inset: false,
    }])
}

/// How far above the bottom of an icon its badge is. On glass it has to stay in the bar,
/// because the window of the controls ends there.
fn badge_above(icon: Pixels, gap: Pixels, surface: Surface, t: &Theme) -> Pixels {
    let above = icon + gap;
    if surface.is_glass() {
        above.min((t.metrics.bar_height + icon) / 2. - BADGE - px(1.))
    } else {
        above
    }
}

/// U uskom prozoru: mala ikonica, a kvalitet iskače iznad nje na prelaz mišem.
fn quality_icon(
    q: String,
    surface: Surface,
    shell: &Entity<ShellVm>,
    t: &Theme,
    cx: &App,
) -> Stateful<Div> {
    let m = t.metrics.clone();
    let group = "bar-quality";
    let icon = div()
        .id(group)
        .group(group)
        .relative()
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .size(m.bar_button)
        .rounded(m.control_radius(m.bar_button))
        .child(
            Icon::new(IconName::Quality)
                .size(m.icon_md)
                .color(t.colors.text_muted),
        )
        .child(
            div()
                .absolute()
                .bottom(badge_above(m.bar_button, m.space_2, surface, t))
                .right_0()
                .invisible()
                .group_hover(group, |s| s.visible())
                .children(hover_name::shown(&Named::Quality, shell, cx, || {
                    hover_badge(q, t)
                })),
        );
    hover_name::watch(icon, Named::Quality, shell)
}

/// Spotify guidelines: the icon is at least 21 px, with clear space of half its height.
const SPOTIFY_ICON_SIZE: f32 = 21.;

/// Content attribution: the official Spotify icon, monochrome (white on dark,
/// black on light), with a "Spotify" tooltip on hover.
fn spotify_mark(surface: Surface, shell: &Entity<ShellVm>, t: &Theme, cx: &App) -> Stateful<Div> {
    let m = t.metrics.clone();
    let group = "bar-spotify";
    let color = match t.appearance {
        Appearance::Dark | Appearance::Black => Hsla::white(),
        Appearance::Light => Hsla::black(),
    };
    let icon = div()
        .id(group)
        .group(group)
        .relative()
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .px(px(SPOTIFY_ICON_SIZE / 2.))
        .child(
            svg()
                .path(SPOTIFY_ICON_PATH)
                .size(px(SPOTIFY_ICON_SIZE))
                .flex_none()
                .text_color(color),
        )
        .child(
            div()
                .absolute()
                .bottom(badge_above(px(SPOTIFY_ICON_SIZE), m.space_3, surface, t))
                .right_0()
                .invisible()
                .group_hover(group, |s| s.visible())
                .children(hover_name::shown(&Named::Spotify, shell, cx, || {
                    hover_badge("Spotify".into(), t)
                })),
        );
    hover_name::watch(icon, Named::Spotify, shell)
}

/// Devices button next to the volume: opens the devices panel on the right.
/// `active`: the panel is open or another device plays.
fn devices_button(shell: &Entity<ShellVm>, active: bool, t: &Theme) -> impl IntoElement {
    let (c, m) = (t.colors, t.metrics.clone());
    let toggle = shell.clone();
    div().flex_none().child(
        IconButton::new("bar-devices", IconName::Devices)
            .size(m.bar_button)
            .icon_size(m.bar_icon)
            .color(c.text_muted)
            .pressed(active)
            .on_click(move |_, cx| toggle.update(cx, |s, cx| s.toggle_devices(cx))),
    )
}

/// "Playing on iPhone" under the artists; a click opens the Connect devices.
fn playing_on_line(text: String, shell: &Entity<ShellVm>, t: &Theme) -> impl IntoElement {
    let (c, m) = (t.colors, t.metrics.clone());
    let open = shell.clone();
    // The outer div fills the line, the inner one is only as wide as the text.
    div().flex().min_w(Pixels::ZERO).child(
        div()
            .id("bar-playing-on")
            .flex()
            .min_w(Pixels::ZERO)
            .items_center()
            .gap(m.space_1)
            .text_size(px(12.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(c.accent_text)
            .cursor_pointer()
            .hover(|s| s.underline())
            .on_click(move |_, _, cx| open.update(cx, |s, cx| s.show_connect_devices(cx)))
            .child(
                Icon::new(IconName::Devices)
                    .size(px(12.))
                    .color(c.accent_text),
            )
            .child(div().min_w(Pixels::ZERO).truncate().child(text)),
    )
}

/// Najmanja širina trake na kojoj se prikazuje kvalitet zvuka.
const QUALITY_MIN_BAR_WIDTH: f32 = 1236.;

/// Procena širine oznake kvaliteta (prikazuje se samo u širokom prozoru).
const QUALITY_BADGE_WIDTH: f32 = 160.;
/// Najmanja širina linije napretka.
const PROGRESS_MIN_WIDTH: f32 = 64.;
/// Najmanja širina naslova i izvođača (dalje se skraćuju sa „…“).
const TITLE_MIN_WIDTH: f32 = 48.;
/// Širina oznake vremena (npr. „12:34“).
const TIME_WIDTH: f32 = 38.;

/// Šta desno staje u traku date širine.
#[derive(Clone, Copy, Debug, PartialEq)]
struct RightLayout {
    /// Koliko je klizač jačine otvoren, 0..=1 (otvara se pod mišem, animirano).
    slider: f32,
    quality: bool,
    lyrics: bool,
    devices: bool,
    mini: bool,
}

/// Širine (u px) delova trake koji ulaze u računicu.
#[derive(Clone, Copy, Debug)]
struct BarSizes {
    /// Sve što nije desna strana: unutrašnji razmaci, leva strana skupljena do
    /// minimuma i sredina (dugmad, oba vremena i najkraća linija napretka).
    fixed: f32,
    gap: f32,
    queue: f32,
    spotify: f32,
    quality: f32,
    lyrics: f32,
    devices: f32,
    mini: f32,
    mute: f32,
    slider: f32,
}

impl BarSizes {
    fn right_width(&self, l: RightLayout) -> f32 {
        let items = [
            self.queue,
            self.spotify,
            if l.quality { self.quality } else { 0. },
            if l.lyrics { self.lyrics } else { 0. },
            if l.devices { self.devices } else { 0. },
            if l.mini { self.mini } else { 0. },
            self.mute,
        ];
        let shown = items.iter().filter(|w| **w > 0.).count();
        items.iter().sum::<f32>()
            + self.gap * shown.saturating_sub(1) as f32
            + l.slider * (self.slider + self.gap)
    }

    /// If everything fits, the volume slider is always shown. Otherwise volume
    /// is an icon whose slider opens on hover (`open` is how far, animated);
    /// while open, quality, mini player, devices and lyrics hide in that order as needed.
    fn layout(&self, bar_width: f32, open: f32) -> RightLayout {
        let budget = bar_width - self.fixed;
        // Wide enough for everything: the slider stays out for good.
        let full = RightLayout {
            slider: 1.,
            quality: true,
            lyrics: true,
            devices: true,
            mini: true,
        };
        if self.right_width(full) <= budget {
            return full;
        }
        let mut l = RightLayout {
            slider: open.clamp(0., 1.),
            ..full
        };
        for hide in [
            |l: &mut RightLayout| l.quality = false,
            |l: &mut RightLayout| l.mini = false,
            |l: &mut RightLayout| l.devices = false,
            |l: &mut RightLayout| l.lyrics = false,
        ] {
            if self.right_width(l) <= budget {
                break;
            }
            hide(&mut l);
        }
        l
    }
}

/// The title bar of Windows and Linux has no queue button, so the bar has it there.
fn queue_in_bar(t: &Theme) -> bool {
    t.metrics.chrome == PlatformChrome::Caption
}

/// The bar with what the shell shows now. `available_width`: the bar and its side margins.
pub fn of_shell(
    shell: &Entity<ShellVm>,
    surface: Surface,
    width: Pixels,
    t: &Theme,
    cx: &App,
) -> impl IntoElement {
    let vm = shell.read(cx);
    let state = vm.state();
    let elsewhere = state.plays_elsewhere();
    render(
        &NowPlayingVm::from_state(state, vm.liked()),
        shell,
        vm.app(),
        surface,
        t,
        vm.queue_open(),
        width,
        vm.devices_menu().is_some() || elsewhere,
        elsewhere.then(|| match vm.playing_on() {
            Some(name) => duckify_i18n::tf("player.playing_on", &[("name", &name)]),
            None => duckify_i18n::t("player.playing_elsewhere"),
        }),
        vm.lyrics_visible(),
        vm.volume_openness(),
        cx,
    )
}

#[allow(clippy::too_many_arguments)]
fn render(
    vm: &NowPlayingVm,
    shell: &Entity<ShellVm>,
    app: &AppHandle,
    surface: Surface,
    t: &Theme,
    queue_open: bool,
    width: Pixels,
    devices_active: bool,
    // Where it plays, when that is not this computer.
    playing_on: Option<String>,
    lyrics_open: bool,
    volume_open: f32,
    cx: &App,
) -> impl IntoElement {
    // Oznaka kvaliteta staje desno tek kad ima mesta pored centra (koji je
    // ograničen na `bar_center_max_width`); u uskom prozoru ostaje samo ikonica.
    let show_quality = width >= px(QUALITY_MIN_BAR_WIDTH);
    let mut t = t.clone();
    if surface.shows_through() {
        let c = &mut t.colors;
        c.text_muted = c.text.opacity(0.84);
        c.fill = c.text.opacity(0.4);
        c.slider_fill = c.text;
    }
    let t = &t;
    let (c, m) = (t.colors, t.metrics.clone());
    let f = |p: Pixels| f32::from(p);

    let has_track = vm.track.is_some();
    let like_w = if has_track {
        f(m.bar_button - px(2.))
    } else {
        0.
    };
    let left_min = f(m.bar_cover)
        + f(m.space_3 + m.space_1) * if has_track { 2. } else { 1. }
        + TITLE_MIN_WIDTH
        + like_w;
    let center_min = f(m.bar_button) * 4.
        + f(m.bar_play_button)
        + f(m.space_1) * 5.
        + f(m.space_4 - m.space_1)
        + TIME_WIDTH * 2.
        + f(m.space_3) * 2.
        + PROGRESS_MIN_WIDTH;
    let sizes = BarSizes {
        fixed: f(m.space_3) + f(m.space_4 - m.space_1) + f(m.space_4) * 2. + left_min + center_min,
        gap: f(m.space_2),
        queue: if queue_in_bar(t) { f(m.bar_button) } else { 0. },
        spotify: if has_track {
            SPOTIFY_ICON_SIZE * 2.
        } else {
            0.
        },
        quality: match &vm.quality {
            None => 0.,
            Some(_) if show_quality => QUALITY_BADGE_WIDTH + f(m.space_3),
            Some(_) => f(m.bar_button) + f(m.space_2),
        },
        lyrics: f(m.bar_button),
        devices: f(m.bar_button),
        mini: f(m.bar_button),
        mute: f(m.icon_md),
        slider: f(m.bar_volume_width),
    };
    let layout = sizes.layout(f(width), volume_open);
    let right_min = px(sizes.right_width(layout));

    // --- levo: omot, naslov, srce ---
    let like_id = vm.track.clone().filter(|id| !id.is_episode());
    let left = div()
        .flex()
        .flex_1()
        .flex_basis(Pixels::ZERO)
        .min_w(Pixels::ZERO)
        .items_center()
        .gap(m.space_3 + m.space_1)
        .child(
            div().flex_none().child(
                Cover::new(vm.cover_seed.clone(), m.bar_cover)
                    .url(vm.cover_url.clone())
                    // Concentric with the bar's rounded corner.
                    .radius((m.radius_xl - (m.bar_height - m.bar_cover) / 2.).max(m.radius_sm)),
            ),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .min_w(Pixels::ZERO)
                .gap(px(2.))
                // Three lines are as tall as the cover.
                .when(playing_on.is_some(), |d| d.line_height(relative(1.3)))
                .child(
                    div()
                        .truncate()
                        .text_size(m.text_base)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(c.text)
                        .child(links::title(
                            "bar-title",
                            vm.title.clone(),
                            vm.album.clone(),
                            shell,
                        )),
                )
                .child(
                    links::artists("bar-artists", &vm.artists, shell, t)
                        .text_size(m.text_small)
                        .text_color(c.text_muted),
                )
                .when_some(playing_on, |d, text| {
                    d.child(playing_on_line(text, shell, t))
                }),
        )
        .when_some(like_id, |d, id| {
            let shell = shell.clone();
            d.child(
                div().flex_none().child(
                    IconButton::new(
                        "bar-like",
                        if vm.liked {
                            IconName::HeartFilled
                        } else {
                            IconName::Heart
                        },
                    )
                    .size(m.bar_button - px(2.))
                    .icon_size(m.bar_icon)
                    .color(c.text_muted)
                    .pressed(vm.liked)
                    .on_click(move |_, cx| shell.update(cx, |s, cx| s.toggle_like(id.clone(), cx))),
                ),
            )
        });

    // --- sredina: kontrole + napredak ---
    let a = app.clone();
    let shuffle = IconButton::new(
        "bar-shuffle",
        if vm.shuffle == ShuffleMode::Smart {
            IconName::ShuffleSmart
        } else {
            IconName::Shuffle
        },
    )
    .size(m.bar_button)
    .icon_size(m.bar_icon)
    .color(c.text_muted)
    .pressed(vm.shuffle.is_on())
    .on_click(move |_, _| a.cycle_shuffle());
    let a = app.clone();
    let prev = IconButton::new("bar-prev", IconName::Previous)
        .size(m.bar_button)
        .icon_size(m.icon_sm)
        .color(c.text)
        .on_click(move |_, _| a.previous());
    let a = app.clone();
    let play = IconButton::new(
        "bar-play",
        if vm.playing {
            IconName::Pause
        } else {
            IconName::Play
        },
    )
    .size(m.bar_play_button)
    .icon_size(m.bar_play_icon)
    .color(c.text)
    .on_click(move |_, _| a.toggle_pause());
    let a = app.clone();
    let next = IconButton::new("bar-next", IconName::Next)
        .size(m.bar_button)
        .icon_size(m.icon_sm)
        .color(c.text)
        .on_click(move |_, _| a.next());
    let a = app.clone();
    let repeat = IconButton::new(
        "bar-repeat",
        if vm.repeat == RepeatMode::One {
            IconName::RepeatOne
        } else {
            IconName::Repeat
        },
    )
    .size(m.bar_button)
    .icon_size(m.bar_icon)
    .color(c.text_muted)
    .pressed(vm.repeat != RepeatMode::Off)
    .on_click(move |_, _| a.cycle_repeat());

    let a = app.clone();
    let seek_vm = vm.clone();
    let progress = ThinSlider::new("bar-progress", vm.progress)
        .colors(c.fill, c.slider_fill)
        .on_commit(move |f, _, _| {
            if let Some(pos) = seek_vm.seek_target(f) {
                a.seek(pos);
            }
        });
    let time = |s: String| {
        div()
            .flex_none()
            .min_w(px(TIME_WIDTH))
            .whitespace_nowrap()
            .text_size(m.text_small)
            .text_color(c.text_muted)
            .child(s)
    };
    let center = div()
        .flex()
        .flex_grow(2.)
        .flex_basis(Pixels::ZERO)
        // Dugmad i oba vremena uvek staju; skraćuje se samo linija napretka.
        .min_w(px(center_min))
        .max_w(m.bar_center_max_width)
        .items_center()
        .gap(m.space_1)
        .child(div().flex_none().child(shuffle))
        .child(div().flex_none().child(prev))
        .child(div().flex_none().child(play))
        .child(div().flex_none().child(next))
        .child(div().flex_none().child(repeat))
        .child(
            div()
                .flex()
                .flex_1()
                .min_w(Pixels::ZERO)
                .items_center()
                .gap(m.space_3)
                .ml(m.space_4 - m.space_1)
                .child(time(vm.position_text.clone()).flex().justify_end())
                .child(progress)
                .child(time(vm.duration_text.clone())),
        );

    // --- desno: jačina (+ red na Windows-u) ---
    let a = app.clone();
    let s2 = shell.clone();
    let mute = div()
        .id("bar-mute")
        .flex_none()
        .cursor_pointer()
        .on_click(move |_, _, cx| s2.update(cx, |s, cx| s.toggle_mute(cx)))
        .child(
            Icon::new(if vm.volume <= 0.0 {
                IconName::VolumeMute
            } else {
                IconName::Volume
            })
            .size(m.icon_md)
            .color(c.text_muted),
        );
    // Jačina je ikonica; pod mišem se klizač animirano otvara i ostaje otvoren
    // dok se vuče.
    let (hover, down, up, up_out) = (shell.clone(), shell.clone(), shell.clone(), shell.clone());
    let open = layout.slider;
    let volume = div()
        .id("bar-volume-group")
        .flex()
        .flex_none()
        .items_center()
        .h(m.bar_height)
        .on_hover(move |on, _, cx| hover.update(cx, |s, cx| s.set_volume_hover(*on, cx)))
        .capture_any_mouse_down(move |e, _, cx| {
            if e.button == MouseButton::Left {
                down.update(cx, |s, cx| s.set_volume_drag(true, cx))
            }
        })
        .capture_any_mouse_up(move |_, _, cx| up.update(cx, |s, cx| s.set_volume_drag(false, cx)))
        .on_mouse_up_out(MouseButton::Left, move |_, _, cx| {
            up_out.update(cx, |s, cx| s.set_volume_drag(false, cx))
        })
        .child(mute)
        .when(open > 0.0, |d| {
            d.child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .overflow_hidden()
                    .w((m.bar_volume_width + m.space_2) * open)
                    .opacity(open)
                    .child(
                        div().flex_none().pl(m.space_2).child(
                            ThinSlider::new("bar-volume", slider_from_volume(vm.volume))
                                .width(m.bar_volume_width)
                                .colors(c.fill, c.slider_fill)
                                .on_change(move |v, _, _| a.set_volume(volume_from_slider(v))),
                        ),
                    ),
            )
        });

    let right = div()
        .flex()
        .flex_1()
        .flex_basis(Pixels::ZERO)
        // Desna strana nikad ne prelazi preko sredine: uzima koliko joj treba,
        // a leva (naslov) se skuplja.
        .min_w(right_min)
        .items_center()
        .justify_end()
        .gap(m.space_2)
        .when(queue_in_bar(t), |d| {
            let s3 = shell.clone();
            d.child(
                IconButton::new("bar-queue", IconName::Queue)
                    .size(m.bar_button)
                    .icon_size(m.bar_icon)
                    .color(c.text_muted)
                    .pressed(queue_open)
                    .on_click(move |_, cx| s3.update(cx, |s, cx| s.toggle_queue(cx))),
            )
        })
        .when(has_track, |d| d.child(spotify_mark(surface, shell, t, cx)))
        .when_some(vm.quality.clone().filter(|_| layout.quality), |d, q| {
            if show_quality {
                d.child(quality_badge(q, t).mr(m.space_3))
            } else {
                d.child(quality_icon(q, surface, shell, t, cx).mr(m.space_2))
            }
        })
        .when(layout.lyrics && !vm.is_episode(), |d| {
            let s = shell.clone();
            d.child(
                IconButton::new("bar-lyrics", IconName::Lyrics)
                    .size(m.bar_button)
                    .icon_size(m.bar_icon)
                    .color(c.text_muted)
                    .pressed(lyrics_open)
                    .on_click(move |_, cx| s.update(cx, |s, cx| s.toggle_lyrics(cx))),
            )
        })
        .when(layout.devices, |d| {
            d.child(devices_button(shell, devices_active, t))
        })
        .when(layout.mini, |d| {
            let s = shell.clone();
            d.child(
                IconButton::new("bar-mini-player", IconName::MiniPlayer)
                    .size(m.bar_button)
                    .icon_size(m.bar_icon)
                    .color(c.text_muted)
                    .on_click(move |window, cx| match surface {
                        Surface::Painted { .. } => mini_player::open(&s, window, cx),
                        // `window` is only that of the controls.
                        #[cfg(target_os = "macos")]
                        Surface::Glass => {
                            let s = s.clone();
                            super::glass_bar::in_main_window(cx, move |_, window, cx| {
                                mini_player::open(&s, window, cx)
                            })
                        }
                    }),
            )
        })
        .child(volume);

    // Lebdi iznad sadržaja i providna je; liste imaju donji razmak
    // (`bar_clearance`), pa poslednji red može da se odskroluje iznad nje.
    div()
        .id("player-bar")
        .h(m.bar_height)
        .flex()
        .items_center()
        .gap(m.space_4)
        .pl(m.space_3 + m.space_1)
        .pr(m.space_4)
        // Klikovi kroz traku ne idu na sadržaj ispod nje.
        .occlude()
        .map(|d| match surface {
            Surface::Painted { frosted } => painted(d, frosted, t),
            #[cfg(target_os = "macos")]
            Surface::Glass => d,
        })
        .child(left)
        .child(center)
        .child(right)
}

/// Place and look of the bar without glass.
fn painted(bar: Stateful<Div>, frosted: bool, t: &Theme) -> Stateful<Div> {
    let (c, m) = (t.colors, t.metrics.clone());
    // On pure black the color of the bar would glow around it.
    let halo = match t.appearance {
        Appearance::Black => c.window_bg,
        Appearance::Dark | Appearance::Light => c.bar,
    };
    let bar = bar
        .absolute()
        .left(m.bar_margin_x)
        .right(m.bar_margin_x)
        .bottom(m.bar_margin_bottom)
        .rounded(m.radius_xl);
    if frosted {
        return on_frost(bar, t);
    }
    bar.bg(c.bar)
        .border(px(0.5))
        .border_color(c.bar_border)
        // GPUI nema zamućenje pozadine, pa „mutno staklo“ glumimo: mekani oreol
        // boje trake oko nje utapa sadržaj koji prilazi traci, svetla unutrašnja
        // ivica daje staklen izgled, a tamna senka je odvaja od sadržaja.
        .shadow(vec![
            BoxShadow {
                color: halo.opacity(0.75),
                offset: point(px(0.), px(0.)),
                blur_radius: px(28.),
                spread_radius: px(6.),
                inset: false,
            },
            BoxShadow {
                color: c.bar_shadow,
                offset: point(px(0.), px(4.)),
                blur_radius: px(16.),
                spread_radius: px(0.),
                inset: false,
            },
            BoxShadow {
                color: c.bar_border.opacity(0.6),
                offset: point(px(0.), px(1.)),
                blur_radius: px(0.),
                spread_radius: px(0.),
                inset: true,
            },
        ])
}

fn on_frost(bar: Stateful<Div>, t: &Theme) -> Stateful<Div> {
    let c = t.colors;
    let light = |a| Hsla::white().opacity(a);
    let (rim, top) = match t.appearance {
        Appearance::Dark | Appearance::Black => (light(0.16), light(0.3)),
        Appearance::Light => (c.bar_border, light(0.9)),
    };
    // The shadow lifts the glass off the page; the rim catches light from above.
    bar.shadow(vec![BoxShadow {
        color: c.bar_shadow,
        offset: point(px(0.), px(4.)),
        blur_radius: px(18.),
        spread_radius: px(0.),
        inset: false,
    }])
    .child(frost(BLUR, t))
    .child(
        div()
            .absolute()
            .inset_0()
            .rounded(t.metrics.radius_xl)
            .border_1()
            .border_color(rim)
            .shadow(vec![BoxShadow {
                color: top,
                offset: point(px(0.), px(1.)),
                blur_radius: px(1.),
                spread_radius: px(0.),
                inset: true,
            }]),
    )
}

/// Shapes behind the bar can still be recognized, and only their details are gone.
const BLUR: Pixels = px(6.);

/// What is behind the bar, blurred.
pub(super) fn frost(blur: Pixels, t: &Theme) -> impl IntoElement {
    let c = t.colors;
    duckify_components::frost(c.bar.alpha(1.), c.window_bg, t.metrics.radius_xl, blur)
}

#[cfg(test)]
mod tests {
    use super::*;
    use duckify_theme::Platform;

    fn sizes() -> BarSizes {
        BarSizes {
            fixed: 540.,
            gap: 4.,
            queue: 0.,
            spotify: 42.,
            quality: 36.,
            lyrics: 32.,
            devices: 32.,
            mini: 32.,
            mute: 18.,
            slider: 104.,
        }
    }

    #[test]
    fn queue_button_is_in_the_bar_without_a_mac_header() {
        let in_bar = |p| queue_in_bar(&Theme::new(p, Appearance::Dark));
        assert!(in_bar(Platform::Linux));
        assert!(in_bar(Platform::Windows));
        assert!(!in_bar(Platform::MacOs));
    }

    #[test]
    fn wide_bar_keeps_slider_out() {
        let s = sizes();
        let l = s.layout(2000., 0.);
        assert_eq!(l.slider, 1.);
        assert!(l.quality && l.lyrics && l.devices && l.mini);
    }

    #[test]
    fn closed_volume_keeps_icons() {
        let s = sizes();
        // Skupljena desna strana: 42+36+32+32+32+18 + 4*5 = 212.
        let l = s.layout(540. + 212., 0.);
        assert!(l.quality && l.lyrics && l.devices && l.mini);
        assert_eq!(l.slider, 0.);
    }

    #[test]
    fn wide_bar_open_volume_shows_everything() {
        let s = sizes();
        let l = s.layout(2000., 1.);
        assert!(l.quality && l.lyrics && l.devices && l.mini);
    }

    #[test]
    fn open_volume_hides_only_what_does_not_fit() {
        let s = sizes();
        // Otvorena: 212 + 104 + 4 = 320; ima 280, pa je dovoljno sakriti kvalitet.
        let l = s.layout(540. + 280., 1.);
        assert!(!l.quality && l.mini && l.devices && l.lyrics);
        assert!(s.right_width(l) <= 280.);
    }
}
