//! Glavni prozor: sidebar + sadržaj + desni panel + tanka donja traka, i prečice.

use super::fading::Fading;
use super::greeting::DayPart;
use super::lyrics_scroll::LyricsScroll;
use super::side_panel::{SideKind, SideSlide};
use super::{
    api_key, artist, auth, devices, duplicates, engine, home, lyrics, menu, mini_player, notices,
    player_bar, player_choice, playlist_edit, queue, search, settings, sidebar, soloist_setup,
    track_list, update,
};
use crate::last_page::{LastPage, PageScroll};
use crate::shell_vm::{LinkOpened, LyricsState, ShellVm, SEEK_STEP};
use crate::vm::{
    ArtistVm, HomeLayout, ListView, NowPlayingVm, QueueVm, Route, SearchVm, SettingsVm, SidebarVm,
    TrackListVm,
};
use duckify_app::{AppHandle, AppState};
use duckify_components::{
    begin_frost, drags_window, draws_frame, text_field_key_bindings, window_edges, DragScroll,
    IconButton, IconName, SelectAll, TextField, TextFieldEvent, WindowCaption, TEXT_FIELD_CONTEXT,
};
use duckify_domain::{Track, TrackId};
use duckify_theme::{ActiveTheme, PlatformChrome, Theme};
use gpui::{
    actions, div, ease_out_quint, prelude::*, px, Animation, AnimationExt, AnyElement, App,
    Context, Div, Entity, FocusHandle, Focusable, FontWeight, KeyBinding, KeyDownEvent,
    ListAlignment, ListOffset, ListState, Pixels, SharedString, Subscription, Window,
    WindowControlArea,
};
use std::cell::Cell;
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

actions!(
    duckify,
    [
        TogglePlayback,
        SeekForward,
        SeekBackward,
        NextTrack,
        PreviousTrack,
        FocusSearch,
        OpenSaved,
        OpenSettings,
        ToggleMiniPlayer,
        GoBack,
        GoForward,
        ReloadPage,
        DialogConfirm,
        DialogCancel,
        Quit,
    ]
);

/// Key context glavnog prozora.
pub const SHELL_CONTEXT: &str = "DuckifyShell";

/// Cmd na macOS-u, Ctrl drugde. `KeyBinding::new` ne razume `secondary-`
/// (taj prefiks radi samo kroz `KeyBinding::load` sa `cx`), pa ga biramo ovde.
#[cfg(target_os = "macos")]
macro_rules! sec {
    ($k:literal) => {
        concat!("cmd-", $k)
    };
}
#[cfg(not(target_os = "macos"))]
macro_rules! sec {
    ($k:literal) => {
        concat!("ctrl-", $k)
    };
}

/// Sve prečice glavnog prozora.
pub fn key_bindings() -> Vec<KeyBinding> {
    let no_input = format!("{SHELL_CONTEXT} && !{TEXT_FIELD_CONTEXT}");
    vec![
        KeyBinding::new("enter", DialogConfirm, Some(&no_input)),
        KeyBinding::new("escape", DialogCancel, Some(&no_input)),
        KeyBinding::new(sec!("a"), SelectAll, Some(&no_input)),
        KeyBinding::new("space", TogglePlayback, Some(&no_input)),
        KeyBinding::new("right", SeekForward, Some(&no_input)),
        KeyBinding::new("left", SeekBackward, Some(&no_input)),
        // In a text field these move the cursor.
        KeyBinding::new(sec!("right"), NextTrack, Some(&no_input)),
        KeyBinding::new(sec!("left"), PreviousTrack, Some(&no_input)),
        KeyBinding::new(sec!("f"), FocusSearch, Some(SHELL_CONTEXT)),
        KeyBinding::new(sec!("l"), OpenSaved, Some(SHELL_CONTEXT)),
        KeyBinding::new(sec!("shift-m"), ToggleMiniPlayer, Some(SHELL_CONTEXT)),
        KeyBinding::new(sec!("["), GoBack, Some(SHELL_CONTEXT)),
        KeyBinding::new(sec!("]"), GoForward, Some(SHELL_CONTEXT)),
        KeyBinding::new(sec!("r"), ReloadPage, Some(SHELL_CONTEXT)),
    ]
}

pub fn bind_keys(app: AppHandle, cx: &mut App) {
    cx.bind_keys(key_bindings());
    cx.bind_keys(text_field_key_bindings());
    // Also from the mini player, so not in the hands of the full window.
    cx.bind_keys([KeyBinding::new(sec!(","), OpenSettings, None)]);
    cx.on_action(move |_: &OpenSettings, cx| {
        in_main_window(app.clone(), cx, |shell, _, cx| {
            shell.navigate(Route::Settings, cx)
        });
    });
    cx.on_action(|_: &Quit, cx| cx.quit());

    #[cfg(target_os = "macos")]
    cx.bind_keys([KeyBinding::new("cmd-q", Quit, None)]);
    #[cfg(target_os = "windows")]
    cx.bind_keys([KeyBinding::new("alt-f4", Quit, None)]);
}

/// Shows the full window, opened if needed, and runs `f` in it.
pub fn in_main_window(
    app: AppHandle,
    cx: &mut App,
    f: impl FnOnce(&mut Shell, &mut Window, &mut Context<Shell>) + 'static,
) {
    // A window that is handling the shortcut can be changed only once it is done with it.
    cx.defer(move |cx| {
        let opened = crate::main_window(cx);
        let opening = opened
            .is_none()
            .then(|| crate::open_main_window(app.clone(), cx));
        cx.spawn(async move |cx| {
            let window = match opening {
                Some(opening) => opening.await.ok(),
                None => opened,
            };
            if let Some(window) = window {
                let _ = window.update(cx, |shell, window, cx| {
                    window.activate_window();
                    f(shell, window, cx);
                });
            }
        })
        .detach();
        cx.activate(true);
    });
}

/// Ista deljena kolekcija (poredi se adresa, ne sadržaj). Stanje pravi novu samo
/// kad se nešto stvarno promeni.
#[derive(Clone)]
struct Shared<T>(Arc<T>);

impl<T> PartialEq for Shared<T> {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// Šta određuje izgled otvorene liste. Pozicija pesme se menja 4 puta u sekundi,
/// a lista od 500+ redova ne sme da se pravi iznova svaki put.
#[derive(Clone, PartialEq)]
struct ListKey {
    route: Route,
    view: ListView,
    lang: duckify_i18n::Lang,
    tracks: Option<Shared<Vec<Track>>>,
    liked: Shared<HashSet<TrackId>>,
    total: u32,
    complete: bool,
    error: bool,
    refreshing: bool,
    title: Option<String>,
    /// The album's artists, year and kind are known.
    album: bool,
    /// The album is in the library.
    saved: bool,
    /// Ime, opis i omot plejliste iz biblioteke, i da li je privatna.
    playlist: Option<(String, Option<String>, Option<String>, bool)>,
    current: Option<TrackId>,
}

impl ListKey {
    fn new(s: &AppState, route: &Route, view: &ListView) -> Self {
        let open = s.library.open.as_ref();
        let playlist = match route {
            Route::Playlist(id) => s.library.playlist(id).map(|p| {
                let cover = crate::vm::image_url(&p.images, crate::vm::COVER_LARGE);
                (p.name.clone(), p.description.clone(), cover, p.is_private())
            }),
            _ => None,
        };
        Self {
            route: route.clone(),
            view: view.clone(),
            lang: duckify_i18n::lang(),
            tracks: open.map(|l| Shared(l.tracks.clone())),
            liked: Shared(s.library.liked.clone()),
            total: open.map_or(0, |l| l.total),
            complete: open.is_some_and(|l| l.complete),
            error: open.is_some_and(|l| l.error.is_some()),
            refreshing: open.is_some_and(|l| l.refreshing),
            title: open.and_then(|l| l.title.clone()),
            album: open.is_some_and(|l| l.album.is_some()),
            saved: matches!(route, Route::Album(id) if s.library.has_album(id)),
            playlist,
            current: s.playback.track.clone(),
        }
    }
}

/// Keširan model liste i stanje virtuelnog skrola.
struct ListCache {
    key: ListKey,
    vm: Rc<TrackListVm>,
}

pub struct Shell {
    vm: Entity<ShellVm>,
    search: Entity<TextField>,
    focus: FocusHandle,
    list_state: ListState,
    list_route: Option<Route>,
    /// Search and order of the list as last drawn.
    list_view: ListView,
    /// Focus of the search field of the open playlist or of the library.
    list_field: Option<FocusHandle>,
    /// Where the list goes back to once enough of it has loaded, unless the user scrolls.
    list_wanted: Rc<Cell<Option<ListOffset>>>,
    /// The page on screen, and the scroll of those that are not song lists or Settings.
    page: Option<Route>,
    page_scroll: gpui::ScrollHandle,
    /// Left by the window closed before, until the first page is drawn.
    last: Option<LastPage>,
    list_cache: Option<ListCache>,
    /// Name field of the folder being renamed in the sidebar.
    rename_field: Option<(u64, Entity<TextField>)>,
    _rename_sub: Option<Subscription>,
    /// Focus of the open name field of an equalizer profile, a playlist or this device.
    name_field: Option<FocusHandle>,
    /// The proxy screen, while it is open.
    proxy_form: Option<Entity<super::proxy::ProxyForm>>,
    lyrics_scroll: LyricsScroll,
    side: SideSlide,
    /// Devices panel as last shown, drawn while it slides out.
    side_last_devices: Option<crate::shell_vm::DevicesMenu>,
    /// Menu as last shown, and when it closed (it fades out).
    last_menu: Fading<crate::shell_vm::Menu>,
    /// The same for the login and logout dialog.
    last_auth: Fading<crate::vm::AuthDialogVm>,
    /// The same for the guide to the API key.
    last_api_key: Fading<crate::vm::ApiKeyVm>,
    /// The same for the setup guide of Soloist.
    last_setup: Fading<crate::vm::SetupDialogVm>,
    /// The same for the choice of the player.
    last_choice: Fading<crate::vm::PlayerChoiceVm>,
    /// The same for the dialog about a new version.
    last_update: Fading<crate::vm::UpdateDialogVm>,
    last_duplicates: Fading<crate::vm::DuplicatesVm>,
    last_playlist_edit: Fading<crate::shell_vm::PlaylistEditVm>,
    last_connect_name: Fading<Entity<TextField>>,
    last_question: Fading<crate::vm::AddAgainVm>,
    settings_scroll: gpui::ScrollHandle,
    /// The Soloist section in Settings.
    engine_anchor: gpui::ScrollAnchor,
    /// Opening of Settings by the setup guide that was already scrolled for.
    setup_scrolled: Option<std::time::Instant>,
    /// Settings are to open at "About", which is at their end.
    about_wanted: bool,
    /// Time of day the greeting on Home is for.
    day_part: DayPart,
    _day_part_task: gpui::Task<()>,
    /// Liquid Glass under the player bar; `None` where the system has none.
    #[cfg(target_os = "macos")]
    glass: Option<super::glass_bar::Attached>,
    _subs: Vec<Subscription>,
}

impl Shell {
    /// `last`: where the window closed before was.
    pub(crate) fn new(
        vm: Entity<ShellVm>,
        last: Option<LastPage>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let hint = format!("{}F", cx.theme().platform.shortcut_prefix());
        // The results on screen are for this query.
        let query = match vm.read(cx) {
            vm if *vm.route() == Route::Search => vm.state().search.query.clone(),
            _ => String::new(),
        };
        let search = cx.new(|cx| {
            TextField::new(cx, duckify_i18n::t("search.placeholder"))
                .with_hint(hint)
                .with_text(query)
        });
        let vm_for_search = vm.clone();
        let subs = vec![
            cx.observe(&vm, |_, _, cx| cx.notify()),
            cx.subscribe(&search, move |_, _, e: &TextFieldEvent, cx| {
                vm_for_search.update(cx, |s, cx| match e {
                    TextFieldEvent::Changed(q) => s.search(q.clone(), cx),
                    TextFieldEvent::Submitted(q) => s.search_submitted(q.clone(), cx),
                });
            }),
            cx.subscribe_in(&vm, window, |this, _, _: &LinkOpened, window, cx| {
                // Leaving the field closes the recent searches.
                if this.search.focus_handle(cx).is_focused(window) {
                    this.focus.focus(window, cx);
                }
                this.search.update(cx, |f, cx| f.set_text("", cx));
            }),
        ];
        #[cfg(target_os = "macos")]
        {
            super::glass_bar::attach(&vm, window, cx);
            cx.on_release(|this, cx| {
                if let Some(glass) = this.glass.take() {
                    glass.close(cx);
                }
            })
            .detach();
        }
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let row = cx.theme().metrics.row_height;
        let settings_scroll = gpui::ScrollHandle::new();
        let list_state =
            ListState::new(0, ListAlignment::Top, row * 10.).with_uniform_item_height(row);
        let list_wanted = Rc::new(Cell::new(None));
        let wanted = list_wanted.clone();
        list_state.set_scroll_handler(move |_, _, _| wanted.set(None));
        Self {
            vm,
            search,
            focus,
            list_state,
            list_route: None,
            list_view: ListView::default(),
            list_field: None,
            list_wanted,
            page: None,
            page_scroll: gpui::ScrollHandle::new(),
            last,
            list_cache: None,
            rename_field: None,
            _rename_sub: None,
            name_field: None,
            proxy_form: None,
            lyrics_scroll: LyricsScroll::default(),
            side: SideSlide::new(),
            side_last_devices: None,
            last_menu: Fading::default(),
            last_auth: Fading::default(),
            last_api_key: Fading::default(),
            last_setup: Fading::default(),
            last_choice: Fading::default(),
            last_update: Fading::default(),
            last_duplicates: Fading::default(),
            last_playlist_edit: Fading::default(),
            last_connect_name: Fading::default(),
            last_question: Fading::default(),
            engine_anchor: gpui::ScrollAnchor::for_handle(settings_scroll.clone()),
            settings_scroll,
            setup_scrolled: None,
            about_wanted: false,
            day_part: DayPart::now(),
            _day_part_task: Self::follow_day_part(cx),
            #[cfg(target_os = "macos")]
            glass: None,
            _subs: subs,
        }
    }

    /// Takes the focus back from a text field, for the shortcuts.
    #[cfg(target_os = "macos")]
    pub(super) fn focus_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
    }

    #[cfg(target_os = "macos")]
    pub(super) fn set_glass(&mut self, glass: super::glass_bar::Attached, cx: &mut Context<Self>) {
        self.glass = Some(glass);
        cx.notify();
    }

    /// Puts the glass under the bar, `left` and `right` from the sides of the window.
    /// `false` = there is no glass to be seen, and the bar has to be painted here.
    /// `hidden`: there is no bar, or a dialog lies over the whole window. The glass is above
    /// everything that is drawn here, so it has to go for that time.
    #[cfg(target_os = "macos")]
    fn place_glass(
        &mut self,
        left: Pixels,
        right: Pixels,
        hidden: bool,
        t: &Theme,
        window: &Window,
        cx: &App,
    ) -> bool {
        let Some(glass) = &mut self.glass else {
            return false;
        };
        let (m, size) = (&t.metrics, window.viewport_size());
        glass.place(
            crate::glass::Placement {
                left: left.to_f64(),
                right: right.to_f64(),
                bottom: m.bar_margin_bottom.to_f64(),
                height: m.bar_height.to_f64(),
                radius: m.radius_xl.to_f64(),
                dark: t.appearance.is_dark(),
                visible: !hidden,
                window: (size.width.to_f64(), size.height.to_f64()),
            },
            cx,
        );
        !hidden
    }

    #[cfg(not(target_os = "macos"))]
    fn place_glass(
        &mut self,
        _: Pixels,
        _: Pixels,
        _: bool,
        _: &Theme,
        _: &Window,
        _: &App,
    ) -> bool {
        false
    }

    /// Whether the bar is on glass, also while a dialog hides it.
    fn has_glass(&self) -> bool {
        #[cfg(target_os = "macos")]
        return self.glass.is_some();
        #[cfg(not(target_os = "macos"))]
        false
    }

    /// Keeps the greeting right while the app stays open. The clock is checked often,
    /// not awaited: the computer may sleep, or change its time zone.
    fn follow_day_part(cx: &mut Context<Self>) -> gpui::Task<()> {
        cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(DAY_PART_CHECK).await;
            let updated = this.update(cx, |shell, cx| {
                let now = DayPart::now();
                if shell.day_part != now {
                    shell.day_part = now;
                    cx.notify();
                }
            });
            if updated.is_err() {
                return;
            }
        })
    }

    /// Model otvorene liste; pravi se iznova samo kad se promeni nešto vidljivo.
    fn track_list(
        &mut self,
        state: &AppState,
        route: &Route,
        liked: &HashSet<TrackId>,
        view: &ListView,
    ) -> Option<Rc<TrackListVm>> {
        let key = ListKey::new(state, route, view);
        if let Some(c) = self.list_cache.as_ref().filter(|c| c.key == key) {
            return Some(c.vm.clone());
        }
        let vm = Rc::new(TrackListVm::from_state(state, route, liked, view)?);
        self.list_cache = Some(ListCache {
            key,
            vm: vm.clone(),
        });
        Some(vm)
    }

    /// A page starts at its top, or where the window closed before left it.
    fn enter_page(&mut self, route: &Route) {
        if self.page.as_ref() == Some(route) {
            return;
        }
        self.page = Some(route.clone());
        let last = self.last.take().and_then(|l| l.scroll_of(route));
        self.list_wanted.set(match last {
            Some(PageScroll::List(top)) => Some(top),
            _ => None,
        });
        self.content_scroll(route).set_offset(match last {
            Some(PageScroll::Page(offset)) => offset,
            _ => gpui::Point::default(),
        });
    }

    fn content_scroll(&self, route: &Route) -> &gpui::ScrollHandle {
        if *route == Route::Settings {
            &self.settings_scroll
        } else {
            &self.page_scroll
        }
    }

    /// What the next window goes on from.
    pub(crate) fn last_page(&self, cx: &App) -> LastPage {
        let history = self.vm.read(cx).history().clone();
        let route = history.current();
        let scroll = if is_song_list(route) {
            let top = self.list_wanted.get();
            PageScroll::List(top.unwrap_or_else(|| self.list_state.logical_scroll_top()))
        } else {
            PageScroll::Page(self.content_scroll(route).offset())
        };
        LastPage { history, scroll }
    }

    /// Usklađuje broj stavki virtuelne liste; nova ruta kreće od vrha, a
    /// dodatno učitane pesme se dodaju na kraj bez skoka skrola.
    fn sync_list_state(&mut self, route: &Route, view: &ListView, count: usize, row: Pixels) {
        let old = self.list_state.item_count();
        let other_view = self.list_view != *view;
        if other_view {
            self.list_view = view.clone();
        }
        if self.list_route.as_ref() != Some(route) {
            self.list_route = Some(route.clone());
            self.list_state.reset_with_uniform_height(count, row);
        } else if other_view {
            // Other songs from the first one on. The header with the field stays put.
            let top = self.list_state.logical_scroll_top();
            self.list_wanted.set(None);
            self.list_state.reset_with_uniform_height(count, row);
            if top.item_ix == 0 {
                self.list_state.scroll_to(top);
            }
        } else if count > old {
            self.list_state.splice(old..old, count - old);
        } else if count < old {
            // A list that changed on the server starts over with its first page.
            let top = self.list_wanted.get();
            let top = top.unwrap_or_else(|| self.list_state.logical_scroll_top());
            self.list_wanted.set(Some(top));
            self.list_state.reset_with_uniform_height(count, row);
        } else {
            return;
        }
        if let Some(top) = self.list_wanted.get() {
            // Not there yet: the end of the list, which asks for the next page.
            self.list_state.scroll_to(top);
            // The rows below it have to fill the window too, or it ends up lower down.
            if top.item_ix + ROWS_BELOW <= count {
                self.list_wanted.set(None);
            }
        }
    }

    /// The shortcuts need the focus back when the search field of a page goes away: with
    /// the page, or scrolled out of the window in a list of songs.
    fn sync_list_field(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let vm = self.vm.read(cx);
        let field = vm.list_search().map(|f| f.read(cx).focus_handle(cx));
        let scrolled = is_song_list(vm.route()) && self.list_state.logical_scroll_top().item_ix > 0;
        let gone = self.list_field != field || scrolled;
        let old = std::mem::replace(&mut self.list_field, field);
        if gone && old.is_some_and(|f| f.is_focused(window)) {
            self.focus.focus(window, cx);
        }
    }

    fn header_mac(
        &self,
        t: &Theme,
        can_back: bool,
        can_fwd: bool,
        queue_open: bool,
        search: Div,
    ) -> impl IntoElement {
        let (c, m) = (t.colors, t.metrics.clone());
        let (v1, v2, v3) = (self.vm.clone(), self.vm.clone(), self.vm.clone());
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(m.space_2)
            .h(m.titlebar_height)
            .px(m.space_4)
            .when(m.traffic_light_inset > Pixels::ZERO, |d| {
                d.pl(BESIDE_TRAFFIC_LIGHTS - m.sidebar_width)
            })
            .window_control_area(WindowControlArea::Drag)
            .child(
                IconButton::new("nav-back", IconName::Back)
                    .size(m.icon_button + gpui::px(6.))
                    .icon_size(m.icon_md + gpui::px(2.))
                    .color(if can_back { c.text } else { c.text_muted })
                    .on_click(move |_, cx| v1.update(cx, |s, cx| s.back(cx))),
            )
            .child(
                IconButton::new("nav-forward", IconName::Forward)
                    .size(m.icon_button + gpui::px(6.))
                    .icon_size(m.icon_md + gpui::px(2.))
                    .color(if can_fwd { c.text } else { c.text_muted })
                    .on_click(move |_, cx| v2.update(cx, |s, cx| s.forward(cx))),
            )
            .child(div().flex_1())
            .child(search)
            .child(div().flex_1())
            .child(
                IconButton::new("toggle-queue", IconName::Queue)
                    .size(m.icon_button)
                    .icon_size(m.icon_md)
                    .pressed(queue_open)
                    .on_click(move |_, cx| v3.update(cx, |s, cx| s.toggle_queue(cx))),
            )
    }

    /// The search field. While it is focused and empty, the recent searches hang under it.
    fn search_box(&self, t: &Theme, window: &Window, cx: &Context<Self>) -> Div {
        let m = &t.metrics;
        let field = self.search.read(cx);
        let open = field.text().is_empty() && field.focus_handle(cx).is_focused(window);
        let recent = &self.vm.read(cx).state().recent_searches;
        div()
            .relative()
            .w(m.search_width)
            .min_w(Pixels::ZERO)
            // The first Escape clears the field, the next one leaves it.
            .capture_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                if e.keystroke.key == "escape" && this.search.read(cx).text().is_empty() {
                    this.focus.focus(window, cx);
                    cx.stop_propagation();
                }
            }))
            .child(self.search.clone())
            .when(open && !recent.is_empty(), |d| {
                d.child(search::recent_list(
                    recent,
                    &self.search,
                    &self.focus,
                    &self.vm,
                    t,
                ))
            })
    }

    /// Windows i Linux: nazad, ime aplikacije, pretraga u sredini, dugmad prozora desno.
    fn titlebar(&self, t: &Theme, can_back: bool, search: Div, caption: bool) -> impl IntoElement {
        let (c, m) = (t.colors, t.metrics.clone());
        let v = self.vm.clone();
        div()
            .flex()
            .flex_none()
            .items_center()
            .h(m.titlebar_height)
            .pl(m.space_3)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(m.space_3)
                    .flex_none()
                    .child(
                        IconButton::new("nav-back", IconName::Back)
                            .size(m.icon_button + gpui::px(6.))
                            .icon_size(m.icon_md + gpui::px(2.))
                            .color(if can_back { c.text } else { c.text_muted })
                            .on_click(move |_, cx| v.update(cx, |s, cx| s.back(cx))),
                    )
                    .child(
                        div()
                            .text_size(m.text_small)
                            .text_color(c.text)
                            .child("Duckify"),
                    ),
            )
            .child(drags_window(div().flex_1().h_full()))
            .child(search)
            .child(drags_window(div().flex_1().h_full()))
            .when(caption, |d| d.child(WindowCaption::new()))
    }

    /// What is left of the title bar over lyrics that fill the window.
    fn window_buttons(t: &Theme) -> Div {
        div()
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .flex()
            .h(t.metrics.titlebar_height)
            .child(drags_window(div().flex_1().h_full()))
            .child(WindowCaption::new())
    }

    /// Keeps the folder name field in step with the folder being renamed.
    fn sync_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.vm.read(cx).renaming();
        match target {
            None => {
                self.rename_field = None;
                self._rename_sub = None;
            }
            Some(id) if self.rename_field.as_ref().map(|(r, _)| *r) != Some(id) => {
                let name = self
                    .vm
                    .read(cx)
                    .layout()
                    .folder(id)
                    .map(|f| f.name.clone())
                    .unwrap_or_default();
                let field = cx.new(|cx| {
                    let mut f = TextField::new(cx, duckify_i18n::t("sidebar.new_folder"));
                    f.set_text(name, cx);
                    f
                });
                let vm = self.vm.clone();
                self._rename_sub =
                    Some(cx.subscribe(&field, move |_, _, e: &TextFieldEvent, cx| {
                        if let TextFieldEvent::Submitted(text) = e {
                            let text = text.clone();
                            vm.update(cx, |s, cx| s.finish_rename(Some(text), cx));
                        }
                    }));
                field.read(cx).focus_handle(cx).focus(window, cx);
                self.rename_field = Some((id, field));
            }
            Some(_) => {}
        }
    }

    /// The proxy screen starts from the saved settings every time it opens.
    fn sync_proxy_form(&mut self, cx: &mut Context<Self>) {
        if *self.vm.read(cx).route() != Route::SettingsProxy {
            self.proxy_form = None;
        } else if self.proxy_form.is_none() {
            let hook = crate::hook(cx, |h| h.proxy.clone());
            self.proxy_form = hook.map(|h| cx.new(|cx| super::proxy::ProxyForm::new(h, cx)));
        }
    }

    /// Enter or Escape in an open dialog. Without one Escape closes the menu or clears the
    /// selected songs; otherwise the key goes on.
    fn dialog_key(&mut self, confirm: bool, cx: &mut Context<Self>) {
        if let Some(d) = self.vm.read(cx).api_key_dialog(cx) {
            self.vm.update(cx, |s, cx| match d {
                _ if !confirm => s.close_api_key(cx),
                crate::vm::ApiKeyVm::Form(_) => s.submit_api_key(cx),
                crate::vm::ApiKeyVm::Waiting(_) => s.app().reopen_browser(),
            });
            return;
        }
        if let Some(d) = self.vm.read(cx).setup_dialog(cx) {
            let (_, action) = d.cancel.filter(|_| !confirm).unwrap_or(d.primary);
            self.vm.update(cx, |s, cx| s.setup_action(action, cx));
            return;
        }
        if self.vm.read(cx).player_choice(cx).is_some() {
            // Neither player is the main one, so Enter picks nothing.
            if !confirm {
                self.vm.update(cx, |s, cx| s.choose_player(false, cx));
            }
            return;
        }
        if let Some(d) = self.vm.read(cx).update_dialog(cx) {
            let button = if confirm { d.primary } else { d.cancel };
            if let Some((_, action)) = button {
                self.vm.update(cx, |s, cx| s.update_action(action, cx));
            }
            return;
        }
        if let Some(q) = self.vm.read(cx).add_question(cx) {
            let main = q.buttons.last().filter(|_| confirm);
            let answer = main.map_or(duckify_app::AddAnswer::Nothing, |(_, answer)| *answer);
            self.vm.read(cx).app().answer_add(answer);
            return;
        }
        if self.vm.read(cx).playlist_edit_dialog(cx).is_some() {
            self.vm.update(cx, |s, cx| {
                if confirm {
                    s.save_playlist_edit(cx);
                } else {
                    s.close_playlist_edit(cx);
                }
            });
            return;
        }
        if self.vm.read(cx).connect_name_dialog(cx).is_some() {
            self.vm.update(cx, |s, cx| {
                if confirm {
                    s.finish_connect_name(cx);
                } else {
                    s.cancel_connect_name(cx);
                }
            });
            return;
        }
        if self.vm.read(cx).duplicates_dialog(cx).is_some() {
            self.vm.update(cx, |s, cx| {
                if confirm {
                    s.remove_duplicates(cx);
                } else {
                    s.close_duplicates(cx);
                }
            });
            return;
        }
        let Some(d) = self.vm.read(cx).auth_dialog() else {
            if confirm || !self.vm.update(cx, |s, cx| s.escape(cx)) {
                cx.propagate();
            }
            return;
        };
        let (_, action) = if confirm { d.primary } else { d.cancel };
        self.vm.update(cx, |s, cx| s.auth_action(action, cx));
    }

    pub fn navigate(&mut self, route: Route, cx: &mut Context<Self>) {
        self.vm.update(cx, |s, cx| s.navigate(route, cx));
    }

    fn home_page(
        &self,
        s: &AppState,
        playing: bool,
        layout: &HomeLayout,
        width: Pixels,
        t: &Theme,
    ) -> AnyElement {
        let name = match &s.session {
            duckify_app::SessionStatus::LoggedIn(u) => u.display_name.as_deref(),
            _ => None,
        };
        home::render(
            &self.day_part.greeting(name),
            &home::Picks::from_state(s),
            &home::Hero::from_state(s, playing),
            layout,
            &self.vm,
            t,
            width,
        )
        .into_any_element()
    }

    /// With `buttons_over` the buttons of the window lie over lyrics that fill it.
    fn lyrics_page(&mut self, vm: &ShellVm, buttons_over: bool, t: &Theme, cx: &App) -> AnyElement {
        let playback = &vm.state().playback;
        let (found, full) = (vm.current_lyrics(), vm.lyrics_full());
        if let (Some(id), Some(LyricsState::Ready(l))) = (&playback.track, found) {
            // Before the first line, and for lyrics without times: the top.
            let ix = l.line_at(playback.position).unwrap_or(0);
            self.lyrics_scroll
                .follow(id.clone(), ix, full, !cx.reduce_motion());
        }
        self.lyrics_scroll.step();
        let top_inset = if buttons_over && full {
            t.metrics.titlebar_height
        } else {
            Pixels::ZERO
        };
        let song = playback.track.as_ref();
        let body_key = format!(
            "{}-{}",
            song.map_or_else(String::new, |t| t.to_string()),
            match found {
                None | Some(LyricsState::Loading) => "loading",
                Some(LyricsState::Ready(_)) => "ready",
                _ => "other",
            }
        );
        lyrics::render(
            vm.state().current_track().map(lyrics::LyricsHeader::from),
            found,
            body_key,
            playback.position,
            full,
            top_inset,
            self.lyrics_scroll.handle(),
            &self.vm,
            t,
        )
        .into_any_element()
    }

    fn settings_page(&self, vm: &ShellVm, t: &Theme, window: &Window, cx: &App) -> AnyElement {
        let engine_mark = soloist_setup::Mark {
            strength: vm.setup_marked().map_or(0., soloist_setup::mark_strength),
            anchor: self.engine_anchor.clone(),
        };
        if engine_mark.strength > 0. {
            window.request_animation_frame();
        }
        let mode = crate::appearance::mode(cx);
        settings::render(
            &SettingsVm::from_state(vm.state(), mode, t.accent_palette),
            settings::Parts {
                open: vm.dropdown(),
                api_key: crate::vm::key_line(&vm.state().api_key),
                cache: crate::hook(cx, |h| h.cache_dir.clone()).map(|dir| (dir, vm.cache_bytes())),
                liquid_glass: vm.liquid_glass(cx),
                equalizer: crate::hook(cx, |h| h.equalizer.clone()).is_some(),
                crossfade: crate::hook(cx, |h| h.crossfade.clone()),
                engine: crate::hook(cx, |h| h.engine.clone()),
                engine_mark,
                proxy: crate::hook(cx, |h| h.proxy.clone()),
                updates: crate::hook(cx, |h| h.updates.clone()),
                autostart: crate::hook(cx, |h| h.autostart.clone()),
                listenbrainz: crate::hook(cx, |h| h.listenbrainz.clone()),
            },
            &self.vm,
            t,
        )
    }

    #[cfg(any(target_os = "macos", test))]
    pub fn show_about(&mut self, cx: &mut Context<Self>) {
        self.about_wanted = true;
        self.navigate(Route::Settings, cx);
        cx.notify();
    }

    fn focus_search(&mut self, _: &FocusSearch, window: &mut Window, cx: &mut Context<Self>) {
        let field = self.search.read(cx);
        let handle = field.focus_handle(cx);
        // Back to the results of what is typed; an empty field leaves the page alone.
        if !field.text().is_empty() {
            self.vm.update(cx, |s, cx| s.navigate(Route::Search, cx));
        }
        handle.focus(window, cx);
    }
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let frosted = {
            let vm = self.vm.read(cx);
            vm.has_song() && (self.has_glass() || vm.liquid_glass(cx) == Some(true))
        };
        begin_frost(frosted, window, cx);
        self.sync_rename(window, cx);
        self.sync_proxy_form(cx);
        let opened = {
            let vm = self.vm.read(cx);
            (vm.auth_dialog().is_some() && !self.last_auth.is_open())
                || (vm.api_key_dialog(cx).is_some() && !self.last_api_key.is_open())
                || (vm.setup_dialog(cx).is_some() && !self.last_setup.is_open())
                || (vm.player_choice(cx).is_some() && !self.last_choice.is_open())
                || (vm.update_dialog(cx).is_some() && !self.last_update.is_open())
                || (vm.duplicates_dialog(cx).is_some() && !self.last_duplicates.is_open())
                || (vm.add_question(cx).is_some() && !self.last_question.is_open())
        };
        if opened {
            // Enter and Escape belong to the dialog, not to the search field.
            self.focus.focus(window, cx);
        }
        let name_field = self.vm.read(cx).eq_naming();
        let name_field = name_field.map(|n| n.field.read(cx).focus_handle(cx));
        let name_field = name_field.or_else(|| {
            let field = self.vm.read(cx).connect_name_dialog(cx)?;
            Some(field.read(cx).focus_handle(cx))
        });
        let name_field = name_field.or_else(|| {
            let edit = self.vm.read(cx).playlist_edit_dialog(cx)?;
            let fields = [edit.description, edit.name].map(|f| f.read(cx).focus_handle(cx));
            let [description, name] = fields;
            Some(if description.is_focused(window) {
                description
            } else {
                name
            })
        });
        let name_field = name_field.or_else(|| {
            let vm = self.vm.read(cx);
            let form = matches!(vm.api_key_dialog(cx), Some(crate::vm::ApiKeyVm::Form(_)));
            let field = vm.api_key_field().filter(|_| form)?;
            Some(field.read(cx).focus_handle(cx))
        });
        if let Some(closed) = self.name_field.take().filter(|_| name_field.is_none()) {
            // The shortcuts need the focus back, unless something else has it already.
            if closed.is_focused(window) {
                self.focus.focus(window, cx);
            }
        }
        self.name_field = name_field;
        self.sync_list_field(window, cx);
        let marked = self.vm.read(cx).setup_marked();
        if marked != self.setup_scrolled {
            self.setup_scrolled = marked;
            self.engine_anchor.scroll_to(window, cx);
        }
        let t = cx.theme().clone();
        let (c, m) = (t.colors, t.metrics.clone());
        let shell_vm = self.vm.clone();
        // Let go outside the library, nobody else hears about it.
        if !cx.has_active_drag() && shell_vm.read(cx).playlist_drag().is_some() {
            shell_vm.update(cx, |s, _| s.end_playlist_drag());
        }
        if !cx.has_active_drag() && shell_vm.read(cx).pin_drag().is_some() {
            shell_vm.update(cx, |s, _| s.end_pin_drag());
        }
        if !cx.has_active_drag() && shell_vm.read(cx).section_drag().is_some() {
            shell_vm.update(cx, |s, _| s.end_section_drag());
        }
        let vm = shell_vm.read(cx);
        let state = vm.state();
        let route = vm.route().clone();
        let liked = vm.liked();
        let windows = t.metrics.chrome == PlatformChrome::Caption;
        let queue_open = vm.queue_open();
        let dragging_playlist = vm.playlist_drag().is_some();
        let devices_panel = vm.devices_menu().cloned().map(|mut m| {
            m.connect = state.library.connect.clone();
            m.elsewhere = state.plays_elsewhere();
            m.playing = !state.plays_elsewhere()
                && state.playback.status == duckify_app::PlaybackStatus::Playing;
            m
        });
        let (can_back, can_fwd) = (vm.history().can_back(), vm.history().can_forward());
        let app = vm.app().clone();

        let sidebar_vm = SidebarVm::from_state(state, &route, true, vm.layout());
        self.last_menu.follow(vm.menu().cloned());
        self.last_auth.follow(vm.auth_dialog());
        self.last_api_key.follow(vm.api_key_dialog(cx));
        self.last_setup.follow(vm.setup_dialog(cx));
        self.last_choice.follow(vm.player_choice(cx));
        self.last_update.follow(vm.update_dialog(cx));
        self.last_duplicates.follow(vm.duplicates_dialog(cx));
        self.last_playlist_edit.follow(vm.playlist_edit_dialog(cx));
        self.last_connect_name.follow(vm.connect_name_dialog(cx));
        self.last_question.follow(vm.add_question(cx));
        let has_song = vm.has_song();
        // Glass would lie over a popup menu, so the menu stays above the bar.
        let below_menu = if has_song && self.has_glass() {
            m.bar_clearance()
        } else {
            Pixels::ZERO
        };
        let overlays = [
            self.last_menu.render(window, cx, |menu, closing| {
                menu::render(menu, closing, below_menu, &shell_vm, &t, cx)
            }),
            self.last_duplicates.render(window, cx, |d, closing| {
                let height = window.viewport_size().height;
                duplicates::render(d, closing, height, &shell_vm, &t, cx)
            }),
            self.last_playlist_edit.render(window, cx, |d, closing| {
                playlist_edit::render(d, closing, &shell_vm, &t, cx)
            }),
            self.last_connect_name.render(window, cx, |field, closing| {
                engine::name_dialog(field, closing, &shell_vm, &t, cx)
            }),
            self.last_question.render(window, cx, |d, closing| {
                duplicates::question(d, closing, &shell_vm, &t, cx)
            }),
            self.last_auth.render(window, cx, |d, closing| {
                auth::render(d, closing, &shell_vm, &t, cx)
            }),
            self.last_api_key.render(window, cx, |d, closing| {
                let (field, copied) = (vm.api_key_field(), vm.link_copied());
                let height = window.viewport_size().height;
                api_key::render(d, field, copied, closing, height, &shell_vm, &t, cx)
            }),
            self.last_setup.render(window, cx, |d, closing| {
                soloist_setup::render(d, closing, &shell_vm, &t, cx)
            }),
            self.last_choice.render(window, cx, |d, closing| {
                player_choice::render(d, closing, &shell_vm, &t, cx)
            }),
            self.last_update.render(window, cx, |d, closing| {
                update::render(d, closing, &shell_vm, &t, cx)
            }),
        ];
        // Traka je široka koliko kolona sadržaja (bočna traka se krije u punom prikazu teksta).
        let lyrics_full = vm.lyrics_full();
        let sidebar_width = if lyrics_full {
            Pixels::ZERO
        } else {
            m.sidebar_width
        };
        let motion = !cx.reduce_motion();
        let current = match (&devices_panel, queue_open) {
            _ if lyrics_full => None,
            (Some(_), _) => Some(SideKind::Devices),
            (None, true) => Some(SideKind::Queue),
            (None, false) => None,
        };
        self.side.follow(current);
        if let Some(d) = &devices_panel {
            self.side_last_devices = Some(d.clone());
        }
        let side = self.side.frame(motion);
        if side.is_some_and(|f| f.moving) {
            window.request_animation_frame();
        }
        // The bar begins where the page does, and ends with the page or the side panel next to it.
        let bar_width = window.viewport_size().width - sidebar_width - m.bar_margin_x * 2.;
        // The first one is the menu, which stays clear of the bar.
        let covered = overlays.iter().skip(1).any(Option::is_some);
        let on_glass = self.place_glass(
            sidebar_width + m.bar_margin_x,
            m.bar_margin_x,
            covered || !has_song,
            &t,
            window,
            cx,
        );
        // Without the bar the side panels need no room for it.
        let under_bar = self.has_glass() || !has_song;
        self.enter_page(&route);
        if route == Route::Settings && std::mem::take(&mut self.about_wanted) {
            self.settings_scroll.scroll_to_bottom();
        }
        let rename_field = self.rename_field.clone();
        let rename = rename_field.as_ref().map(|(id, f)| (*id, f));
        let now = NowPlayingVm::from_state(state, liked);
        let show_now_playing_in_queue = route != Route::Home;
        let queue_vm = queue_open.then(|| QueueVm::from_state(state));
        let notices = state.notices.clone();

        let content = match &route {
            Route::Home => {
                let side_panel_width = if queue_open || devices_panel.is_some() {
                    m.queue_width
                } else {
                    Pixels::ZERO
                };
                let width = window.viewport_size().width - m.sidebar_width - side_panel_width;
                self.home_page(state, now.playing, &vm.home_layout(cx), width, &t)
            }
            Route::Library => {
                home::render_library(&sidebar_vm, rename, &self.vm, &self.focus, &t, window, cx)
                    .into_any_element()
            }
            Route::Artist(_) => match ArtistVm::from_state(state, &route, liked) {
                Some(vm) => artist::render(&vm, &self.vm, &t, cx).into_any_element(),
                None => div().into_any_element(),
            },
            Route::Search => search::render(&SearchVm::from_state(state, liked), &self.vm, &t, cx)
                .into_any_element(),
            Route::Settings => self.settings_page(vm, &t, window, cx),
            Route::SettingsEqualizer => match super::equalizer::EqView::read(vm, cx) {
                Some(eq) => super::equalizer::render(&eq, &self.vm, &t),
                None => div().into_any_element(),
            },
            Route::SettingsCrossfade => match crate::hook(cx, |h| h.crossfade.clone()) {
                Some(crossfade) => super::crossfade::render(&crossfade, &t),
                None => div().into_any_element(),
            },
            Route::SettingsHome => {
                let (layout, drag) = (vm.home_layout(cx), vm.section_drag());
                super::home_layout::render(&layout, drag, &self.vm, &t).into_any_element()
            }
            Route::SettingsShortcuts => super::shortcuts::render(&t).into_any_element(),
            Route::SettingsProxy => div().children(self.proxy_form.clone()).into_any_element(),
            Route::Saved | Route::Playlist(_) | Route::Album(_) | Route::Lyrics => {
                div().into_any_element()
            }
        };
        // A desktop that draws its own title bar has the buttons in it.
        let caption = windows && (cfg!(not(target_os = "linux")) || draws_frame(window));
        // macOS hides the traffic lights while the window is full screen.
        let traffic_lights = m.traffic_light_inset > Pixels::ZERO && !window.is_fullscreen();
        let buttons_over = caption || traffic_lights;
        let lyrics_on = vm.lyrics_visible();
        let needs_key = vm.needs_api_key();
        let lyrics_view = lyrics_on.then(|| self.lyrics_page(vm, buttons_over, &t, cx));
        if self.lyrics_scroll.is_gliding() || self.vm.read(cx).volume_animating() {
            window.request_animation_frame();
        }
        let view = self.vm.read(cx).list_view(cx);
        let list = if is_song_list(&route) {
            self.track_list(state, &route, liked, &view)
        } else {
            self.list_route = None;
            None
        };

        let main_scroll = match (lyrics_view, list) {
            (Some(view), _) => view,
            // Lista pesama ima svoj (virtuelni) skrol.
            (None, Some(list_vm)) => {
                let count = track_list::item_count(&list_vm);
                self.sync_list_state(&route, &view, count, m.row_height);
                div()
                    .flex_1()
                    .min_w(Pixels::ZERO)
                    .h_full()
                    .child(track_list::render(
                        list_vm,
                        &self.list_state,
                        &self.vm,
                        &self.focus,
                        &t,
                        window,
                        cx,
                    ))
                    .into_any_element()
            }
            (None, None) => div()
                .id("content")
                .flex_1()
                .min_w(Pixels::ZERO)
                .h_full()
                .overflow_y_scroll()
                .track_scroll(self.content_scroll(&route))
                // A sideways swipe on a card row must not move the page.
                .restrict_scroll_to_axis()
                .child(div().pb(m.bar_clearance()).child(content))
                .into_any_element(),
        };

        // A new page fades in and rises a little; side panels slide in from the right.
        let page = div()
            .relative()
            .flex()
            .flex_1()
            .min_w(Pixels::ZERO)
            .h_full()
            .child(main_scroll)
            .when(route == Route::Library && dragging_playlist, |d| {
                let handle = self.content_scroll(&route);
                let scroll = DragScroll::new("content-drag-scroll", handle, gpui::Axis::Vertical);
                d.child(scroll.end_inset(m.bar_clearance()))
            });
        let page = if motion {
            page.with_animation(
                SharedString::from(format!("page-{route:?}")),
                Animation::new(Duration::from_millis(260)).with_easing(ease_out_quint()),
                |d, v| d.opacity(v).top(px(14. * (1. - v))),
            )
            .into_any_element()
        } else {
            page.into_any_element()
        };
        let side_panel = side.and_then(|frame| {
            let panel = match frame.kind {
                SideKind::Queue => queue::render(
                    &queue_vm
                        .clone()
                        .unwrap_or_else(|| QueueVm::from_state(state)),
                    &self.vm,
                    &t,
                    show_now_playing_in_queue,
                    under_bar,
                    window,
                    cx,
                )
                .into_any_element(),
                SideKind::Devices => {
                    let menu = devices_panel.clone().or(self.side_last_devices.clone())?;
                    devices::render(&menu, &self.vm, under_bar, &t).into_any_element()
                }
            };
            Some(frame.render(panel, &t))
        });
        let body = div()
            .flex()
            .flex_1()
            .min_h(Pixels::ZERO)
            .child(page)
            .children(side_panel);

        let content_column = div()
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(Pixels::ZERO)
            .h_full()
            .when(!windows && !lyrics_full, |d| {
                d.child(self.header_mac(
                    &t,
                    can_back,
                    can_fwd,
                    queue_open,
                    self.search_box(&t, window, cx),
                ))
            })
            .when(needs_key && !lyrics_full, |d| {
                d.child(api_key::banner(&self.vm, &t))
            })
            .child(body)
            .child(notices::render(&notices, &app, &t))
            .when(on_glass, |d| {
                // The glass of macOS blurs this once more. It gets softer and calmer colors
                // than those of the page, so that text on it can be read.
                d.child(
                    div()
                        .absolute()
                        .left(m.bar_margin_x)
                        .right(m.bar_margin_x)
                        .bottom(m.bar_margin_bottom)
                        .h(m.bar_height)
                        .child(player_bar::frost(gpui::px(3.), &t)),
                )
            })
            .when(has_song && !on_glass, |d| {
                let surface = player_bar::Surface::Painted { frosted };
                d.child(player_bar::of_shell(&self.vm, surface, bar_width, &t, cx))
            });

        let root =
            div()
                .id("duckify")
                .key_context(SHELL_CONTEXT)
                .track_focus(&self.focus)
                .size_full()
                .flex()
                .bg(c.window_bg)
                .text_color(c.text)
                .text_size(m.text_base)
                .font_family(m.font_family.clone())
                .capture_any_mouse_down(
                    cx.listener(|this, _, _, cx| this.vm.update(cx, |s, cx| s.cancel_name(cx))),
                )
                // The sidebar is narrow, so a pin may be let go next to it.
                .on_drop(cx.listener(|this, _: &sidebar::PinDragMark, _, cx| {
                    this.vm.update(cx, |s, cx| s.drop_pin(cx))
                }))
                .on_action(cx.listener(|this, _: &TogglePlayback, _, cx| {
                    this.vm.read(cx).app().toggle_pause()
                }))
                .on_action(cx.listener(|this, _: &SeekForward, _, cx| {
                    this.vm.read(cx).app().seek_by(SEEK_STEP, true)
                }))
                .on_action(cx.listener(|this, _: &SeekBackward, _, cx| {
                    this.vm.read(cx).app().seek_by(SEEK_STEP, false)
                }))
                .on_action(cx.listener(|this, _: &NextTrack, _, cx| this.vm.read(cx).app().next()))
                .on_action(
                    cx.listener(|this, _: &PreviousTrack, _, cx| this.vm.read(cx).app().previous()),
                )
                .on_action(cx.listener(Self::focus_search))
                .on_action(cx.listener(|this, _: &ToggleMiniPlayer, window, cx| {
                    mini_player::open(&this.vm, window, cx)
                }))
                .on_action(cx.listener(|this, _: &DialogConfirm, _, cx| this.dialog_key(true, cx)))
                .on_action(cx.listener(|this, _: &DialogCancel, _, cx| this.dialog_key(false, cx)))
                // In a text field this selects its text.
                .on_action(cx.listener(|this, _: &SelectAll, _, cx| {
                    this.vm.update(cx, |s, cx| s.select_all_songs(cx))
                }))
                .on_action(cx.listener(|this, _: &OpenSaved, _, cx| {
                    this.vm.update(cx, |s, cx| s.navigate(Route::Saved, cx))
                }))
                .on_action(
                    cx.listener(|this, _: &GoBack, _, cx| this.vm.update(cx, |s, cx| s.back(cx))),
                )
                .on_action(cx.listener(|this, _: &GoForward, _, cx| {
                    this.vm.update(cx, |s, cx| s.forward(cx))
                }))
                .on_action(cx.listener(|this, _: &ReloadPage, _, cx| {
                    this.vm.update(cx, |s, cx| s.reload(cx))
                }))
                .on_click(cx.listener(|this, _, window, cx| {
                    // Klik na polje za pretragu ne sme da mu vrati fokus nazad na
                    // prozor (fokus je dobilo na pritisak, klik stiže na otpuštanje).
                    let search = this.search.read(cx).focus_handle(cx);
                    if !search.contains_focused(window, cx) {
                        this.focus.focus(window, cx)
                    }
                }));

        if windows && lyrics_full {
            // Lyrics fill the whole window; its buttons lie over them.
            root.child(content_column)
                .when(caption, |d| d.child(Self::window_buttons(&t)))
        } else if windows {
            // The title bar on top; below it the icon rail and the page, on one background.
            root.flex_col()
                .child(self.titlebar(&t, can_back, self.search_box(&t, window, cx), caption))
                .child(
                    div()
                        .flex()
                        .flex_1()
                        .min_h(Pixels::ZERO)
                        .child(sidebar::render(&sidebar_vm, on_glass, &self.vm, &t, cx))
                        .child(
                            div()
                                .flex()
                                .flex_1()
                                .min_w(Pixels::ZERO)
                                .h_full()
                                .child(content_column),
                        ),
                )
        } else {
            root.when(!lyrics_full, |d| {
                d.child(sidebar::render(&sidebar_vm, on_glass, &self.vm, &t, cx))
            })
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w(Pixels::ZERO)
                    .h_full()
                    .child(content_column),
            )
        }
        .font_weight(FontWeight::NORMAL)
        .children(overlays.into_iter().flatten())
        .children(window_edges(window, c.separator))
    }
}

/// Where the Back button starts on macOS. The traffic lights are wider than the sidebar.
const BESIDE_TRAFFIC_LIGHTS: Pixels = gpui::px(88.);

/// More rows than fit in a window.
const ROWS_BELOW: usize = 50;

/// How often the time of day is checked for the greeting on Home.
const DAY_PART_CHECK: std::time::Duration = std::time::Duration::from_secs(30);

/// Pages with a virtual list, which has a scroll of its own.
fn is_song_list(route: &Route) -> bool {
    matches!(route, Route::Saved | Route::Playlist(_) | Route::Album(_))
}

#[cfg(test)]
mod key_tests {
    /// `KeyBinding::new` panikuje na neispravnoj prečici; ovaj test to hvata pre pokretanja.
    #[test]
    fn all_bindings_parse() {
        assert_eq!(super::key_bindings().len(), 14);
    }
}
