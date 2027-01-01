//! Artist page: header with the picture, best known songs, albums, singles, similar
//! artists, biography.

use super::collection::{album_tile, artist_tile, follow_button};
use super::home::{section, section_title, TILE};
use super::{load_failed, loading_indicator, track_list};
use crate::shell_vm::ShellVm;
use crate::vm::{ArtistVm, Biography, PartStatus, ReleasesVm};
use duckify_app::{AppHandle, PlayContext};
use duckify_components::{Cover, HorizontalList, IconName, PillButton, PillStyle};
use duckify_domain::ports::ReleaseKind;
use duckify_theme::{ActiveTheme, Theme};
use gpui::{
    div, linear_color_stop, linear_gradient, prelude::*, px, AnyElement, App, Div, Entity,
    FontWeight, Hsla, Pixels, SharedString, Window,
};

/// Longer lines are hard to read.
const BIOGRAPHY_WIDTH: Pixels = px(760.);

fn header(vm: &ArtistVm, shell: &Entity<ShellVm>, t: &Theme, cx: &App) -> Div {
    let (c, m) = (t.colors, t.metrics.clone());
    let context = PlayContext::Artist(vm.id.clone());
    let (s1, s2) = (shell.clone(), shell.clone());
    let share = super::share::button(&context, shell, t, cx);
    let more = super::share::more_button(&context, shell, t);
    let (tr1, tr2) = (vm.tracks.clone(), vm.tracks.clone());
    let (ctx1, ctx2) = (context.clone(), context);
    let tint = |a| Hsla { a, ..c.header_tint };
    div()
        .relative()
        .flex()
        .items_center()
        .gap(m.space_6 + m.space_3)
        .p(m.space_6)
        .rounded(m.radius_xl)
        .bg(c.card)
        .border(t.panel_border())
        .border_color(c.card_border)
        // The same soft wash as behind a playlist's cover.
        .child(
            div()
                .absolute()
                .inset_0()
                .rounded(m.radius_xl)
                .bg(linear_gradient(
                    110.,
                    linear_color_stop(tint(0.82), 0.),
                    linear_color_stop(tint(0.12), 1.),
                )),
        )
        .child(
            div().relative().child(
                Cover::new(vm.id.to_string(), m.header_cover)
                    .url(vm.image_url.clone())
                    .radius(m.header_cover / 2.),
            ),
        )
        .child(
            div()
                .relative()
                .flex()
                .flex_col()
                .flex_1()
                .min_w(Pixels::ZERO)
                .gap(m.space_2 + m.space_1)
                .child(
                    div()
                        .text_size(m.text_xs)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(c.text_muted)
                        .child(duckify_i18n::t("artist.kind")),
                )
                .child(
                    div()
                        .text_size(m.text_display)
                        .font_weight(FontWeight::BOLD)
                        .text_color(c.text)
                        .truncate()
                        .child(vm.name.clone()),
                )
                .child(
                    div()
                        .flex()
                        .gap(m.space_3)
                        .mt(m.space_4)
                        .when(!vm.tracks.is_empty(), |d| {
                            d.child(
                                PillButton::new("artist-play", duckify_i18n::t("list.play"))
                                    .icon(IconName::Play)
                                    .style(PillStyle::Primary)
                                    .on_click(move |_, cx| {
                                        s1.read(cx).play_from_start(&tr1, ctx1.clone())
                                    }),
                            )
                            .child(
                                PillButton::new("artist-shuffle", duckify_i18n::t("list.shuffle"))
                                    .icon(IconName::Shuffle)
                                    .on_click(move |_, cx| {
                                        let s = s2.read(cx);
                                        s.app().shuffle_on();
                                        s.play_from_start(&tr2, ctx2.clone());
                                    }),
                            )
                        })
                        .children(vm.followed.map(|f| follow_button(vm.id.clone(), f, shell)))
                        .children(share)
                        .children(more),
                ),
        )
}

/// The section with albums or the one with singles.
fn releases(kind: ReleaseKind, vm: &ReleasesVm, shell: &Entity<ShellVm>, t: &Theme) -> Option<Div> {
    if vm.is_empty() {
        return None;
    }
    let (c, m) = (t.colors, t.metrics.clone());
    // `list` tells the cards of the two sections apart.
    let (title, list, loading_id, more_id) = match kind {
        ReleaseKind::Albums => (
            "artist.albums",
            "album",
            "artist-albums-loading",
            "artist-more-albums",
        ),
        ReleaseKind::Singles => (
            "artist.singles",
            "single",
            "artist-singles-loading",
            "artist-more-singles",
        ),
    };
    let title =
        section_title(duckify_i18n::t(title), t).when(vm.status == PartStatus::Ready, |d| {
            d.child(
                div()
                    .text_size(m.text_title)
                    .text_color(c.text_muted)
                    .child(format!("({})", vm.total)),
            )
        });
    let body = part(vm.status, loading_id, t, || {
        div()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_start()
                    .gap(m.space_2)
                    .px(m.space_4)
                    .children(vm.cards.iter().map(|a| album_tile(list, a, shell, t))),
            )
            .children(show_more(
                more_id,
                vm.more,
                vm.loading_more,
                shell,
                t,
                move |app| app.more_artist_releases(kind),
            ))
            .into_any_element()
    });
    Some(section(title, body, t))
}

/// Like the top artists on Home: a row without a panel.
fn similar(vm: &ArtistVm, shell: &Entity<ShellVm>, t: &Theme) -> Div {
    let m = &t.metrics;
    let cards = vm.similar.iter();
    div()
        .flex()
        .flex_col()
        .gap(m.space_3)
        .child(section_title(duckify_i18n::t("artist.similar"), t).px(m.space_2))
        .child(
            // Another artist's row starts from its beginning.
            HorizontalList::new(SharedString::from(format!("artist-similar-{}", vm.id)))
                .gap(m.space_2)
                .arrow_center(m.space_3 + TILE / 2.)
                .children(cards.map(|a| artist_tile("similar", a, shell, t))),
        )
}

/// The biography; a long one opens with a button.
#[derive(IntoElement)]
struct About {
    id: SharedString,
    biography: Biography,
}

impl RenderOnce for About {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let open = window.use_keyed_state(self.id, cx, |_, _| false);
        let shown_whole = *open.read(cx);
        let t = cx.theme();
        let m = &t.metrics;
        let Biography { text, short } = self.biography;
        let can_open = short.is_some();
        let shown = short.filter(|_| !shown_whole).unwrap_or(text);
        div()
            .flex()
            .flex_col()
            .items_start()
            .gap(m.space_4)
            .px(m.space_6)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(m.space_2)
                    .w_full()
                    .max_w(BIOGRAPHY_WIDTH)
                    .text_size(m.text_base)
                    .line_height(gpui::relative(1.5))
                    .text_color(t.colors.text_muted)
                    .children(shown.lines().map(|l| div().child(l.to_owned()))),
            )
            .when(can_open, |d| {
                let label = if shown_whole {
                    "artist.less"
                } else {
                    "artist.more"
                };
                d.child(
                    PillButton::new("artist-about-more", duckify_i18n::t(label))
                        .compact()
                        .on_click(move |_, cx| {
                            open.update(cx, |open, cx| {
                                *open = !*open;
                                cx.notify();
                            })
                        }),
                )
            })
    }
}

/// "Show more" below a list, or a spinner while more is loading.
fn show_more(
    id: &'static str,
    more: bool,
    loading: bool,
    shell: &Entity<ShellVm>,
    t: &Theme,
    load: impl Fn(&AppHandle) + 'static,
) -> Option<AnyElement> {
    if loading {
        return Some(loading_indicator(t, id).into_any_element());
    }
    let shell = shell.clone();
    more.then(|| {
        div()
            .flex()
            .justify_center()
            .pt(t.metrics.space_4)
            .child(
                PillButton::new(id, duckify_i18n::t("artist.more"))
                    .on_click(move |_, cx| load(shell.read(cx).app())),
            )
            .into_any_element()
    })
}

/// What a section shows until its content is here.
fn part(
    status: PartStatus,
    loading_id: &'static str,
    t: &Theme,
    ready: impl FnOnce() -> AnyElement,
) -> AnyElement {
    match status {
        PartStatus::Loading => loading_indicator(t, loading_id).into_any_element(),
        PartStatus::Failed => load_failed(t).px(t.metrics.space_6).into_any_element(),
        PartStatus::Ready => ready(),
    }
}

pub fn render(vm: &ArtistVm, shell: &Entity<ShellVm>, t: &Theme, cx: &App) -> impl IntoElement {
    let m = t.metrics.clone();
    // An artist can have no songs of their own: no empty section then.
    let songs = vm.songs != PartStatus::Ready || !vm.rows.is_empty();
    div()
        .flex()
        .flex_col()
        .gap(m.space_6)
        .px(m.space_6)
        .pt(m.space_3)
        .child(header(vm, shell, t, cx))
        .when(songs, |d| {
            let body = part(vm.songs, "artist-songs-loading", t, || {
                div()
                    .px(m.space_4)
                    .child(track_list::rows(
                        "artist-song",
                        &vm.rows,
                        &vm.tracks,
                        PlayContext::Artist(vm.id.clone()),
                        shell,
                        t,
                        cx,
                    ))
                    .children(show_more(
                        "artist-more-songs",
                        vm.more_songs,
                        vm.loading_songs,
                        shell,
                        t,
                        AppHandle::more_artist_songs,
                    ))
                    .into_any_element()
            });
            d.child(section(
                section_title(duckify_i18n::t("artist.songs"), t),
                body,
                t,
            ))
        })
        .children(releases(ReleaseKind::Albums, &vm.albums, shell, t))
        .children(releases(ReleaseKind::Singles, &vm.singles, shell, t))
        .when(!vm.similar.is_empty(), |d| d.child(similar(vm, shell, t)))
        .children(vm.biography.clone().map(|biography| {
            let id = SharedString::from(format!("artist-about-{}", vm.id));
            section(
                section_title(duckify_i18n::t("artist.about"), t),
                About { id, biography },
                t,
            )
        }))
}
