//! Home: a greeting, and below it in the order the user chose the most played songs, a
//! large hero card (what plays now, or Liked Songs), what was listened to lately, new
//! releases of followed artists, the playlists Spotify makes for the user, and their top artists.
//!
//! The library page: Liked Songs, folders and playlists as cards. Playlists drag to
//! another place or onto folders; right click opens menus.

use super::collection::{self, album_tile, artist_tile};
use super::track_list::page_search;
use super::{links, load_failed, loading_indicator, lock};
use crate::shell_vm::{MenuKind, ShellVm};
use crate::vm::{
    album_card, album_route, cover_seed, recently_played, track_cover, AlbumCard, ArtistCard,
    DragOver, HomeLayout, HomeSection, LibraryEntry, LibraryTab, MixCard, PlayedCard, PlayedItem,
    PlaylistDrag, PlaylistEntry, PlaylistPlace, Route, SidebarVm, COVER_LARGE, COVER_SMALL,
};
use duckify_app::{AppState, PlayContext};
use duckify_components::{
    behind, drag_hover, Cover, DragPreview, DropSlot, HorizontalList, Icon, IconButton, IconName,
    PillButton, PillStyle, TextField,
};
use duckify_domain::{ArtistRef, Track, TrackId};
use duckify_theme::Theme;
use gpui::{
    div, linear_color_stop, linear_gradient, prelude::*, px, AnyElement, App, Div, Entity,
    FocusHandle, FontWeight, Hsla, MouseButton, Pixels, SharedString, Stateful, Window,
};
use std::sync::Arc;

/// Height of the hero card.
const HERO: Pixels = px(280.);
/// Cover of a card.
pub(super) const TILE: Pixels = px(148.);

/// Button on the cover of something played lately.
const PLAY_BUTTON: Pixels = px(40.);

/// Cover of a most played song, the space around it in its card, and how many rows
/// of them there are.
const SONG_COVER: Pixels = px(44.);
const SONG_INSET: Pixels = px(6.);
const SONG_ROWS: usize = 2;

/// Size of a dragged card: smaller, so that the gap shows around it.
const PREVIEW_SCALE: f32 = 0.8;

/// What the hero card shows.
#[derive(Clone, Debug, PartialEq)]
pub enum Hero {
    /// The song that plays (or is paused) now.
    NowPlaying {
        title: String,
        artists: Vec<ArtistRef>,
        seed: String,
        cover_url: Option<String>,
        playing: bool,
        /// Page of the album.
        album: Option<Route>,
        /// Episodes have no lyrics.
        lyrics: bool,
    },
    /// Nothing plays: Liked Songs.
    Saved,
}

impl Hero {
    pub fn from_state(s: &AppState, playing: bool) -> Self {
        s.current_track().map_or(Self::Saved, |t| Self::NowPlaying {
            title: t.name.clone(),
            artists: t.artists.clone(),
            seed: cover_seed(t),
            cover_url: track_cover(t, COVER_LARGE),
            playing,
            album: album_route(t),
            lyrics: !t.id.is_episode(),
        })
    }
}

/// What Spotify says the user likes.
pub struct Picks {
    /// Most played first.
    pub songs: Arc<Vec<Track>>,
    /// The song in the player.
    pub current: Option<TrackId>,
    /// The last one first.
    pub recently_played: Vec<PlayedCard>,
    /// Of the artists the user follows, newest first.
    pub new_releases: Vec<AlbumCard>,
    pub made_for_you: Vec<MixCard>,
    pub top_mixes: Vec<MixCard>,
    pub artists: Vec<ArtistCard>,
}

impl Picks {
    pub fn from_state(s: &AppState) -> Self {
        let l = &s.library;
        Self {
            songs: l.top_songs.clone(),
            current: s.playback.track.clone(),
            recently_played: recently_played(s),
            new_releases: l.new_releases.iter().map(album_card).collect(),
            made_for_you: l.shelves.made_for_you.iter().map(MixCard::from).collect(),
            top_mixes: l.shelves.top_mixes.iter().map(MixCard::from).collect(),
            artists: l.top_artists.iter().map(ArtistCard::from).collect(),
        }
    }
}

/// Marks the drag as one of a playlist; [`ShellVm`] knows which one and where to.
struct PlaylistDragMark;

/// Tells the shell while the dragged playlist is over (or not over) something.
fn on_playlist_drag(
    shell: &Entity<ShellVm>,
    what: impl Fn(bool) -> Option<DragOver> + 'static,
) -> impl IntoElement {
    let shell = shell.clone();
    drag_hover(move |over, window, cx| {
        let Some(what) = what(over) else { return };
        let drag = shell.read(cx).playlist_drag();
        if drag.is_some_and(|d| d.moved(&what) != *d) {
            let shell = shell.clone();
            window.on_next_frame(move |_, cx| {
                shell.update(cx, |s, cx| s.drag_playlist_over(&what, cx));
            });
        }
    })
}

/// The section of the library: a playlist let go anywhere in it lands in the gap.
fn library_section(title: Div, body: impl IntoElement, shell: &Entity<ShellVm>, t: &Theme) -> Div {
    let drop = shell.clone();
    section(title, body, t)
        .relative()
        .child(on_playlist_drag(shell, |over| {
            (!over).then_some(DragOver::Outside)
        }))
        .on_drop(move |_: &PlaylistDragMark, _, cx| drop.update(cx, |s, cx| s.drop_playlist(cx)))
}

/// A rounded section panel with a title row.
pub(super) fn section(title: Div, body: impl IntoElement, t: &Theme) -> Div {
    let (c, m) = (t.colors, t.metrics.clone());
    div()
        .flex()
        .flex_col()
        .gap(m.space_4)
        .py(m.space_6)
        .rounded(m.radius_xl)
        .bg(c.card)
        .border(t.panel_border())
        .border_color(c.card_border)
        .child(behind(c.card, m.radius_xl))
        .child(title.px(m.space_6))
        .child(body)
}

pub(super) fn section_title(text: impl Into<SharedString>, t: &Theme) -> Div {
    let (c, m) = (t.colors, t.metrics.clone());
    div().flex().items_center().gap(m.space_3).child(
        div()
            .text_size(m.text_title)
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(c.text)
            .child(text.into()),
    )
}

fn hero(h: &Hero, shell: &Entity<ShellVm>, t: &Theme, available_width: Pixels) -> AnyElement {
    let (c, m) = (t.colors, t.metrics.clone());
    let (label, title, subtitle, seed, cover, art): (String, AnyElement, Div, String, _, bool) =
        match h {
            Hero::NowPlaying {
                title,
                artists,
                seed,
                cover_url,
                album,
                ..
            } => (
                duckify_i18n::t("home.now_playing"),
                links::title("hero-title", title.clone(), album.clone(), shell).into_any_element(),
                links::artists("hero-artists", artists, shell, t),
                seed.clone(),
                cover_url.clone(),
                true,
            ),
            Hero::Saved => (
                duckify_i18n::t("home.collection"),
                duckify_i18n::t("nav.saved").into_any_element(),
                div().truncate().child(duckify_i18n::t("home.saved_hint")),
                "duckify-saved".into(),
                None,
                false,
            ),
        };
    let buttons = match h {
        Hero::NowPlaying {
            playing,
            album,
            lyrics,
            ..
        } => {
            let (s1, s2, s3) = (shell.clone(), shell.clone(), shell.clone());
            let album = album.clone();
            div()
                .flex()
                .gap(m.space_3)
                .child(
                    PillButton::new(
                        "hero-play",
                        duckify_i18n::t(if *playing { "home.pause" } else { "home.play" }),
                    )
                    .icon(if *playing {
                        IconName::Pause
                    } else {
                        IconName::Play
                    })
                    .style(PillStyle::Primary)
                    .on_click(move |_, cx| s1.read(cx).app().toggle_pause()),
                )
                .when(*lyrics, |d| {
                    d.child(
                        PillButton::new("hero-lyrics", duckify_i18n::t("home.lyrics"))
                            .icon(IconName::Lyrics)
                            .on_click(move |_, cx| s2.update(cx, |s, cx| s.toggle_lyrics(cx))),
                    )
                })
                .when_some(album, |d, route| {
                    let open_label = if *lyrics {
                        "home.open_album"
                    } else {
                        "home.open_podcast"
                    };
                    d.child(
                        PillButton::new("hero-album", duckify_i18n::t(open_label))
                            .icon(IconName::Album)
                            .on_click(move |_, cx| {
                                s3.update(cx, |s, cx| s.navigate(route.clone(), cx))
                            }),
                    )
                })
        }
        Hero::Saved => {
            let (s1, s2) = (shell.clone(), shell.clone());
            div()
                .flex()
                .gap(m.space_3)
                .child(
                    PillButton::new("hero-play", duckify_i18n::t("home.play"))
                        .icon(IconName::Play)
                        .style(PillStyle::Primary)
                        .on_click(move |_, cx| {
                            s1.update(cx, |s, cx| s.open_and_play(Route::Saved, cx))
                        }),
                )
                .child(
                    PillButton::new("hero-open", duckify_i18n::t("home.open"))
                        .on_click(move |_, cx| s2.update(cx, |s, cx| s.navigate(Route::Saved, cx))),
                )
        }
    };

    // Preserve enough room for the title and action buttons as the content
    // column narrows. The image shrinks smoothly until it reaches a compact size.
    let preferred_art_size = HERO - m.space_8;
    let width_based_art_size = available_width - m.gap * 2. - px(420.);
    let art_size = if width_based_art_size < preferred_art_size {
        if width_based_art_size < px(140.) {
            px(140.)
        } else {
            width_based_art_size
        }
    } else {
        preferred_art_size
    };
    let compact_art = art_size < preferred_art_size;

    let artwork: AnyElement = if art {
        Cover::new(seed.clone(), art_size)
            .url(cover)
            .radius(m.radius_inner)
            .into_any_element()
    } else {
        div()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(art_size)
            .rounded(m.radius_inner)
            .bg(linear_gradient(
                135.,
                linear_color_stop(c.accent, 0.),
                linear_color_stop(c.accent_text, 1.),
            ))
            .child(behind(
                c.accent.blend(c.accent_text.opacity(0.5)),
                m.radius_inner,
            ))
            .child(
                Icon::new(IconName::HeartFilled)
                    .size(px(72.))
                    .color(gpui::white()),
            )
            .into_any_element()
    };

    div()
        .relative()
        .flex()
        .items_center()
        .when(compact_art, |d| d.items_start())
        .gap(m.space_8)
        .h(HERO)
        .p(m.space_4)
        .pl(m.space_8)
        .rounded(m.radius_xl)
        .overflow_hidden()
        .bg(c.card)
        .border(t.panel_border())
        .border_color(c.card_border)
        // A soft wash from the selected palette keeps the welcome/now playing
        // banner coordinated with the rest of the interface.
        .child(
            div()
                .absolute()
                .inset_0()
                .rounded(m.radius_xl)
                .bg(linear_gradient(
                    110.,
                    linear_color_stop(
                        Hsla {
                            a: 0.82,
                            ..c.header_tint
                        },
                        0.,
                    ),
                    linear_color_stop(
                        Hsla {
                            a: 0.12,
                            ..c.header_tint
                        },
                        1.,
                    ),
                )),
        )
        .child(
            div()
                .relative()
                .flex()
                .flex_col()
                .justify_between()
                .flex_1()
                .min_w(Pixels::ZERO)
                .h_full()
                .py(m.space_4)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(m.space_2)
                        .child(
                            div()
                                .text_size(m.text_small)
                                .text_color(c.text_muted)
                                .child(label),
                        )
                        .child(
                            div()
                                .line_clamp(2)
                                .text_size(px(40.))
                                .line_height(px(46.))
                                .font_weight(FontWeight::BOLD)
                                .text_color(c.text)
                                .child(title),
                        )
                        .child(subtitle.text_size(m.text_base).text_color(c.text_muted)),
                )
                .child(buttons),
        )
        .child(
            div()
                .relative()
                .when(compact_art, |d| d.mt(m.space_4))
                .child(artwork),
        )
        .into_any_element()
}

/// Shell of a library strip card: artwork on top, two lines of text below.
pub(super) fn tile(
    id: impl Into<gpui::ElementId>,
    art: impl IntoElement,
    title: AnyElement,
    subtitle: impl Into<SharedString>,
    selected: bool,
    t: &Theme,
) -> Stateful<Div> {
    let (c, m) = (t.colors, t.metrics.clone());
    let hover = c.card_hover;
    div()
        .id(id)
        .flex()
        .flex_col()
        .flex_none()
        .gap(m.space_3)
        .w(TILE + m.space_3 * 2.)
        .p(m.space_3)
        .rounded(m.radius_inner)
        .cursor_pointer()
        .hover(move |s| s.bg(hover))
        .when(selected, |d| d.bg(c.selected))
        .child(art)
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .min_w(Pixels::ZERO)
                .child(title)
                .child(
                    div()
                        .truncate()
                        .text_size(m.text_xs)
                        .text_color(c.text_muted)
                        .child(subtitle.into()),
                ),
        )
}

pub(super) fn tile_title(text: impl Into<SharedString>, t: &Theme) -> AnyElement {
    let (c, m) = (t.colors, t.metrics.clone());
    div()
        .truncate()
        .text_size(m.text_base - px(1.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(c.text)
        .child(text.into())
        .into_any_element()
}

/// The name of a playlist, with a lock if it is private.
fn playlist_title(name: &str, private: bool, t: &Theme) -> AnyElement {
    let name = tile_title(name.to_string(), t);
    if !private {
        return name;
    }
    div()
        .flex()
        .items_center()
        .gap(t.metrics.space_2)
        .child(div().min_w(Pixels::ZERO).child(name))
        .child(lock(t))
        .into_any_element()
}

/// A playlist card without what the pointer does with it.
fn playlist_card(p: &PlaylistEntry, t: &Theme) -> Stateful<Div> {
    tile(
        SharedString::from(format!("lib-pl-{}", p.id)),
        Cover::new(p.id.to_string(), TILE)
            .url(p.cover_url_large.clone())
            .radius(t.metrics.radius_lg),
        playlist_title(&p.name, p.private, t),
        p.subtitle.clone(),
        p.selected,
        t,
    )
}

/// A playlist card that opens the playlist and has its menu.
fn playlist_link(p: &PlaylistEntry, shell: &Entity<ShellVm>, t: &Theme) -> Stateful<Div> {
    let (open, menu) = (shell.clone(), shell.clone());
    let (id, id2) = (p.id.clone(), p.id.clone());
    playlist_card(p, t)
        .on_click(move |_, _, cx| {
            open.update(cx, |s, cx| s.navigate(Route::Playlist(id.clone()), cx))
        })
        .on_mouse_down(MouseButton::Right, move |e, _, cx| {
            let pos = e.position;
            menu.update(cx, |s, cx| {
                s.open_menu(MenuKind::Playlist(id2.clone()), pos, cx)
            });
        })
}

/// A playlist card that can be moved. `place` is where it stands, `landing` where a
/// playlist dragged over it would land.
fn playlist_tile(
    p: &PlaylistEntry,
    place: PlaylistPlace,
    landing: PlaylistPlace,
    shell: &Entity<ShellVm>,
    t: &Theme,
) -> AnyElement {
    let m = t.metrics.clone();
    let drag = shell.clone();
    let dragged = p.clone();
    playlist_link(p, shell, t)
        .relative()
        .child(on_playlist_drag(shell, move |over| {
            over.then(|| DragOver::Place(landing.clone()))
        }))
        .on_drag(PlaylistDragMark, move |_, held_at, _, cx| {
            let p = &dragged;
            drag.update(cx, |s, cx| {
                s.start_playlist_drag(p.id.clone(), place.clone(), cx)
            });
            cx.new(|_| {
                DragPreview::tile(p.name.clone(), TILE + m.space_3 * 2., TILE)
                    .cover(p.id.to_string(), p.cover_url_large.clone())
                    .cover_radius(m.radius_lg)
                    .subtitle(p.subtitle.clone())
                    .scaled(PREVIEW_SCALE, held_at)
            })
        })
        .into_any_element()
}

/// The gap where the dragged playlist would land. The unseen card in it gives it
/// the size of a card.
fn playlist_gap(p: &PlaylistEntry, quiet: bool, t: &Theme) -> AnyElement {
    div()
        .relative()
        .flex_none()
        .child(playlist_card(p, t).invisible())
        .child(
            div()
                .absolute()
                .inset_0()
                .child(DropSlot::new(None, None, t.metrics.radius_inner).quiet(quiet)),
        )
        .into_any_element()
}

/// Lays out the playlist cards of the library in the order they are shown.
struct Playlists<'a> {
    /// The drag, and the playlist it moves.
    drag: Option<(&'a PlaylistDrag, &'a PlaylistEntry)>,
    /// The gap is behind the cards still to come.
    gap_passed: bool,
    shell: &'a Entity<ShellVm>,
    t: &'a Theme,
}

impl<'a> Playlists<'a> {
    fn new(vm: &'a SidebarVm, shell: &'a Entity<ShellVm>, t: &'a Theme, cx: &'a App) -> Self {
        let drag = shell.read(cx).playlist_drag().and_then(|d| {
            let dragged = vm.playlists.iter().find(|p| p.id == *d.id())?;
            Some((d, dragged))
        });
        Self {
            drag,
            gap_passed: false,
            shell,
            t,
        }
    }

    /// The gap is among the playlists of this folder (`None` = top level).
    fn gap_in(&self, folder: Option<u64>) -> bool {
        self.drag.is_some_and(|(d, _)| d.gap().folder == folder)
    }

    /// The dragged playlist would go into this closed folder.
    fn goes_into(&self, folder: u64) -> bool {
        self.drag
            .is_some_and(|(d, _)| d.into_folder() == Some(folder))
    }

    /// The first place in a folder.
    fn first_in(&self, folder: u64, children: &[PlaylistEntry]) -> PlaylistPlace {
        let dragged = self.drag.map(|(d, _)| d.id());
        PlaylistPlace {
            folder: Some(folder),
            before: children
                .iter()
                .map(|p| &p.id)
                .find(|id| Some(*id) != dragged)
                .cloned(),
        }
    }

    /// Cards of one folder (`None` = top level): the dragged playlist is left out,
    /// and the gap is where it would land.
    fn cards(&mut self, folder: Option<u64>, playlists: &[&PlaylistEntry]) -> Vec<AnyElement> {
        let place = |before: Option<&&PlaylistEntry>| PlaylistPlace {
            folder,
            before: before.map(|p| p.id.clone()),
        };
        let gap = self.drag.filter(|_| self.gap_in(folder));
        let gap_card = |(d, p): (&PlaylistDrag, &PlaylistEntry)| {
            playlist_gap(p, d.into_folder().is_some(), self.t)
        };
        let shown: Vec<&PlaylistEntry> = playlists
            .iter()
            .copied()
            .filter(|p| self.drag.map(|(d, _)| d.id()) != Some(&p.id))
            .collect();
        // Without a drag `shown` is the whole list, so the next card is right.
        let gap_at = gap.map(|(d, _)| {
            let before = d.gap().before.as_ref();
            shown
                .iter()
                .position(|p| Some(&p.id) == before)
                .unwrap_or(shown.len())
        });
        let mut out = Vec::with_capacity(shown.len() + 1);
        for (i, p) in shown.iter().enumerate() {
            if gap_at == Some(i) {
                out.extend(gap.map(gap_card));
                self.gap_passed = true;
            }
            let after = place(shown.get(i + 1));
            // The card makes room towards the gap, so the new gap opens right
            // under the pointer and stays there.
            let landing = if self.gap_passed {
                after.clone()
            } else {
                place(Some(p))
            };
            out.push(playlist_tile(p, after, landing, self.shell, self.t));
        }
        if gap_at == Some(shown.len()) {
            out.extend(gap.map(gap_card));
            self.gap_passed = true;
        }
        out
    }

    /// Space after the last card of a folder (`None` = top level), during a drag:
    /// puts the playlist last there. With no cards it is as large as one.
    fn tail(&self, folder: Option<u64>, empty: bool) -> Option<AnyElement> {
        self.drag?;
        let last = DragOver::Place(PlaylistPlace {
            folder,
            before: None,
        });
        Some(
            div()
                .relative()
                .flex_1()
                .self_stretch()
                .when(empty, |d| d.min_w(TILE).min_h(TILE))
                .child(on_playlist_drag(self.shell, move |over| {
                    over.then(|| last.clone())
                }))
                .into_any_element(),
        )
    }
}

/// `list`: a mix can be in two rows at once.
fn mix_tile(list: &str, p: &MixCard, shell: &Entity<ShellVm>, t: &Theme) -> AnyElement {
    let (open, id) = (shell.clone(), p.id.clone());
    let (menu, id2) = (shell.clone(), p.id.clone());
    tile(
        SharedString::from(format!("{list}-{}", p.id)),
        Cover::new(p.id.to_string(), TILE)
            .url(p.cover_url.clone())
            .radius(t.metrics.radius_lg),
        playlist_title(&p.name, p.private, t),
        p.subtitle.clone(),
        false,
        t,
    )
    .on_click(move |_, _, cx| open.update(cx, |s, cx| s.navigate(Route::Playlist(id.clone()), cx)))
    .on_mouse_down(MouseButton::Right, move |e, _, cx| {
        if let Some(kind) = super::share::playlist_menu(menu.read(cx).state(), &id2) {
            menu.update(cx, |s, cx| s.open_menu(kind, e.position, cx));
        }
    })
    .into_any_element()
}

/// Something played lately. A click opens it; the button on its cover goes on with it.
fn played_tile(p: &PlayedCard, shell: &Entity<ShellVm>, t: &Theme) -> AnyElement {
    const LIST: &str = "home-recent";
    let (c, m) = (t.colors, t.metrics.clone());
    let (card, id) = match &p.item {
        PlayedItem::Album(a) => (album_tile(LIST, a, shell, t), a.id.to_string()),
        PlayedItem::Artist(a) => (artist_tile(LIST, a, shell, t), a.id.to_string()),
        PlayedItem::Playlist(l) => (mix_tile(LIST, l, shell, t), l.id.to_string()),
        PlayedItem::Saved => (saved_tile(false, shell, t), "saved".into()),
    };
    let group = SharedString::from(format!("{LIST}-card-{id}"));
    let (play, played) = (shell.clone(), p.clone());
    let icon = if p.playing {
        IconName::Pause
    } else {
        IconName::Play
    };
    let button = IconButton::new(SharedString::from(format!("{LIST}-play-{id}")), icon)
        .size(PLAY_BUTTON)
        .icon_size(m.icon_md)
        .color(c.on_accent)
        .on_click(move |_, cx| play.update(cx, |s, cx| s.continue_played(&played, cx)));
    let button = div()
        .absolute()
        .top(m.space_3 + TILE - PLAY_BUTTON - m.space_2)
        .right(m.space_3 + m.space_2)
        .rounded(m.control_radius(PLAY_BUTTON))
        .bg(c.accent)
        .when(!p.playing, |d| {
            d.invisible().group_hover(group.clone(), |s| s.visible())
        })
        .child(button);
    div()
        .group(group)
        .relative()
        .flex_none()
        .child(card)
        .child(button)
        .into_any_element()
}

/// Two rows of the most played songs. A click plays one, and the others go on after it.
fn top_songs(
    picks: &Picks,
    shell: &Entity<ShellVm>,
    t: &Theme,
    available_width: Pixels,
) -> impl IntoElement {
    let m = t.metrics.clone();
    let columns = match available_width {
        w if w < px(620.) => 2,
        w if w < px(980.) => 3,
        _ => 4,
    };
    let shown = picks.songs.len().min(columns * SONG_ROWS);
    let rows = (0..shown).step_by(columns).map(|start| {
        let cards = (start..start + columns).map(|i| {
            // An empty place keeps the cards of a short row as wide as the others.
            div()
                .flex_1()
                .min_w(Pixels::ZERO)
                .when(i < shown, |d| d.child(song_card(picks, i, shell, t)))
        });
        div().flex().gap(m.space_3).children(cards)
    });
    div().flex().flex_col().gap(m.space_3).children(rows)
}

fn song_card(picks: &Picks, index: usize, shell: &Entity<ShellVm>, t: &Theme) -> AnyElement {
    let (c, m) = (t.colors, t.metrics.clone());
    let song = &picks.songs[index];
    let current = picks.current.as_ref() == Some(&song.id);
    let seed = song.album.as_ref().map(|a| a.id.to_string());
    let artists: Vec<&str> = song.artists.iter().map(|a| a.name.as_str()).collect();
    let (play, menu) = (shell.clone(), shell.clone());
    let (songs, track) = (picks.songs.clone(), song.clone());
    div()
        .id(SharedString::from(format!("home-song-{}", song.id)))
        .flex()
        .items_center()
        .gap(m.space_3)
        .p(SONG_INSET)
        .pr(m.space_3)
        .rounded(m.radius_lg)
        .overflow_hidden()
        .bg(c.card)
        .border(t.panel_border())
        .border_color(c.card_border)
        .cursor_pointer()
        .hover(move |s| s.bg(c.card_hover))
        .child(
            Cover::new(seed.unwrap_or_else(|| song.id.to_string()), SONG_COVER)
                .url(track_cover(song, COVER_SMALL))
                .radius(m.radius_lg - SONG_INSET),
        )
        .child(
            div()
                .flex_1()
                .min_w(Pixels::ZERO)
                .child(
                    div()
                        .truncate()
                        .text_size(m.text_small)
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if current { c.accent_text } else { c.text })
                        .child(song.name.clone()),
                )
                .child(
                    div()
                        .truncate()
                        .text_size(m.text_xs)
                        .text_color(c.text_muted)
                        .child(artists.join(", ")),
                ),
        )
        .on_click(move |_, _, cx| play.read(cx).play(&songs, index, PlayContext::None))
        .on_mouse_down(MouseButton::Right, move |e, _, cx| {
            let kind = MenuKind::Track {
                track: Box::new(track.clone()),
                from_playlist: None,
                queue_location: None,
                picking: false,
            };
            let pos = e.position;
            menu.update(cx, |s, cx| s.open_menu(kind, pos, cx));
        })
        .into_any_element()
}

fn saved_tile(selected: bool, shell: &Entity<ShellVm>, t: &Theme) -> AnyElement {
    let (c, m) = (t.colors, t.metrics.clone());
    let open = shell.clone();
    tile(
        "lib-saved",
        div()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(TILE)
            .rounded(m.radius_lg)
            .bg(linear_gradient(
                135.,
                linear_color_stop(c.accent, 0.),
                linear_color_stop(c.accent_text, 1.),
            ))
            .child(behind(
                c.accent.blend(c.accent_text.opacity(0.5)),
                m.radius_lg,
            ))
            .child(
                Icon::new(IconName::HeartFilled)
                    .size(px(44.))
                    .color(gpui::white()),
            ),
        tile_title(duckify_i18n::t("nav.saved"), t),
        duckify_i18n::t("sidebar.kind_playlist"),
        selected,
        t,
    )
    .on_click(move |_, _, cx| open.update(cx, |s, cx| s.navigate(Route::Saved, cx)))
    .into_any_element()
}

/// A folder card; open folders show their playlists right after it, on a tinted band.
#[allow(clippy::too_many_arguments)]
fn folder_tiles(
    id: u64,
    name: &str,
    open: bool,
    children: &[PlaylistEntry],
    rename: Option<&Entity<TextField>>,
    playlists: &mut Playlists,
    shell: &Entity<ShellVm>,
    t: &Theme,
) -> AnyElement {
    let (c, m) = (t.colors, t.metrics.clone());
    let (toggle, menu) = (shell.clone(), shell.clone());
    let takes_it = playlists.goes_into(id);
    // An open folder shows where in it the playlist would land.
    let first = playlists.first_in(id, children);
    let over_empty = DragOver::Place(first.clone());
    let over_card = move |over: bool| match (open, over) {
        (true, true) => Some(DragOver::Place(first.clone())),
        (true, false) => None,
        (false, true) => Some(DragOver::Folder(id)),
        (false, false) => Some(DragOver::LeftFolder(id)),
    };
    let title: AnyElement = match rename {
        Some(field) => {
            // Clicking elsewhere keeps what was typed.
            let (f, done) = (field.clone(), shell.clone());
            div()
                .min_w(Pixels::ZERO)
                .child(field.clone())
                .on_mouse_down_out(move |_, _, cx| {
                    let text = f.read(cx).text().to_string();
                    done.update(cx, |s, cx| s.finish_rename(Some(text), cx));
                })
                .into_any_element()
        }
        None => tile_title(name.to_string(), t),
    };
    let art = div()
        .relative()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(TILE)
        .rounded(m.radius_lg)
        .bg(c.card_hover)
        .child(
            Icon::new(IconName::Folder)
                .size(px(48.))
                .color(c.text_muted),
        )
        .child(
            div().absolute().bottom(m.space_3).right(m.space_3).child(
                Icon::new(if open {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                })
                .size(m.icon_sm)
                .color(c.text_muted),
            ),
        );
    let card = tile(
        SharedString::from(format!("lib-folder-{id}")),
        art,
        title,
        duckify_i18n::tf("sidebar.folder_count", &[("n", &children.len())]),
        false,
        t,
    )
    .on_click(move |_, _, cx| toggle.update(cx, |s, cx| s.toggle_folder(id, cx)))
    .on_mouse_down(MouseButton::Right, move |e, _, cx| {
        let pos = e.position;
        menu.update(cx, |s, cx| s.open_menu(MenuKind::Folder(id), pos, cx));
    })
    .relative()
    .when(takes_it, |d| {
        let mark = DropSlot::new(None, None, m.radius_inner);
        d.child(div().absolute().inset_0().child(mark))
    })
    .child(on_playlist_drag(shell, over_card));
    if !open {
        return card.into_any_element();
    }
    let takes_it = playlists.gap_in(Some(id));
    let cards = playlists.cards(Some(id), &children.iter().collect::<Vec<_>>());
    let tail = playlists
        .tail(Some(id), false)
        .filter(|_| !cards.is_empty());
    div()
        .flex()
        .flex_none()
        .items_start()
        // An open folder takes a whole row and wraps.
        .w_full()
        .flex_wrap()
        .rounded(m.radius_inner)
        .bg(if takes_it { c.selected } else { c.hover })
        .child(card)
        .when(cards.is_empty(), |d| {
            d.child(
                div()
                    .relative()
                    .flex()
                    .flex_1()
                    .items_center()
                    .h(TILE)
                    .px(m.space_6)
                    .text_size(m.text_small)
                    .text_color(c.text_muted)
                    .child(duckify_i18n::t("home.folder_empty"))
                    .child(on_playlist_drag(shell, move |over| {
                        over.then(|| over_empty.clone())
                    })),
            )
        })
        .children(cards)
        .children(tail)
        .into_any_element()
}

pub fn render(
    greeting: &str,
    picks: &Picks,
    hero_vm: &Hero,
    layout: &HomeLayout,
    shell: &Entity<ShellVm>,
    t: &Theme,
    available_width: Pixels,
) -> impl IntoElement {
    let (c, m) = (t.colors, t.metrics.clone());

    // The arrows sit in the middle of the covers, not of the whole tiles.
    let tile_arrows = m.space_3 + TILE / 2.;
    // A row without cards does not show.
    let row = |id: &'static str, title: &str, cards: Vec<AnyElement>| {
        (!cards.is_empty()).then(|| {
            let list = HorizontalList::new(id)
                .gap(m.space_2)
                .padding(m.space_4)
                .arrow_center(tile_arrows)
                .children(cards);
            section(section_title(duckify_i18n::t(title), t), list, t).into_any_element()
        })
    };
    let mixes = |id: &'static str, title: &str, cards: &[MixCard]| {
        let cards = cards.iter().map(|p| mix_tile(id, p, shell, t));
        row(id, title, cards.collect())
    };
    let top_artists = || {
        let artists = picks.artists.iter();
        let list = HorizontalList::new("home-artists")
            .gap(m.space_2)
            .arrow_center(tile_arrows)
            .children(artists.map(|a| artist_tile("home-artist", a, shell, t)));
        // Without a panel, unlike the playlists.
        div()
            .flex()
            .flex_col()
            .gap(m.space_3)
            .child(section_title(duckify_i18n::t("home.artists"), t).px(m.space_2))
            .child(list)
    };
    let sections = layout.shown().filter_map(|section| match section {
        HomeSection::TopSongs => (!picks.songs.is_empty())
            .then(|| top_songs(picks, shell, t, available_width).into_any_element()),
        HomeSection::NowPlaying => Some(hero(hero_vm, shell, t, available_width)),
        HomeSection::RecentlyPlayed => {
            let played = picks.recently_played.iter();
            let played = played.map(|p| played_tile(p, shell, t));
            row("home-recent", "home.recently_played", played.collect())
        }
        HomeSection::NewReleases => {
            let releases = picks.new_releases.iter();
            let releases = releases.map(|a| album_tile("home-new", a, shell, t));
            row("home-new", "home.new_releases", releases.collect())
        }
        HomeSection::MadeForYou => mixes("home-made", "home.made_for_you", &picks.made_for_you),
        HomeSection::TopMixes => mixes("home-mixes", "home.top_mixes", &picks.top_mixes),
        HomeSection::TopArtists => {
            (!picks.artists.is_empty()).then(|| top_artists().into_any_element())
        }
    });

    div()
        .flex()
        .flex_col()
        .gap(m.gap)
        .px(m.gap)
        .pt(m.page_top())
        .child(
            div()
                .px(m.space_2)
                .text_size(px(28.))
                .font_weight(FontWeight::BOLD)
                .text_color(c.text)
                .child(greeting.to_string()),
        )
        .children(sections)
}

/// Liked Songs, folders and top-level playlists as cards, or what the search found.
fn library_items(
    vm: &SidebarVm,
    rename: Option<(u64, &Entity<TextField>)>,
    shell: &Entity<ShellVm>,
    t: &Theme,
    cx: &App,
) -> Vec<AnyElement> {
    let mut playlists = Playlists::new(vm, shell, t, cx);
    let mut top_level = Vec::new();
    let mut out = Vec::new();
    let words = shell.read(cx).library_words(cx);
    let found = (!words.is_empty()).then(|| vm.find(&words, rename.map(|(id, _)| id)));
    for e in found.as_ref().unwrap_or(&vm.library) {
        match e {
            LibraryEntry::Saved { selected } => out.push(saved_tile(*selected, shell, t)),
            LibraryEntry::Folder {
                id,
                name,
                open,
                children,
            } => out.push(folder_tiles(
                *id,
                name,
                *open,
                children,
                rename.filter(|(r, _)| r == id).map(|(_, f)| f),
                &mut playlists,
                shell,
                t,
            )),
            LibraryEntry::Playlist(p) => top_level.push(p),
        }
    }
    if found.is_some() {
        // Without their neighbours they have no place to be moved to.
        out.extend(
            top_level
                .iter()
                .map(|p| playlist_link(p, shell, t).into_any_element()),
        );
        return out;
    }
    let cards = playlists.cards(None, &top_level);
    let tail = playlists.tail(None, cards.is_empty());
    out.extend(cards);
    out.extend(tail);
    out
}

/// "+": a new playlist or folder.
fn create_button(shell: &Entity<ShellVm>, t: &Theme) -> IconButton {
    let (c, m) = (t.colors, t.metrics.clone());
    let create = shell.clone();
    IconButton::new("library-page-create", IconName::Plus)
        .size(m.icon_button + px(4.))
        .icon_size(m.icon_md)
        .color(c.text)
        .on_click(move |w, cx| {
            let pos = w.mouse_position();
            create.update(cx, |s, cx| s.open_menu(MenuKind::Create, pos, cx));
        })
}

/// The library page: one of its tabs as a wrapping grid of cards.
pub fn render_library(
    vm: &SidebarVm,
    rename: Option<(u64, &Entity<TextField>)>,
    shell: &Entity<ShellVm>,
    focus: &FocusHandle,
    t: &Theme,
    window: &Window,
    cx: &App,
) -> impl IntoElement {
    let m = t.metrics.clone();
    let tab = shell.read(cx).library_tab();
    let search = page_search(shell, focus, t, window, cx);
    let header = |count: Option<usize>, create: Option<IconButton>| {
        // Next to the tabs, or under them in a narrow window.
        let tools = div()
            .flex()
            .flex_1()
            .justify_end()
            .gap(m.space_2)
            .children(search)
            .children(create);
        collection::library_header(count, tab, shell, t)
            .flex_wrap()
            .child(tools)
    };
    if tab != LibraryTab::Playlists {
        let (count, body) = collection::tab(tab, shell, t, cx);
        return div()
            .px(m.gap)
            .pt(m.page_top())
            .child(section(header(count, None), body, t));
    }
    let items = library_items(vm, rename, shell, t, cx);
    // While the playlists load, or without them, it is not known.
    let not_found = items.is_empty() && !vm.loading && vm.error.is_none();
    let grid = div()
        .flex()
        .flex_wrap()
        .items_start()
        .gap(m.space_2)
        .px(m.space_4)
        .children(items);
    let body = if vm.loading {
        div().child(loading_indicator(t, "library-loading"))
    } else if vm.error.is_some() {
        div().child(load_failed(t).px(m.space_6).pb(m.space_4))
    } else {
        div()
    }
    .child(grid)
    .when(not_found, |d| d.child(collection::not_found(t)));
    div()
        .flex()
        .flex_col()
        .px(m.gap)
        .pt(m.page_top())
        .child(library_section(
            header(Some(vm.playlists.len() + 1), Some(create_button(shell, t))),
            body,
            shell,
            t,
        ))
}
