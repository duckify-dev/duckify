//! What each menu offers. A new kind of thing with a menu gets a [`MenuKind`] and a
//! function here.

use super::{separate, t, Entry, Item};
use crate::shell_vm::{MenuKind, ShellVm, TracksStep};
use crate::vm::{Route, ShareLink, Sort, SortBy};
use duckify_app::{PlayContext, QueueLocation, Radio};
use duckify_components::IconName;
use duckify_domain::{AlbumId, ArtistId, PlaylistId, Track, TrackId};
use gpui::{App, Context, Entity, Window};
use std::rc::Rc;
use std::sync::Arc;

/// How many artists of one song the menu offers to open.
const MAX_ARTISTS: usize = 4;

/// The menu's entries for what was right-clicked.
pub(super) fn entries(kind: &MenuKind, shell: &Entity<ShellVm>, cx: &App) -> Vec<Entry> {
    let vm = shell.read(cx);
    match kind {
        MenuKind::Create => create_entries(shell),
        MenuKind::Playlist(id) => playlist_entries(id, shell, cx),
        MenuKind::DeletePlaylist(id) => delete_playlist_entries(id, vm, shell),
        MenuKind::Album(id) => album_entries(id, shell, cx),
        MenuKind::Artist(id) => artist_entries(id, shell, cx),
        MenuKind::Share(link) => share_entries(Some(link.clone()), shell, cx),
        MenuKind::Folder(id) => folder_entries(*id, shell),
        MenuKind::SortList => sort_entries(vm, shell, cx),
        MenuKind::EqProfile(name) => eq_profile_entries(name, shell),
        MenuKind::DeleteEqProfile(name) => delete_eq_profile_entries(name, shell),
        MenuKind::Track {
            track,
            picking: true,
            ..
        } => {
            let s = shell.clone();
            let back = move |cx: &mut App| s.update(cx, |s, cx| s.pick_playlist(cx));
            playlist_picker(vm.editable_playlists(), vec![track.id.clone()], back, shell)
        }
        MenuKind::Track {
            track,
            from_playlist,
            queue_location,
            picking: false,
        } => track_entries(
            track,
            from_playlist.as_ref(),
            queue_location.as_ref(),
            shell,
            cx,
        ),
        MenuKind::Tracks {
            tracks,
            from_playlist,
            step,
        } => tracks_entries(tracks, from_playlist.as_ref(), *step, shell, cx),
        MenuKind::QueueTrack { location } => vec![remove_queue_item(shell, location.clone())],
    }
}

/// An item that does something with the shell.
fn item(
    label: impl Into<String>,
    icon: IconName,
    shell: &Entity<ShellVm>,
    pick: impl Fn(&mut ShellVm, &mut Window, &mut Context<ShellVm>) + 'static,
) -> Item {
    let shell = shell.clone();
    Item::new(label.into(), move |window, cx| {
        shell.update(cx, |s, cx| pick(s, window, cx))
    })
    .icon(icon)
}

fn cancel_item(shell: &Entity<ShellVm>) -> Entry {
    item(t("menu.cancel"), IconName::Close, shell, |s, _, cx| {
        s.close_menu(cx)
    })
    .into()
}

fn remove_queue_item(shell: &Entity<ShellVm>, location: QueueLocation) -> Entry {
    let label = t("menu.remove_from_queue");
    item(label, IconName::Trash, shell, move |s, _, cx| {
        s.remove_from_queue(location.clone(), cx)
    })
    .danger()
    .into()
}

/// "Open", unless the page is already on screen.
fn open_page(vm: &ShellVm, route: Route, icon: IconName, shell: &Entity<ShellVm>) -> Vec<Entry> {
    if *vm.route() == route {
        return Vec::new();
    }
    let open = item(t("sidebar.open"), icon, shell, move |s, _, cx| {
        s.follow(route.clone(), cx)
    });
    vec![open.into(), Entry::Separator]
}

/// "Share" and "Copy link"; nothing for what has no link.
fn share_entries(link: Option<ShareLink>, shell: &Entity<ShellVm>, cx: &App) -> Vec<Entry> {
    let Some(link) = link else {
        return Vec::new();
    };
    let mut out = Vec::new();
    if ShellVm::can_share(cx) {
        let link = link.clone();
        let share = item(
            t("menu.share"),
            IconName::Share,
            shell,
            move |s, window, cx| s.share(link.clone(), window, cx),
        );
        out.push(share.into());
    }
    let copy = item(
        t("menu.copy_link"),
        IconName::Link,
        shell,
        move |s, _, cx| s.copy_link(link.clone(), cx),
    );
    out.push(copy.into());
    out
}

/// "Play radio"; nothing if `on_spotify` is false (local files) or nothing suggests songs.
fn radio_entry(radio: Radio, on_spotify: bool, shell: &Entity<ShellVm>, cx: &App) -> Option<Entry> {
    if !on_spotify || !shell.read(cx).app().can_suggest() {
        return None;
    }
    let play = item(
        t("menu.play_radio"),
        IconName::Radio,
        shell,
        move |s, _, cx| {
            s.close_menu(cx);
            s.app().play_radio(radio.clone());
        },
    );
    Some(play.into())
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
    // Its episodes are all by the same people, and have the date they came out.
    let podcast = matches!(vm.route(), Route::Album(id) if id.is_show());
    let mut out = vec![entry(t("list.sort_own"), None, None, now.is_none())];
    out.push(Entry::Separator);
    out.extend(
        SortBy::ALL
            .into_iter()
            .filter(|by| *by != SortBy::Added || dated)
            .filter(|by| *by != SortBy::Artist || !podcast)
            .map(|by| {
                let used = now.filter(|s| s.by == by);
                let hint = used.map(Sort::direction);
                let label = match by {
                    SortBy::Added if podcast => t("list.sort_released"),
                    by => by.label(),
                };
                entry(label, Some(Sort::picked(now, by)), hint, used.is_some())
            }),
    );
    out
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
    // Episodes can be added to a playlist, but not liked.
    let songs: Vec<_> = known
        .iter()
        .filter(|id| !id.is_episode())
        .cloned()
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
            playlist_picker(vm.editable_playlists(), known, back, shell)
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
            let liked: Vec<_> = songs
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
            let count = duckify_i18n::tn("list.tracks", count);
            let title = duckify_i18n::tf("menu.selected", &[("songs", &count)]);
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
            }
            if !songs.is_empty() {
                // Those that are liked keep their place in Liked Songs.
                let new: Vec<_> = songs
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

fn create_entries(shell: &Entity<ShellVm>) -> Vec<Entry> {
    let playlist = t("sidebar.create_playlist");
    let folder = t("sidebar.create_folder");
    vec![
        item(playlist, IconName::Plus, shell, |s, _, cx| {
            s.create_playlist(Vec::new(), cx)
        })
        .hint(t("sidebar.create_playlist_hint"))
        .into(),
        item(folder, IconName::Folder, shell, |s, _, cx| {
            s.create_folder(cx)
        })
        .hint(t("sidebar.create_folder_hint"))
        .into(),
    ]
}

fn playlist_entries(id: &PlaylistId, shell: &Entity<ShellVm>, cx: &App) -> Vec<Entry> {
    let vm = shell.read(cx);
    let mut out: Vec<Entry> = Vec::new();
    // On the playlist's own page "Open" would do nothing.
    if *vm.route() != Route::Playlist(id.clone()) {
        let id = id.clone();
        let open = item(t("sidebar.open"), IconName::Play, shell, move |s, _, cx| {
            s.close_menu(cx);
            s.navigate(Route::Playlist(id.clone()), cx)
        });
        out.push(open.into());
    }
    let link = ShareLink::playlist(vm.state(), id);
    let radio = Radio::Playlist(id.clone());
    out.extend(radio_entry(radio, link.is_some(), shell, cx));
    out.extend(share_entries(link, shell, cx));

    if vm.can_edit(id) {
        let id = id.clone();
        let label = t("menu.find_duplicates");
        let find = item(label, IconName::Copies, shell, move |s, _, cx| {
            s.find_duplicates(id.clone(), cx)
        });
        separate(&mut out);
        out.push(find.into());
    }

    let layout = vm.layout();
    // The page of a playlist has this menu also when the library does not hold it.
    if vm.state().library.playlist(id).is_some() {
        let (label, icon) = if layout.is_pinned(id) {
            ("sidebar.unpin", IconName::PinFilled)
        } else {
            ("sidebar.pin", IconName::Pin)
        };
        let id = id.clone();
        let pin = item(t(label), icon, shell, move |s, _, cx| {
            s.toggle_pin(id.clone(), cx)
        });
        separate(&mut out);
        out.push(pin.into());
    }

    let current = layout.folder_of(id);
    let others: Vec<_> = layout
        .folders
        .iter()
        .filter(|f| Some(f.id) != current)
        .collect();
    if !others.is_empty() || current.is_some() {
        out.push(Entry::Separator);
    }
    let move_to = |label: String, folder: Option<u64>| -> Entry {
        let id = id.clone();
        item(label, IconName::Folder, shell, move |s, _, cx| {
            s.move_playlist(id.clone(), folder, cx)
        })
        .into()
    };
    for folder in others {
        let label = duckify_i18n::tf("sidebar.move_to", &[("name", &folder.name)]);
        out.push(move_to(label, Some(folder.id)));
    }
    if current.is_some() {
        out.push(move_to(t("sidebar.remove_from_folder"), None));
    }
    if !out.is_empty() {
        out.push(Entry::Separator);
    }

    let own = vm.owns(id);
    if own {
        let id = id.clone();
        let edit = item(
            t("menu.edit_playlist"),
            IconName::Pencil,
            shell,
            move |s, w, cx| s.edit_playlist(id.clone(), w, cx),
        );
        out.push(edit.into());
    }
    let label = t(if own {
        "menu.delete_playlist"
    } else {
        "menu.remove_from_library"
    });
    let id = id.clone();
    let delete = item(label, IconName::Trash, shell, move |s, _, cx| {
        s.ask_delete_playlist(id.clone(), cx)
    });
    out.push(delete.danger().keep().into());
    out
}

fn delete_playlist_entries(id: &PlaylistId, vm: &ShellVm, shell: &Entity<ShellVm>) -> Vec<Entry> {
    let playlist = vm.state().library.playlist(id);
    let name = playlist.map_or_else(|| id.to_string(), |p| p.name.clone());
    let (question, label) = if vm.owns(id) {
        ("menu.delete_confirm", "menu.delete")
    } else {
        ("menu.remove_confirm", "menu.remove")
    };
    let id = id.clone();
    let delete = item(t(label), IconName::Trash, shell, move |s, _, cx| {
        s.delete_playlist(id.clone(), cx)
    });
    vec![
        Entry::Note(duckify_i18n::tf(question, &[("name", &name)])),
        delete.hint(t("menu.delete_confirm_hint")).danger().into(),
        cancel_item(shell),
    ]
}

fn folder_entries(id: u64, shell: &Entity<ShellVm>) -> Vec<Entry> {
    let (rename, delete) = (t("sidebar.rename"), t("sidebar.delete_folder"));
    vec![
        item(rename, IconName::Pencil, shell, move |s, _, cx| {
            s.start_rename(id, cx)
        })
        .into(),
        item(delete, IconName::Trash, shell, move |s, _, cx| {
            s.delete_folder(id, cx)
        })
        .danger()
        .into(),
    ]
}

/// The menu of something on Spotify that the library can keep: its page, its radio,
/// whether it is kept, and its link. Albums and artists have the same one.
fn page_entries(
    (route, icon): (Route, IconName),
    radio: Option<Radio>,
    keep: Item,
    link: Option<ShareLink>,
    shell: &Entity<ShellVm>,
    cx: &App,
) -> Vec<Entry> {
    let mut out = open_page(shell.read(cx), route, icon, shell);
    out.extend(radio.and_then(|r| radio_entry(r, link.is_some(), shell, cx)));
    out.push(keep.into());
    let share = share_entries(link, shell, cx);
    if !share.is_empty() {
        out.push(Entry::Separator);
        out.extend(share);
    }
    out
}

fn album_entries(id: &AlbumId, shell: &Entity<ShellVm>, cx: &App) -> Vec<Entry> {
    let state = shell.read(cx).state();
    let (label, icon) = match (id.is_show(), state.library.has_album(id)) {
        (false, true) => ("menu.remove_from_library", IconName::HeartFilled),
        (false, false) => ("menu.save_to_library", IconName::Heart),
        (true, true) => ("menu.unfollow", IconName::Check),
        (true, false) => ("menu.follow_podcast", IconName::Plus),
    };
    let album = id.clone();
    let save = item(t(label), icon, shell, move |s, _, cx| {
        s.toggle_album(&album, cx)
    });
    page_entries(
        (Route::Album(id.clone()), IconName::Album),
        (!id.is_show()).then(|| Radio::Album(id.clone())),
        save,
        ShareLink::album(state, id),
        shell,
        cx,
    )
}

fn artist_entries(id: &ArtistId, shell: &Entity<ShellVm>, cx: &App) -> Vec<Entry> {
    let state = shell.read(cx).state();
    let (label, icon) = if state.library.follows(id) {
        ("menu.unfollow", IconName::Check)
    } else {
        ("menu.follow", IconName::Plus)
    };
    let artist = id.clone();
    let follow = item(t(label), icon, shell, move |s, _, cx| {
        s.toggle_follow(&artist, cx)
    });
    page_entries(
        (Route::Artist(id.clone()), IconName::Artist),
        Some(Radio::Artist(id.clone())),
        follow,
        ShareLink::artist(state, id),
        shell,
        cx,
    )
}

fn eq_profile_entries(name: &str, shell: &Entity<ShellVm>) -> Vec<Entry> {
    let (old, name) = (name.to_string(), name.to_string());
    vec![
        item(
            t("sidebar.rename"),
            IconName::Pencil,
            shell,
            move |s, w, cx| s.start_eq_name(Some(old.clone()), w, cx),
        )
        .into(),
        item(t("eq.delete"), IconName::Trash, shell, move |s, _, cx| {
            s.ask_delete_eq_profile(name.clone(), cx)
        })
        .danger()
        .keep()
        .into(),
    ]
}

fn delete_eq_profile_entries(name: &str, shell: &Entity<ShellVm>) -> Vec<Entry> {
    let name = name.to_string();
    let question = duckify_i18n::tf("menu.delete_confirm", &[("name", &name)]);
    let delete = item(t("menu.delete"), IconName::Trash, shell, move |s, _, cx| {
        s.delete_eq_profile(&name, cx)
    });
    vec![
        Entry::Note(question),
        delete.hint(t("eq.delete_hint")).danger().into(),
        cancel_item(shell),
    ]
}

/// The menu of one song.
fn track_entries(
    track: &Track,
    from_playlist: Option<&PlaylistId>,
    queue_location: Option<&QueueLocation>,
    shell: &Entity<ShellVm>,
    cx: &App,
) -> Vec<Entry> {
    let vm = shell.read(cx);
    let id = &track.id;
    let play = |label: &str, icon, f: fn(&ShellVm, &[Track])| -> Entry {
        let track = track.clone();
        item(t(label), icon, shell, move |s, _, cx| {
            s.close_menu(cx);
            f(s, std::slice::from_ref(&track));
        })
        .into()
    };
    let mut out: Vec<Entry> = Vec::new();
    if track.playable {
        out.push(play("menu.play", IconName::Play, |s, songs| {
            s.play(songs, 0, PlayContext::None)
        }));
        out.push(play("menu.play_next", IconName::Next, |s, songs| {
            s.app().play_next(songs)
        }));
    }
    if let Some(location) = queue_location {
        out.push(remove_queue_item(shell, location.clone()));
    } else if track.playable {
        out.push(play("menu.add_to_queue", IconName::Queue, |s, songs| {
            s.app().enqueue(songs)
        }));
    }
    // Files on this computer cannot be liked or added.
    let on_spotify = ShareLink::on_spotify(track);
    let radio = Radio::Track(Box::new(track.clone()));
    let song = on_spotify && !id.is_episode();
    out.extend(radio_entry(radio, song, shell, cx));

    separate(&mut out);
    if on_spotify {
        let label = t("menu.add_to_playlist");
        let add = item(label, IconName::Plus, shell, |s, _, cx| s.pick_playlist(cx));
        out.push(add.keep().into());
    }
    if song {
        let (label, icon) = if vm.liked().contains(id) {
            ("menu.unlike", IconName::HeartFilled)
        } else {
            ("menu.like", IconName::Heart)
        };
        let id = id.clone();
        let like = item(t(label), icon, shell, move |s, _, cx| {
            s.close_menu(cx);
            s.toggle_like(id.clone(), cx);
        });
        out.push(like.into());
    }
    if let Some(playlist) = from_playlist.filter(|p| vm.can_edit(p)) {
        let (id, playlist) = (id.clone(), playlist.clone());
        let label = t("menu.remove_from_this");
        let remove = item(label, IconName::Trash, shell, move |s, _, cx| {
            s.remove_from_playlist(playlist.clone(), vec![id.clone()], cx)
        });
        out.push(remove.danger().into());
    }

    // Local files name artists and an album without a page (empty ID).
    let artists: Vec<_> = track
        .artists
        .iter()
        .filter(|a| !a.id.as_str().is_empty())
        .take(MAX_ARTISTS)
        .collect();
    let album = crate::vm::album_route(track);
    if album.is_some() || !artists.is_empty() {
        separate(&mut out);
    }
    let go_to = |label: String, icon, route: Route| -> Entry {
        item(label, icon, shell, move |s, _, cx| {
            s.follow(route.clone(), cx)
        })
        .into()
    };
    for a in &artists {
        let label = if artists.len() == 1 {
            t("menu.go_to_artist")
        } else {
            duckify_i18n::tf("menu.go_to_artist_named", &[("name", &a.name)])
        };
        out.push(go_to(label, IconName::Artist, Route::Artist(a.id.clone())));
    }
    if let Some(album) = album {
        let label = if id.is_episode() {
            "menu.go_to_podcast"
        } else {
            "menu.go_to_album"
        };
        out.push(go_to(t(label), IconName::Album, album));
    }
    let share = share_entries(ShareLink::track(track), shell, cx);
    if !share.is_empty() {
        separate(&mut out);
        out.extend(share);
    }
    out
}
