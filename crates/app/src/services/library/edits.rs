//! Changes of playlists and liked songs, saved on the server one after another.
//!
//! They wait here and not in the library service: with a busy server one of them can
//! take a minute, and lists must still open meanwhile. The order stays the one they
//! were asked for, so a move or an undo never runs into a removal under way.

use super::cache::ListCache;
use super::duplicates::{already_there, remove_copies, CopiesError, There};
use super::order::{Move, Moved, Mover};
use super::undo::{restore, Before, Removal};
use duckify_domain::ports::{PlaylistReader, PlaylistWriter, SavedTracks};
use duckify_domain::{CatalogError, Playlist, PlaylistDetails, PlaylistId, Track, TrackId};
use std::sync::Arc;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

/// The most songs one request puts in a playlist or takes out of it, and changes in
/// Liked Songs. A request is repeated as a whole when Spotify asks to wait, so more of
/// them must not go in one call.
const PLAYLIST_AT_ONCE: usize = 100;
const LIKED_AT_ONCE: usize = 40;

type Saved = Result<(), CatalogError>;

/// A picture for a playlist.
pub(super) struct NewCover {
    pub playlist: PlaylistId,
    pub jpeg: Arc<Vec<u8>>,
    /// The user has just allowed Duckify to change covers.
    pub allowed: bool,
}

/// A change that waits its turn.
pub(super) enum Edit {
    Move(Move),
    Restore(Removal),
    Add {
        playlist: PlaylistId,
        tracks: Vec<TrackId>,
        /// Ask first if some are there already; with those of them whose names are
        /// known. `None` = the user wants them there anyway.
        ask: Option<Vec<Track>>,
    },
    Create {
        name: String,
        tracks: Vec<TrackId>,
    },
    Remove {
        playlist: PlaylistId,
        tracks: Vec<TrackId>,
        /// The list as it was when the user asked for this.
        before: Option<Before>,
    },
    /// Only what stands at these places, rising.
    RemovePlaces {
        playlist: PlaylistId,
        before: Before,
        places: Vec<usize>,
    },
    Delete(PlaylistId),
    Change {
        playlist: PlaylistId,
        details: PlaylistDetails,
    },
    Cover(NewCover),
    Like {
        tracks: Vec<TrackId>,
        liked: bool,
    },
}

/// What was done. A long change is done part by part, so that after an error the list
/// shows what is really on the server.
pub(super) enum Edited {
    Moved(Moved),
    /// The removal, after an error only with what is still missing.
    Restored(Removal, Saved),
    Added(PlaylistId, Saved),
    /// None of the songs was added, because some are there already.
    AlreadyThere {
        playlist: PlaylistId,
        tracks: Vec<TrackId>,
        there: There,
    },
    Created(Playlist),
    /// The new playlist has its songs, or it was not made at all.
    CreateDone {
        name: String,
        result: Result<Saved, CatalogError>,
    },
    RemovedPart(PlaylistId, Vec<TrackId>),
    RemoveDone {
        playlist: PlaylistId,
        /// Those that are really gone.
        gone: Vec<TrackId>,
        before: Option<Before>,
        result: Saved,
    },
    PlacesRemoved {
        playlist: PlaylistId,
        before: Before,
        /// Those that are really gone.
        gone: Vec<usize>,
        result: Result<(), CopiesError>,
    },
    Deleted(PlaylistId, Saved),
    Changed {
        playlist: PlaylistId,
        details: PlaylistDetails,
        result: Saved,
    },
    CoverDone(NewCover, Saved),
    LikedPart(Vec<TrackId>, bool),
    LikeDone {
        /// Those that did not change.
        left: Vec<TrackId>,
        liked: bool,
        result: Saved,
    },
}

/// The changes on their way to the server. Dropped, it forgets those that wait.
pub(super) struct Editor {
    edits: mpsc::UnboundedSender<Edit>,
    done: mpsc::UnboundedReceiver<Edited>,
    task: JoinHandle<()>,
}

impl Editor {
    pub fn start<C>(catalog: Arc<C>, cache: ListCache) -> Self
    where
        C: PlaylistReader + PlaylistWriter + SavedTracks + 'static,
    {
        let (edits, waiting) = mpsc::unbounded_channel();
        let (sender, done) = mpsc::unbounded_channel();
        let worker = Worker {
            mover: Mover::default(),
            catalog,
            cache,
            done: sender,
        };
        Self {
            edits,
            done,
            task: tokio::spawn(worker.run(waiting)),
        }
    }

    pub fn send(&self, edit: Edit) {
        let _ = self.edits.send(edit);
    }

    /// `None` = the worker is gone.
    pub async fn done(&mut self) -> Option<Edited> {
        self.done.recv().await
    }
}

impl Drop for Editor {
    fn drop(&mut self) {
        self.task.abort();
    }
}

struct Worker<C> {
    catalog: Arc<C>,
    cache: ListCache,
    mover: Mover,
    done: mpsc::UnboundedSender<Edited>,
}

impl<C: PlaylistReader + PlaylistWriter + SavedTracks> Worker<C> {
    async fn run(mut self, mut edits: mpsc::UnboundedReceiver<Edit>) {
        while let Some(edit) = edits.recv().await {
            let done = self.save(edit).await;
            if self.done.send(done).is_err() {
                return;
            }
        }
    }

    fn tell(&self, edited: Edited) {
        let _ = self.done.send(edited);
    }

    async fn save(&mut self, edit: Edit) -> Edited {
        if !matches!(edit, Edit::Move(_) | Edit::Like { .. }) {
            self.mover.forget();
        }
        match edit {
            Edit::Move(m) => Edited::Moved(self.mover.save(&*self.catalog, m).await),
            Edit::Restore(mut removal) => {
                let result = restore(&*self.catalog, &mut removal).await;
                Edited::Restored(removal, result)
            }
            Edit::Add {
                playlist,
                tracks,
                ask,
            } => {
                if let Some(known) = ask {
                    let (catalog, cache) = (&*self.catalog, &self.cache);
                    let there = already_there(catalog, cache, &playlist, &tracks, &known);
                    if let Some(there) = there.await {
                        return Edited::AlreadyThere {
                            playlist,
                            tracks,
                            there,
                        };
                    }
                }
                let result = self.add(&playlist, &tracks).await;
                Edited::Added(playlist, result)
            }
            Edit::Create { name, tracks } => {
                let result = match self.catalog.create(&name).await {
                    Ok(playlist) => {
                        let id = playlist.id.clone();
                        self.tell(Edited::Created(playlist));
                        Ok(self.add(&id, &tracks).await)
                    }
                    Err(e) => Err(e),
                };
                Edited::CreateDone { name, result }
            }
            Edit::Remove {
                playlist,
                mut tracks,
                before,
            } => {
                let (mut gone, mut result) = (0, Ok(()));
                for part in tracks.chunks(PLAYLIST_AT_ONCE) {
                    result = self.catalog.remove(&playlist, part).await;
                    if result.is_err() {
                        break;
                    }
                    gone += part.len();
                    self.tell(Edited::RemovedPart(playlist.clone(), part.to_vec()));
                }
                tracks.truncate(gone);
                Edited::RemoveDone {
                    playlist,
                    gone: tracks,
                    before,
                    result,
                }
            }
            Edit::RemovePlaces {
                playlist,
                before,
                places: mut gone,
            } => {
                let removed = remove_copies(&*self.catalog, &playlist, &before, &mut gone);
                let result = removed.await;
                Edited::PlacesRemoved {
                    playlist,
                    before,
                    gone,
                    result,
                }
            }
            Edit::Delete(playlist) => {
                let result = self.catalog.unfollow(&playlist).await;
                Edited::Deleted(playlist, result)
            }
            Edit::Change { playlist, details } => {
                let result = self.catalog.change_details(&playlist, &details).await;
                Edited::Changed {
                    playlist,
                    details,
                    result,
                }
            }
            Edit::Cover(new) => {
                let result = self.catalog.set_cover(&new.playlist, &new.jpeg).await;
                Edited::CoverDone(new, result)
            }
            Edit::Like { mut tracks, liked } => {
                let (mut done, mut result) = (0, Ok(()));
                for part in tracks.chunks(LIKED_AT_ONCE) {
                    result = if liked {
                        self.catalog.save(part).await
                    } else {
                        self.catalog.unsave(part).await
                    };
                    if result.is_err() {
                        break;
                    }
                    done += part.len();
                    self.tell(Edited::LikedPart(part.to_vec(), liked));
                }
                Edited::LikeDone {
                    left: tracks.split_off(done),
                    liked,
                    result,
                }
            }
        }
    }

    async fn add(&self, playlist: &PlaylistId, tracks: &[TrackId]) -> Saved {
        for part in tracks.chunks(PLAYLIST_AT_ONCE) {
            self.catalog.add(playlist, part).await?;
        }
        Ok(())
    }
}
