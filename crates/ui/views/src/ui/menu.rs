//! Popup menus: "+" in the library, right-click on a playlist, folder or track.
//! One menu at a time; it closes on a pick or a click outside it.

use crate::shell_vm::{Menu, MenuKind, ShellVm, TracksStep};
use crate::vm::{Route, ShareLink, Sort, SortBy};
use duckify_app::{QueueLocation, Radio};
use duckify_components::{Icon, IconName, TextField};
use duckify_domain::{PlaylistId, Track, TrackId};
use duckify_theme::Theme;
use gpui::{
    anchored, deferred, div, point, prelude::*, px, Anchor, Animation, AnimationExt, AnyElement,
    App, BoxShadow, Entity, SharedString, Window,
};
use std::rc::Rc;
use std::sync::Arc;

/// How many artists of one song the menu offers to open.
const MAX_ARTISTS: usize = 4;

type Pick = Rc<dyn Fn(&mut Window, &mut App)>;

struct Item {
    icon: Option<IconName>,
    label: String,
    hint: Option<String>,
    danger: bool,
    /// Keeps the menu open (it changes the menu itself).
    keep: bool,
    pick: Pick,
}

impl Item {
    fn new(label: String, pick: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        Self {
            icon: None,
            label,
            hint: None,
            danger: false,
            keep: false,
            pick: Rc::new(pick),
        }
    }

    fn icon(mut self, i: IconName) -> Self {
        self.icon = Some(i);
        self
    }

    fn hint(mut self, h: String) -> Self {
        self.hint = Some(h);
        self
    }

    fn danger(mut self) -> Self {
        self.danger = true;
        self
    }

    fn keep(mut self) -> Self {
        self.keep = true;
        self
    }
}

enum Entry {
    Item(Item),
    Separator,
    Note(String),
    Field(Entity<TextField>),
}

fn t(key: &str) -> String {
    duckify_i18n::t(key)
}

/// A line after what is there already.
fn separate(out: &mut Vec<Entry>) {
    if !matches!(out.last(), None | Some(Entry::Separator)) {
        out.push(Entry::Separator);
    }
}

fn cancel_item(shell: &Entity<ShellVm>) -> Entry {
    let shell = shell.clone();
    Entry::Item(
        Item::new(t("menu.cancel"), move |_, cx| {
            shell.update(cx, |s, cx| s.close_menu(cx))
        })
        .icon(IconName::Close),
    )
}

fn remove_queue_item(shell: &Entity<ShellVm>, location: QueueLocation) -> Entry {
    let shell = shell.clone();
    Entry::Item(
        Item::new(t("menu.remove_from_queue"), move |_, cx| {
            shell.update(cx, |s, cx| s.remove_from_queue(location.clone(), cx))
        })
        .icon(IconName::Trash)
        .danger(),
    )
}

/// "Open", unless the page is already on screen.
fn open_page(vm: &ShellVm, route: Route, icon: IconName, shell: &Entity<ShellVm>) -> Vec<Entry> {
    if *vm.route() == route {
        return Vec::new();
    }
    let shell = shell.clone();
    let open = Item::new(t("sidebar.open"), move |_, cx| {
        shell.update(cx, |s, cx| s.follow(route.clone(), cx))
    });
    vec![Entry::Item(open.icon(icon)), Entry::Separator]
}

/// "Share" and "Copy link"; nothing for what has no link.
fn share_entries(link: Option<ShareLink>, shell: &Entity<ShellVm>, cx: &App) -> Vec<Entry> {
    let Some(link) = link else {
        return Vec::new();
    };
    let mut out = Vec::new();
    if ShellVm::can_share(cx) {
        let (s, link) = (shell.clone(), link.clone());
        out.push(Entry::Item(
            Item::new(t("menu.share"), move |window, cx| {
                s.update(cx, |s, cx| s.share(link.clone(), window, cx))
            })
            .icon(IconName::Share),
        ));
    }
    let s = shell.clone();
    out.push(Entry::Item(
        Item::new(t("menu.copy_link"), move |_, cx| {
            s.update(cx, |s, cx| s.copy_link(link.clone(), cx))
        })
        .icon(IconName::Link),
    ));
    out
}

/// "Play radio"; nothing if `on_spotify` is false (local files) or nothing suggests songs.
fn radio_entry(radio: Radio, on_spotify: bool, shell: &Entity<ShellVm>, cx: &App) -> Option<Entry> {
    if !on_spotify || !shell.read(cx).app().can_suggest() {
        return None;
    }
    let s = shell.clone();
    let play = Item::new(t("menu.play_radio"), move |_, cx| {
        s.update(cx, |s, cx| {
            s.close_menu(cx);
            s.app().play_radio(radio.clone());
        })
    });
    Some(Entry::Item(play.icon(IconName::Radio)))
}

/// The orders of the open playlist. The one in use, picked again, turns around.
fn sort_entries(vm: &ShellVm, shell: &Entity<ShellVm>, cx: &App) -> Vec<Entry> {
    let now = vm.list_view(cx).sort;
    let entry = |label: String, sort: Option<Sort>, hint: Option<String>, used: bool| {
        let shell = shell.clone();
        let mut item = Item::new(label, move |_, cx| {
            shell.update(cx, |s, cx| s.sort_list(sort, cx))
        });
        item.hint = hint;
        item.icon = used.then_some(IconName::Check);
        Entry::Item(item)
    };
    // Playlists that Spotify makes do not say when a song was added.
    let open = vm.state().library.open.as_ref();
    let dated = open.is_some_and(|l| l.tracks.iter().any(|t| t.added_at.is_some()));
    let mut out = vec![entry(t("list.sort_own"), None, None, now.is_none())];
    out.push(Entry::Separator);
    out.extend(
        SortBy::ALL
            .into_iter()
            .filter(|by| *by != SortBy::Added || dated)
            .map(|by| {
                let used = now.filter(|s| s.by == by);
                let hint = used.map(Sort::direction);
                entry(
                    by.label(),
                    Some(Sort::picked(now, by)),
                    hint,
                    used.is_some(),
                )
            }),
    );
    out
}

/// Playlists the user can change.
fn editable(vm: &ShellVm) -> Vec<(PlaylistId, String)> {
    let me = match &vm.state().session {
        duckify_app::SessionStatus::LoggedIn(u) => Some(&u.id),
        _ => None,
    };
    let playlists = vm.state().library.playlists.loaded();
    let playlists = playlists.into_iter().flatten();
    playlists
        .filter(|p| p.collaborative || Some(&p.owner.id) == me)
        .map(|p| (p.id.clone(), p.name.clone()))
        .collect()
}

/// "Add to playlist": which one, or a new one. `back` leads to the menu before it.
fn playlist_picker(
    own: Vec<(PlaylistId, String)>,
    songs: Vec<TrackId>,
    back: impl Fn(&mut App) + 'static,
    shell: &Entity<ShellVm>,
) -> Vec<Entry> {
    let songs = Rc::new(songs);
    let (s, new) = (shell.clone(), songs.clone());
    let mut out = vec![
        Entry::Item(
            Item::new(t("menu.back"), move |_, cx| back(cx))
                .icon(IconName::Back)
                .keep(),
        ),
        Entry::Item(
            Item::new(t("menu.new_playlist"), move |_, cx| {
                s.update(cx, |s, cx| s.create_playlist(new.to_vec(), cx))
            })
            .icon(IconName::Plus),
        ),
        Entry::Separator,
    ];
    if own.is_empty() {
        out.push(Entry::Note(t("menu.no_playlists")));
    }
    for (pid, name) in own {
        let (s, songs) = (shell.clone(), songs.clone());
        out.push(Entry::Item(Item::new(name, move |_, cx| {
            s.update(cx, |s, cx| {
                s.add_to_playlist(pid.clone(), songs.to_vec(), cx)
            })
        })));
    }
    out
}

/// The menu of several selected songs.
fn tracks_entries(
    tracks: &Arc<Vec<Track>>,
    from_playlist: Option<&PlaylistId>,
    step: TracksStep,
    shell: &Entity<ShellVm>,
    cx: &App,
) -> Vec<Entry> {
    let vm = shell.read(cx);
    let count = tracks.len() as u64;
    // Files on this computer cannot be liked or added.
    let known: Vec<_> = tracks
        .iter()
        .filter(|t| ShareLink::on_spotify(t))
        .map(|t| t.id.clone())
        .collect();
    let step_item = |label: &str, to: TracksStep| {
        let s = shell.clone();
        Item::new(t(label), move |_, cx| {
            s.update(cx, |s, cx| s.show_tracks_step(to, cx))
        })
        .keep()
    };
    match step {
        TracksStep::PickPlaylist => {
            let s = shell.clone();
            let back = move |cx: &mut App| {
                s.update(cx, |s, cx| s.show_tracks_step(TracksStep::Actions, cx))
            };
            playlist_picker(editable(vm), known, back, shell)
        }
        TracksStep::Remove => {
            let Some(playlist) = from_playlist.cloned() else {
                return Vec::new();
            };
            let ids: Vec<_> = tracks.iter().map(|t| t.id.clone()).collect();
            let s = shell.clone();
            let mut remove = Item::new(t("menu.remove"), move |_, cx| {
                s.update(cx, |s, cx| {
                    s.remove_from_playlist(playlist.clone(), ids.clone(), cx)
                })
            })
            .icon(IconName::Trash)
            .danger();
            if vm.selection().leaves_copies() {
                // Spotify takes a song out by its ID, not by its place.
                remove = remove.hint(t("menu.remove_copies_hint"));
            }
            vec![
                Entry::Note(duckify_i18n::tn("menu.remove_songs", count)),
                Entry::Item(remove),
                cancel_item(shell),
            ]
        }
        TracksStep::Unlike => {
            let s = shell.clone();
            let liked: Vec<_> = known
                .into_iter()
                .filter(|id| vm.liked().contains(id))
                .collect();
            let question = duckify_i18n::tn("menu.unlike_songs", liked.len() as u64);
            let unlike = Item::new(t("menu.remove"), move |_, cx| {
                s.update(cx, |s, cx| s.like_songs(liked.clone(), false, cx))
            });
            vec![
                Entry::Note(question),
                Entry::Item(unlike.icon(IconName::Trash).danger()),
                cancel_item(shell),
            ]
        }
        TracksStep::Actions => {
            let songs = duckify_i18n::tn("list.tracks", count);
            let title = duckify_i18n::tf("menu.selected", &[("songs", &songs)]);
            let mut out = vec![Entry::Note(title)];
            if tracks.iter().any(|t| t.playable) {
                let queue = |label: &str, icon, f: fn(&ShellVm, &[Track])| {
                    let (s, tracks) = (shell.clone(), tracks.clone());
                    let item = Item::new(t(label), move |_, cx| {
                        let playable = tracks.iter().filter(|t| t.playable);
                        let playable: Vec<_> = playable.cloned().collect();
                        f(s.read(cx), &playable);
                    });
                    Entry::Item(item.icon(icon))
                };
                out.push(queue("menu.play", IconName::Play, |s, songs| {
                    s.play(songs, 0, duckify_app::PlayContext::None)
                }));
                out.push(queue("menu.play_next", IconName::Next, |s, songs| {
                    s.app().play_next(songs)
                }));
                out.push(queue("menu.add_to_queue", IconName::Queue, |s, songs| {
                    s.app().enqueue(songs)
                }));
            }
            if !known.is_empty() || from_playlist.is_some() {
                out.push(Entry::Separator);
            }
            if !known.is_empty() {
                let add = step_item("menu.add_to_playlist", TracksStep::PickPlaylist);
                out.push(Entry::Item(add.icon(IconName::Plus)));
                // Those that are liked keep their place in Liked Songs.
                let new: Vec<_> = known
                    .iter()
                    .filter(|id| !vm.liked().contains(id))
                    .cloned()
                    .collect();
                out.push(Entry::Item(if new.is_empty() {
                    step_item("menu.unlike", TracksStep::Unlike).icon(IconName::HeartFilled)
                } else {
                    let s = shell.clone();
                    Item::new(t("menu.like"), move |_, cx| {
                        s.update(cx, |s, cx| s.like_songs(new.clone(), true, cx))
                    })
                    .icon(IconName::Heart)
                }));
            }
            if from_playlist.is_some() {
                let remove = step_item("menu.remove_from_this", TracksStep::Remove);
                out.push(Entry::Item(remove.icon(IconName::Trash).danger()));
            }
            out
        }
    }
}

/// The menu's entries for what was right-clicked.
fn entries(kind: &MenuKind, shell: &Entity<ShellVm>, cx: &App) -> Vec<Entry> {
    let s = shell.clone();
    let vm = shell.read(cx);
    match kind {
        MenuKind::Create => {
            let s2 = s.clone();
            vec![
                Entry::Item(
                    Item::new(t("sidebar.create_playlist"), move |_, cx| {
                        s.update(cx, |s, cx| s.create_playlist(Vec::new(), cx))
                    })
                    .icon(IconName::Plus)
                    .hint(t("sidebar.create_playlist_hint")),
                ),
                Entry::Item(
                    Item::new(t("sidebar.create_folder"), move |_, cx| {
                        s2.update(cx, |s, cx| s.create_folder(cx))
                    })
                    .icon(IconName::Folder)
                    .hint(t("sidebar.create_folder_hint")),
                ),
            ]
        }
        MenuKind::Playlist(id) => {
            let layout = vm.layout();
            let current = layout.folder_of(id);
            let mut out = Vec::new();
            // On the playlist's own page "Open" would do nothing.
            if *vm.route() != Route::Playlist(id.clone()) {
                let (s, id) = (s.clone(), id.clone());
                out.push(Entry::Item(
                    Item::new(t("sidebar.open"), move |_, cx| {
                        s.update(cx, |s, cx| {
                            s.close_menu(cx);
                            s.navigate(Route::Playlist(id.clone()), cx)
                        })
                    })
                    .icon(IconName::Play),
                ));
            }
            let link = ShareLink::playlist(vm.state(), id);
            out.extend(radio_entry(
                Radio::Playlist(id.clone()),
                link.is_some(),
                shell,
                cx,
            ));
            out.extend(share_entries(link, shell, cx));
            let folders: Vec<_> = layout
                .folders
                .iter()
                .filter(|f| Some(f.id) != current)
                .map(|f| (f.id, f.name.clone()))
                .collect();
            if !folders.is_empty() || current.is_some() {
                out.push(Entry::Separator);
            }
            for (fid, name) in folders {
                let (s, id) = (s.clone(), id.clone());
                out.push(Entry::Item(
                    Item::new(
                        duckify_i18n::tf("sidebar.move_to", &[("name", &name)]),
                        move |_, cx| {
                            s.update(cx, |s, cx| s.move_playlist(id.clone(), Some(fid), cx))
                        },
                    )
                    .icon(IconName::Folder),
                ));
            }
            if current.is_some() {
                let (s, id) = (s.clone(), id.clone());
                out.push(Entry::Item(
                    Item::new(t("sidebar.remove_from_folder"), move |_, cx| {
                        s.update(cx, |s, cx| s.move_playlist(id.clone(), None, cx))
                    })
                    .icon(IconName::Folder),
                ));
            }
            if !out.is_empty() {
                out.push(Entry::Separator);
            }
            {
                let (s, id) = (s.clone(), id.clone());
                let own = vm.owns(&id);
                if own {
                    let (s, id) = (s.clone(), id.clone());
                    out.push(Entry::Item(
                        Item::new(t("sidebar.rename"), move |w, cx| {
                            let at = w.mouse_position();
                            s.update(cx, |s, cx| s.ask_playlist_name(id.clone(), at, w, cx))
                        })
                        .icon(IconName::Pencil)
                        .keep(),
                    ));
                }
                out.push(Entry::Item(
                    Item::new(
                        t(if own {
                            "menu.delete_playlist"
                        } else {
                            "menu.remove_from_library"
                        }),
                        move |_, cx| s.update(cx, |s, cx| s.ask_delete_playlist(id.clone(), cx)),
                    )
                    .icon(IconName::Trash)
                    .danger()
                    .keep(),
                ));
            }
            out
        }
        MenuKind::SortList => sort_entries(vm, shell, cx),
        MenuKind::Share(link) => share_entries(Some(link.clone()), shell, cx),
        MenuKind::RenamePlaylist(_, field) => {
            let s2 = s.clone();
            vec![
                Entry::Field(field.clone()),
                Entry::Item(
                    Item::new(t("menu.save"), move |_, cx| {
                        s.update(cx, |s, cx| s.finish_playlist_name(cx))
                    })
                    .icon(IconName::Pencil)
                    .keep(),
                ),
                cancel_item(&s2),
            ]
        }
        MenuKind::DeletePlaylist(id) => {
            let name = vm
                .state()
                .library
                .playlists
                .loaded()
                .and_then(|ps| ps.iter().find(|p| &p.id == id))
                .map_or_else(|| id.to_string(), |p| p.name.clone());
            let own = vm.owns(id);
            let question = if own {
                duckify_i18n::tf("menu.delete_confirm", &[("name", &name)])
            } else {
                duckify_i18n::tf("menu.remove_confirm", &[("name", &name)])
            };
            let (s2, id2) = (s.clone(), id.clone());
            let mut out = vec![Entry::Note(question)];
            out.push(Entry::Item(
                Item::new(
                    t(if own { "menu.delete" } else { "menu.remove" }),
                    move |_, cx| s.update(cx, |s, cx| s.delete_playlist(id2.clone(), cx)),
                )
                .icon(IconName::Trash)
                .hint(t("menu.delete_confirm_hint"))
                .danger(),
            ));
            out.push(cancel_item(&s2));
            out
        }
        MenuKind::Folder(id) => {
            let (id, s2) = (*id, s.clone());
            vec![
                Entry::Item(
                    Item::new(t("sidebar.rename"), move |_, cx| {
                        s.update(cx, |s, cx| s.start_rename(id, cx))
                    })
                    .icon(IconName::Pencil),
                ),
                Entry::Item(
                    Item::new(t("sidebar.delete_folder"), move |_, cx| {
                        s2.update(cx, |s, cx| s.delete_folder(id, cx))
                    })
                    .icon(IconName::Trash)
                    .danger(),
                ),
            ]
        }
        MenuKind::Album(id) => {
            let saved = vm.state().library.has_album(id);
            let id = id.clone();
            let share = share_entries(ShareLink::album(vm.state(), &id), shell, cx);
            let mut out = open_page(vm, Route::Album(id.clone()), IconName::Album, shell);
            let radio = Radio::Album(id.clone());
            out.extend(radio_entry(radio, !share.is_empty(), shell, cx));
            out.push(Entry::Item(
                Item::new(
                    t(if saved {
                        "menu.remove_from_library"
                    } else {
                        "menu.save_to_library"
                    }),
                    move |_, cx| s.update(cx, |s, cx| s.toggle_album(&id, cx)),
                )
                .icon(if saved {
                    IconName::HeartFilled
                } else {
                    IconName::Heart
                }),
            ));
            if !share.is_empty() {
                out.push(Entry::Separator);
                out.extend(share);
            }
            out
        }
        MenuKind::Artist(id) => {
            let followed = vm.state().library.follows(id);
            let id = id.clone();
            let share = share_entries(ShareLink::artist(vm.state(), &id), shell, cx);
            let mut out = open_page(vm, Route::Artist(id.clone()), IconName::Artist, shell);
            let radio = Radio::Artist(id.clone());
            out.extend(radio_entry(radio, !share.is_empty(), shell, cx));
            out.push(Entry::Item(
                Item::new(
                    t(if followed {
                        "menu.unfollow"
                    } else {
                        "menu.follow"
                    }),
                    move |_, cx| s.update(cx, |s, cx| s.toggle_follow(&id, cx)),
                )
                .icon(if followed {
                    IconName::Check
                } else {
                    IconName::Plus
                }),
            ));
            if !share.is_empty() {
                out.push(Entry::Separator);
                out.extend(share);
            }
            out
        }
        MenuKind::EqProfile(name) => {
            let (s2, old, name) = (s.clone(), name.clone(), name.clone());
            vec![
                Entry::Item(
                    Item::new(t("sidebar.rename"), move |window, cx| {
                        s.update(cx, |s, cx| s.start_eq_name(Some(old.clone()), window, cx))
                    })
                    .icon(IconName::Pencil),
                ),
                Entry::Item(
                    Item::new(t("eq.delete"), move |_, cx| {
                        s2.update(cx, |s, cx| s.ask_delete_eq_profile(name.clone(), cx))
                    })
                    .icon(IconName::Trash)
                    .danger()
                    .keep(),
                ),
            ]
        }
        MenuKind::DeleteEqProfile(name) => {
            let (s2, name) = (s.clone(), name.clone());
            vec![
                Entry::Note(duckify_i18n::tf("menu.delete_confirm", &[("name", &name)])),
                Entry::Item(
                    Item::new(t("menu.delete"), move |_, cx| {
                        s.update(cx, |s, cx| s.delete_eq_profile(&name, cx))
                    })
                    .icon(IconName::Trash)
                    .hint(t("eq.delete_hint"))
                    .danger(),
                ),
                cancel_item(&s2),
            ]
        }
        MenuKind::Tracks {
            tracks,
            from_playlist,
            step,
        } => tracks_entries(tracks, from_playlist.as_ref(), *step, shell, cx),
        MenuKind::QueueTrack { location } => vec![remove_queue_item(&s, location.clone())],
        MenuKind::Track {
            track,
            from_playlist,
            queue_location,
            picking,
        } => {
            let own = editable(vm);
            let id = track.id.clone();
            if *picking {
                let back = {
                    let s = s.clone();
                    move |cx: &mut App| s.update(cx, |s, cx| s.pick_playlist(cx))
                };
                return playlist_picker(own, vec![id], back, shell);
            }
            let liked = vm.liked().contains(&id);
            let tr = (**track).clone();
            let mut out = Vec::new();
            if tr.playable {
                let (s, tr) = (s.clone(), tr.clone());
                out.push(Entry::Item(
                    Item::new(t("menu.play"), move |_, cx| {
                        s.update(cx, |s, cx| {
                            s.close_menu(cx);
                            s.play(std::slice::from_ref(&tr), 0, duckify_app::PlayContext::None);
                        })
                    })
                    .icon(IconName::Play),
                ));
            }
            if tr.playable {
                let (s, tr) = (s.clone(), tr.clone());
                out.push(Entry::Item(
                    Item::new(t("menu.play_next"), move |_, cx| {
                        s.update(cx, |s, cx| {
                            s.close_menu(cx);
                            s.app().play_next(std::slice::from_ref(&tr));
                        })
                    })
                    .icon(IconName::Next),
                ));
            }
            if let Some(location) = queue_location {
                out.push(remove_queue_item(&s, location.clone()));
            } else if tr.playable {
                let (s, tr) = (s.clone(), tr.clone());
                out.push(Entry::Item(
                    Item::new(t("menu.add_to_queue"), move |_, cx| {
                        s.update(cx, |s, cx| {
                            s.close_menu(cx);
                            s.app().enqueue(std::slice::from_ref(&tr));
                        })
                    })
                    .icon(IconName::Queue),
                ));
            }
            // Files on this computer cannot be liked or added.
            let on_spotify = ShareLink::on_spotify(&tr);
            let radio = Radio::Track(Box::new(tr.clone()));
            out.extend(radio_entry(radio, on_spotify, &s, cx));
            separate(&mut out);
            if on_spotify {
                let s = s.clone();
                out.push(Entry::Item(
                    Item::new(t("menu.add_to_playlist"), move |_, cx| {
                        s.update(cx, |s, cx| s.pick_playlist(cx))
                    })
                    .icon(IconName::Plus)
                    .keep(),
                ));
            }
            if on_spotify {
                let (s, id) = (s.clone(), id.clone());
                out.push(Entry::Item(
                    Item::new(
                        t(if liked { "menu.unlike" } else { "menu.like" }),
                        move |_, cx| {
                            s.update(cx, |s, cx| {
                                s.close_menu(cx);
                                s.toggle_like(id.clone(), cx);
                            })
                        },
                    )
                    .icon(if liked {
                        IconName::HeartFilled
                    } else {
                        IconName::Heart
                    }),
                ));
            }
            if let Some(pid) = from_playlist
                .as_ref()
                .filter(|p| own.iter().any(|(o, _)| o == *p))
            {
                let (s, id, pid) = (s.clone(), id.clone(), pid.clone());
                out.push(Entry::Item(
                    Item::new(t("menu.remove_from_this"), move |_, cx| {
                        s.update(cx, |s, cx| {
                            s.remove_from_playlist(pid.clone(), vec![id.clone()], cx)
                        })
                    })
                    .icon(IconName::Trash)
                    .danger(),
                ));
            }
            // Local files name artists and an album without a page (empty ID).
            let artists: Vec<_> = tr
                .artists
                .iter()
                .filter(|a| !a.id.as_str().is_empty())
                .take(MAX_ARTISTS)
                .collect();
            let album = crate::vm::album_route(&tr);
            if album.is_some() || !artists.is_empty() {
                separate(&mut out);
            }
            for a in &artists {
                let label = if artists.len() == 1 {
                    t("menu.go_to_artist")
                } else {
                    duckify_i18n::tf("menu.go_to_artist_named", &[("name", &a.name)])
                };
                let (s, route) = (s.clone(), Route::Artist(a.id.clone()));
                out.push(Entry::Item(
                    Item::new(label, move |_, cx| {
                        s.update(cx, |s, cx| s.follow(route.clone(), cx))
                    })
                    .icon(IconName::Artist),
                ));
            }
            if let Some(album) = album {
                let s = s.clone();
                out.push(Entry::Item(
                    Item::new(t("menu.go_to_album"), move |_, cx| {
                        s.update(cx, |s, cx| s.follow(album.clone(), cx))
                    })
                    .icon(IconName::Album),
                ));
            }
            let share = share_entries(ShareLink::track(&tr), &s, cx);
            if !share.is_empty() {
                separate(&mut out);
                out.extend(share);
            }
            out
        }
    }
}

/// The open menu, drawn above everything at the click position.
/// `closing`: `None` while open (it pops in once), or how far the fade-out
/// after closing has gone, 0..=1.
pub fn render(
    menu: &Menu,
    closing: Option<f32>,
    shell: &Entity<ShellVm>,
    t: &Theme,
    cx: &App,
) -> AnyElement {
    let (c, m) = (t.colors, t.metrics.clone());
    let close = shell.clone();
    let rows = entries(&menu.kind, shell, cx)
        .into_iter()
        .enumerate()
        .map(|(i, e)| match e {
            Entry::Separator => div()
                .my(m.space_2)
                .mx(m.space_3)
                .h(px(1.))
                .bg(c.separator)
                .into_any_element(),
            Entry::Note(text) => div()
                .px(m.space_4)
                .py(m.space_3)
                .text_size(m.text_small)
                .text_color(c.text_muted)
                .child(text)
                .into_any_element(),
            Entry::Field(field) => {
                let close = shell.clone();
                div()
                    .w(px(300.))
                    .p(m.space_1)
                    // The field itself would only clear the text.
                    .capture_key_down(move |e, _, cx| {
                        if e.keystroke.key == "escape" {
                            cx.stop_propagation();
                            close.update(cx, |s, cx| s.close_menu(cx));
                        }
                    })
                    .child(field)
                    .into_any_element()
            }
            Entry::Item(item) => {
                let pick = item.pick.clone();
                let keep = item.keep;
                let close = shell.clone();
                let color = if item.danger { c.danger } else { c.text };
                div()
                    .id(SharedString::from(format!("menu-item-{i}")))
                    .flex()
                    .items_center()
                    .gap(m.space_4)
                    .px(m.space_3)
                    .py(m.space_2 + px(2.))
                    .rounded(m.radius_inner - m.space_2)
                    .cursor_pointer()
                    .text_size(m.text_small + px(0.5))
                    .text_color(color)
                    .hover(|s| s.bg(c.hover))
                    .child(div().w(m.icon_sm).flex_none().when_some(item.icon, |d, i| {
                        d.child(Icon::new(i).size(m.icon_sm).color(if item.danger {
                            c.danger
                        } else {
                            c.text_muted
                        }))
                    }))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w(px(0.))
                            .child(div().truncate().child(item.label))
                            .when_some(item.hint, |d, h| {
                                d.child(
                                    div().text_size(m.text_xs).text_color(c.text_muted).child(h),
                                )
                            }),
                    )
                    .on_click(move |_, w, cx| {
                        cx.stop_propagation();
                        pick(w, cx);
                        if !keep {
                            close.update(cx, |s, cx| s.close_menu(cx));
                        }
                    })
                    .into_any_element()
            }
        });
    let panel = div()
        .id("popup-menu")
        .occlude()
        .min_w(px(220.))
        .max_w(px(320.))
        .max_h(px(420.))
        .overflow_y_scroll()
        .p(m.space_2)
        .rounded(m.radius_inner)
        .border(px(0.5))
        .border_color(c.bar_border)
        .bg(c.card)
        .shadow(vec![BoxShadow {
            color: c.bar_shadow,
            offset: point(px(0.), px(8.)),
            blur_radius: px(24.),
            spread_radius: px(0.),
            inset: false,
        }])
        .when(closing.is_none(), |d| {
            d.on_mouse_down_out(move |_, _, cx| close.update(cx, |s, cx| s.close_menu(cx)))
        })
        .children(rows);
    // Pops in: fades and drops a few pixels into place; fades out when closed.
    let panel = match closing {
        Some(p) => div()
            .relative()
            .opacity(1. - p)
            .top(px(-6. * p))
            .child(panel)
            .into_any_element(),
        None if cx.reduce_motion() => panel.into_any_element(),
        None => div()
            .relative()
            .child(panel)
            .with_animation(
                SharedString::from(format!(
                    "menu-in-{:?}-{:?}",
                    menu.position,
                    std::mem::discriminant(&menu.kind)
                )),
                Animation::new(std::time::Duration::from_millis(160))
                    .with_easing(gpui::ease_out_quint()),
                |d, v| d.opacity(v).top(px(-6. * (1. - v))),
            )
            .into_any_element(),
    };
    deferred(
        anchored()
            .position(menu.position)
            .anchor(Anchor::TopLeft)
            .snap_to_window_with_margin(px(8.))
            .child(panel),
    )
    .with_priority(2)
    .into_any_element()
}
