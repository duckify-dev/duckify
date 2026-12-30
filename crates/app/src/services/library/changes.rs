//! Changes of playlists and liked songs: what the user sees at once, and what follows
//! when the server saved or refused them. [`Editor`](super::edits::Editor) sends them.

use super::super::support::failed_text;
use super::edits::{Edit, Edited};
use super::order::{moved, Move, MoveError, Moved};
use super::paging::Rest;
use super::undo::{Before, Removal};
use super::{LibraryRequest, LibraryService, PlaylistMove};
use crate::store::{Action, ListSource};
use duckify_domain::ports::{AlbumReader, PlaylistReader, PlaylistWriter, SavedTracks};
use duckify_domain::{CatalogError, PlaylistId, Track, TrackId};
use std::sync::Arc;

/// How many removals are kept for an undo.
const REMOVALS_KEPT: usize = 5;

/// A playlist with songs on their way back.
pub(super) struct Restoring {
    pub waiting: usize,
    /// The list on screen with the songs in it, if they could be shown at once.
    pub shown: Option<Arc<Vec<Track>>>,
}

/// A playlist with moves that are not saved yet. They are already on screen.
pub(super) struct Moving {
    pub waiting: usize,
    /// The songs as they are on the server, as far as known.
    pub saved: Arc<Vec<Track>>,
    /// The list on screen does not have to be right: load it again at the end.
    pub reload: bool,
}

impl<C> LibraryService<C>
where
    C: PlaylistReader + PlaylistWriter + SavedTracks + AlbumReader + 'static,
{
    /// A change is on the server, or it was refused.
    pub(super) fn edited(&mut self, edited: Edited) {
        match edited {
            Edited::Moved(moved) => self.move_done(moved),
            Edited::Restored(removal, result) => self.restore_done(removal, result),
            Edited::Added(playlist, result) => {
                // Of many songs some may be there even after an error.
                self.playlist_changed(&playlist);
                if result.is_ok() {
                    let name = self.playlist_name(&playlist);
                    self.toast("notice.added_to_playlist", &name);
                }
                self.report(result, "notice.action_add_to_playlist");
            }
            Edited::AlreadyThere {
                playlist,
                tracks,
                there,
            } => self.ask_to_add(playlist, tracks, there),
            Edited::Created(playlist) => {
                let (id, name) = (playlist.id.clone(), playlist.name.clone());
                self.playlist_names.insert(id, name);
                self.edit_playlists(|l| l.insert(0, playlist.clone()));
                self.playlists_at = None;
                self.bus.publish(Action::PlaylistCreated(playlist));
            }
            Edited::CreateDone { name, result } => match result {
                Ok(filled) => {
                    self.report(filled, "notice.action_add_to_playlist");
                    self.toast("notice.playlist_created", &name);
                    self.playlists_at = None;
                }
                Err(e) => self.report(Err(e), "notice.action_create_playlist"),
            },
            Edited::RemovedPart(playlist, tracks) => {
                self.playlist_changed(&playlist);
                let source = ListSource::Playlist(playlist);
                self.edit_cursor(&source, |c| c.remove(&tracks));
                self.bus.publish(Action::TracksRemoved { source, tracks });
            }
            Edited::RemoveDone {
                playlist,
                gone,
                before,
                result,
            } => {
                if let Some(before) = before.filter(|_| !gone.is_empty()) {
                    self.removed(playlist, &before, &gone);
                }
                self.report(result, "notice.action_remove_from_playlist");
            }
            Edited::PlacesRemoved {
                playlist,
                before,
                gone,
                result,
            } => self.places_removed(playlist, &before, &gone, result),
            Edited::Deleted(playlist, result) => {
                if result.is_ok() {
                    self.deleted(playlist);
                }
                self.report(result, "notice.action_delete_playlist");
            }
            Edited::Renamed {
                playlist,
                name,
                result,
            } => self.rename_done(playlist, name, result),
            Edited::LikedPart(tracks, liked) => {
                // It may have been opened, or read, before this was saved.
                self.list_changed(&ListSource::Saved);
                self.edit_cursor(&ListSource::Saved, |c| {
                    if liked {
                        c.add_on_top(&tracks);
                    } else {
                        c.remove(&tracks);
                    }
                });
            }
            Edited::LikeDone {
                left,
                liked,
                result,
            } => self.like_done(&left, liked, result),
        }
    }

    fn deleted(&mut self, playlist: PlaylistId) {
        self.cache
            .mark_stale(&ListSource::Playlist(playlist.clone()));
        self.playlists_at = None;
        self.snapshots.remove(&playlist);
        let name = self.playlist_name(&playlist);
        self.playlist_names.remove(&playlist);
        self.edit_playlists(|l| l.retain(|p| p.id != playlist));
        self.bus.publish(Action::PlaylistDeleted(playlist));
        self.toast("notice.playlist_deleted", &name);
    }

    pub(super) fn rename_playlist(&mut self, playlist: PlaylistId, name: String) {
        if let Some(old) = self.playlist_names.get(&playlist).cloned() {
            self.renaming.entry(playlist.clone()).or_insert(old);
        }
        self.renamed(&playlist, &name);
        self.editor.send(Edit::Rename { playlist, name });
    }

    /// The new name is on screen already; if it was refused, the one on the server comes
    /// back, unless the user asked for another one meanwhile.
    fn rename_done(
        &mut self,
        playlist: PlaylistId,
        name: String,
        result: Result<(), CatalogError>,
    ) {
        let last = self.playlist_names.get(&playlist) == Some(&name);
        let on_server = if last {
            self.renaming.remove(&playlist)
        } else {
            if result.is_ok() {
                self.renaming.insert(playlist.clone(), name);
            }
            None
        };
        if let (Err(_), Some(old)) = (&result, on_server) {
            self.renamed(&playlist, &old);
        }
        self.report(result, "notice.action_rename_playlist");
    }

    fn renamed(&mut self, playlist: &PlaylistId, name: &str) {
        self.playlist_names
            .insert(playlist.clone(), name.to_owned());
        self.edit_playlists(|l| {
            for p in l.iter_mut().filter(|p| p.id == *playlist) {
                p.name = name.to_owned();
            }
        });
        let source = ListSource::Playlist(playlist.clone());
        self.edit_cursor(&source, |c| c.title = Some(name.to_owned()));
        self.bus.publish(Action::PlaylistRenamed {
            id: playlist.clone(),
            name: name.to_owned(),
        });
    }

    /// The song moves on screen at once, and on the server in the background.
    pub(super) fn move_in_playlist(&mut self, playlist: PlaylistId, song: PlaylistMove) {
        let source = ListSource::Playlist(playlist.clone());
        let (from, to) = (song.from, song.to);
        let mut order = None;
        self.edit_cursor(&source, |c| {
            let is = |i: usize, id: &TrackId| c.tracks.get(i).is_some_and(|t| t.id == *id);
            if from == to || !is(from, &song.track) || !is(to, &song.over) {
                return;
            }
            let before = c.tracks.clone();
            c.tracks = Arc::new(moved(&before, from, to));
            c.version = None;
            let skipped = c.scanned().saturating_sub(before.len() as u32);
            order = Some((before, c.tracks.clone(), skipped, c.to_cache(false)));
        });
        let Some((before, after, skipped, cached)) = order else {
            if from != to {
                self.bus
                    .publish(Action::Notice(duckify_i18n::t("notice.playlist_changed")));
                // After a failed refresh nothing else would bring the songs.
                self.load_more(source, Rest::OnScroll);
            }
            return;
        };
        self.cache.put(&source, cached);
        let moving = self.moving.entry(playlist.clone());
        let moving = moving.or_insert_with(|| Moving {
            waiting: 0,
            saved: before.clone(),
            reload: false,
        });
        moving.waiting += 1;
        self.bus.publish(Action::TracksReordered {
            source,
            tracks: after.clone(),
        });
        self.editor.send(Edit::Move(Move {
            playlist,
            before,
            after,
            from,
            to,
            skipped,
        }));
    }

    pub(super) fn remove_from_playlist(&mut self, playlist: PlaylistId, tracks: Vec<TrackId>) {
        let tracks = unique(tracks);
        let before = self.before_removal(&ListSource::Playlist(playlist.clone()), &tracks);
        self.editor.send(Edit::Remove {
            playlist,
            tracks,
            before,
        });
    }

    /// The list as it is now, if the songs are in it. While the open list loads
    /// again, its saved copy is what the user sees.
    fn before_removal(&self, source: &ListSource, songs: &[TrackId]) -> Option<Before> {
        let has = |tracks: &[Track]| tracks.iter().any(|t| songs.contains(&t.id));
        let mut open = None;
        self.edit_cursor(source, |c| {
            open = has(&c.tracks).then(|| Before {
                tracks: c.tracks.clone(),
                total: c.total,
                scanned: c.scanned(),
            });
        });
        open.or_else(|| {
            let c = self.cache.get(source).filter(|c| has(&c.tracks))?;
            Some(Before {
                scanned: if c.is_complete() { c.total } else { c.scanned },
                total: c.total,
                tracks: c.tracks,
            })
        })
    }

    /// Says what was removed, with an undo.
    fn removed(&mut self, playlist: PlaylistId, before: &Before, gone: &[TrackId]) {
        let songs = before.tracks.iter().filter(|t| gone.contains(&t.id));
        let songs: Vec<_> = songs.collect();
        let text = match songs[..] {
            [] => return,
            [song] => duckify_i18n::tf("notice.song_removed", &[("name", &song.name)]),
            _ => duckify_i18n::tn("notice.songs_removed", songs.len() as u64),
        };
        self.say_removed(Removal::new(playlist, before, gone), text);
    }

    pub(super) fn say_removed(&mut self, removal: Removal, text: String) {
        if removal.runs.is_empty() {
            self.bus.publish(Action::Toast(text));
            return;
        }
        self.offer_undo(removal, text, false);
    }

    fn offer_undo(&mut self, removal: Removal, text: String, failed: bool) {
        self.removal_seq += 1;
        let undo = self.removal_seq;
        if self.removals.len() == REMOVALS_KEPT {
            self.removals.remove(0);
        }
        self.removals.push((undo, removal));
        self.bus.publish(Action::Undoable { text, undo, failed });
    }

    /// The songs are back on screen at once, and on the server in the background.
    /// A second click finds nothing to undo.
    pub(super) fn undo_removal(&mut self, undo: u64) {
        let Some(i) = self.removals.iter().position(|(n, _)| *n == undo) else {
            return;
        };
        let (_, mut removal) = self.removals.remove(i);
        removal.date(&now_utc());
        let source = ListSource::Playlist(removal.playlist.clone());
        self.list_changed(&source);
        let added = removal.len() as u32;
        let mut shown = None;
        self.edit_cursor(&source, |c| {
            // A page under way may or may not have them already.
            if c.loading {
                return;
            }
            if let Some(tracks) = removal.put_into(&c.tracks) {
                c.tracks = Arc::new(tracks);
                c.total += added;
                if let Some(next) = &mut c.next {
                    next.offset += added;
                }
                shown = Some((c.tracks.clone(), c.to_cache(false)));
            }
        });
        let shown = shown.map(|(tracks, cached)| {
            self.cache.put(&source, cached);
            self.bus.publish(Action::TracksRestored {
                source,
                tracks: tracks.clone(),
                added,
            });
            tracks
        });
        let restoring = self.restoring.entry(removal.playlist.clone());
        let restoring = restoring.or_insert(Restoring {
            waiting: 0,
            shown: None,
        });
        restoring.waiting += 1;
        restoring.shown = shown;
        self.editor.send(Edit::Restore(removal));
    }

    fn restore_done(&mut self, removal: Removal, result: Result<(), CatalogError>) {
        let id = removal.playlist.clone();
        // Not there after a logout.
        let Some(restoring) = self.restoring.get_mut(&id) else {
            return;
        };
        restoring.waiting -= 1;
        let last = restoring.waiting == 0;
        if result.is_err() {
            restoring.shown = None;
        }
        let shown = restoring.shown.clone();
        self.playlists_at = None;
        match result {
            Ok(()) if removal.partly => self
                .bus
                .publish(Action::Notice(duckify_i18n::t("notice.not_all_back"))),
            Ok(()) => {
                let name = self.playlist_name(&id);
                self.toast("notice.songs_back", &name);
            }
            Err(e) => {
                let text = failed_text("notice.action_undo_removal", &e);
                self.offer_undo(removal, text, true);
            }
        }
        if !last {
            return;
        }
        self.restoring.remove(&id);
        // Whatever was read meanwhile may be from before or from the middle.
        let source = ListSource::Playlist(id.clone());
        self.list_changed(&source);
        let mut reload = false;
        self.edit_cursor(&source, |c| {
            let right = shown.is_some_and(|s| Arc::ptr_eq(&s, &c.tracks)) && !c.loading;
            reload = !right;
        });
        if !reload {
            return;
        }
        match self.moving.get_mut(&id) {
            Some(moving) => moving.reload = true,
            None => self.handle(LibraryRequest::OpenPlaylist(id)),
        }
    }

    fn move_done(&mut self, done: Moved) {
        let id = done.playlist;
        // Not there after a logout.
        let Some(moving) = self.moving.get_mut(&id) else {
            return;
        };
        moving.waiting = moving.waiting.saturating_sub(1);
        let mut version = None;
        match done.result {
            Ok(v) => {
                moving.saved = done.after;
                version = v;
            }
            Err(e) => {
                moving.reload = true;
                match e {
                    MoveError::Changed => self
                        .bus
                        .publish(Action::Notice(duckify_i18n::t("notice.playlist_changed"))),
                    MoveError::Catalog(e) => {
                        self.report(Err(e), "notice.action_reorder_playlist");
                    }
                }
            }
        }
        if self.moving.get(&id).is_some_and(|m| m.waiting > 0) {
            return;
        }
        let Some(moving) = self.moving.remove(&id) else {
            return;
        };
        let source = ListSource::Playlist(id.clone());
        if !moving.reload {
            // The list is right as it is, so it does not have to load again.
            let mut cached = None;
            self.edit_cursor(&source, |c| {
                if !c.stale && Arc::ptr_eq(&c.tracks, &moving.saved) {
                    c.version = version.clone();
                    cached = Some(c.to_cache(true));
                }
            });
            if let (Some(cached), Some(version)) = (cached, version) {
                self.snapshots.insert(id, version);
                self.cache.put(&source, cached);
            }
            return;
        }
        // Back to what is on the server, first from memory and then as it is now.
        if let Some(mut cached) = self.cache.get(&source) {
            let skipped = cached.scanned.saturating_sub(cached.tracks.len() as u32);
            cached.scanned = moving.saved.len() as u32 + skipped;
            cached.tracks = moving.saved;
            cached.fetched_at_ms = 0;
            cached.version = None;
            self.cache.put(&source, cached);
        }
        let mut open = false;
        self.edit_cursor(&source, |_| open = true);
        if open {
            self.handle(LibraryRequest::OpenPlaylist(id));
        }
    }

    /// Shown at once; if the server refuses it, the old state comes back.
    pub(super) fn set_liked(&self, tracks: Vec<TrackId>, liked: bool) {
        let tracks = unique(tracks);
        self.show_liked(&tracks, liked);
        // Before the request too: a page that arrives meanwhile is already old.
        self.list_changed(&ListSource::Saved);
        self.editor.send(Edit::Like { tracks, liked });
    }

    fn like_done(&self, left: &[TrackId], liked: bool, result: Result<(), CatalogError>) {
        let (done, action) = if liked {
            ("notice.liked", "notice.action_save")
        } else {
            ("notice.unliked", "notice.action_remove")
        };
        if result.is_ok() {
            self.bus.publish(Action::Toast(duckify_i18n::t(done)));
        } else {
            // What was saved before the error stays.
            self.show_liked(left, !liked);
        }
        self.report(result, action);
    }

    fn show_liked(&self, tracks: &[TrackId], liked: bool) {
        self.bus.publish(Action::LikedState(
            tracks.iter().map(|id| (id.clone(), liked)).collect(),
        ));
    }

    /// Its songs are not the ones we have any more, nor is their number in the list of
    /// playlists.
    pub(super) fn playlist_changed(&mut self, playlist: &PlaylistId) {
        self.list_changed(&ListSource::Playlist(playlist.clone()));
        self.playlists_at = None;
    }
}

/// Every song once, in the same order.
fn unique(ids: Vec<TrackId>) -> Vec<TrackId> {
    let mut seen = std::collections::HashSet::new();
    let once = ids.into_iter().filter(|id| seen.insert(id.clone()));
    once.collect()
}

/// As Spotify writes it: "2026-12-28T03:54:57Z".
fn now_utc() -> String {
    let now = chrono::Utc::now();
    now.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}
