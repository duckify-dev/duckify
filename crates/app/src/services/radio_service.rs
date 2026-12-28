//! Radio: songs similar to a chosen song, album, artist or playlist, played instead of
//! the current list. That one goes on until they are found.

use crate::bus::EventBus;
use crate::store::Action;
use duckify_domain::ports::{RadioSeed, Recommendations};
use duckify_domain::{AlbumId, ArtistId, CatalogError, PlaylistId, Track};
use duckify_player::{PlayContext, PlayerCommand, PlayerEvent, QueueItem};
use std::collections::HashSet;
use std::sync::Arc;
use tokio::sync::broadcast::{error::RecvError, Receiver};
use tokio::sync::mpsc;
use tokio::task::JoinSet;

/// As many as Spotify puts in a radio; after them autoplay goes on.
const SONGS: usize = 50;

/// What the radio is made around.
#[derive(Clone, Debug, PartialEq)]
pub enum Radio {
    /// Plays first, before the similar ones.
    Track(Box<Track>),
    Album(AlbumId),
    Artist(ArtistId),
    Playlist(PlaylistId),
}

impl Radio {
    fn seed(&self) -> RadioSeed {
        match self {
            Self::Track(t) => RadioSeed::Track(t.id.clone()),
            Self::Album(id) => RadioSeed::Album(id.clone()),
            Self::Artist(id) => RadioSeed::Artist(id.clone()),
            Self::Playlist(id) => RadioSeed::Playlist(id.clone()),
        }
    }
}

type Found = (Radio, Result<Vec<Track>, CatalogError>);

pub struct RadioService {
    inbox: mpsc::UnboundedReceiver<Radio>,
    actions: Receiver<Action>,
    player: mpsc::UnboundedSender<PlayerCommand>,
    bus: EventBus,
    source: Option<Arc<dyn Recommendations>>,
    /// At most one; replaced to give up on the search in progress.
    search: JoinSet<Found>,
    /// The list that plays, by `QueueSnapshot::context_id`.
    list: u64,
}

impl RadioService {
    pub fn new(
        inbox: mpsc::UnboundedReceiver<Radio>,
        player: mpsc::UnboundedSender<PlayerCommand>,
        bus: EventBus,
        source: Option<Arc<dyn Recommendations>>,
    ) -> Self {
        Self {
            inbox,
            actions: bus.subscribe(),
            player,
            bus,
            source,
            search: JoinSet::new(),
            list: 0,
        }
    }

    pub async fn run(mut self) {
        loop {
            tokio::select! {
                // What the user started before asking must not count as a change of mind.
                biased;
                action = self.actions.recv() => match action {
                    Ok(Action::Player(PlayerEvent::QueueChanged(queue))) => {
                        // The user chose something else to play in the meantime.
                        if std::mem::replace(&mut self.list, queue.context_id) != queue.context_id {
                            self.search = JoinSet::new();
                        }
                    }
                    Ok(Action::SignedOut) => self.search = JoinSet::new(),
                    Ok(_) | Err(RecvError::Lagged(_)) => {}
                    Err(RecvError::Closed) => return,
                },
                radio = self.inbox.recv() => match radio {
                    Some(radio) => self.start(radio),
                    None => return,
                },
                Some(found) = self.search.join_next() => {
                    if let Ok((radio, songs)) = found {
                        self.found(radio, songs);
                    }
                }
            }
        }
    }

    fn start(&mut self, radio: Radio) {
        let Some(source) = self.source.clone() else {
            return;
        };
        let text = duckify_i18n::t("notice.radio_searching");
        self.bus.publish(Action::Toast(text));
        self.search = JoinSet::new();
        self.search.spawn(async move {
            let songs = source.radio(radio.seed(), SONGS).await;
            (radio, songs)
        });
    }

    fn found(&mut self, radio: Radio, songs: Result<Vec<Track>, CatalogError>) {
        let songs = match songs {
            Ok(songs) if !songs.is_empty() => songs,
            Ok(_) => {
                let text = duckify_i18n::t("notice.radio_empty");
                self.bus.publish(Action::Notice(text));
                return;
            }
            Err(e) => {
                tracing::warn!(error = %e, "no radio");
                let action = duckify_i18n::t("notice.action_radio");
                self.bus.publish(Action::Notice(duckify_i18n::tf(
                    "notice.failed",
                    &[("action", &action), ("error", &e)],
                )));
                return;
            }
        };
        let first = match radio {
            Radio::Track(track) => Some(*track),
            _ => None,
        };
        let mut tracks: Vec<Track> = first.into_iter().chain(songs).collect();
        // The same song from another release has a different ID.
        let mut present = HashSet::new();
        tracks.retain(|t| {
            let artist = t.artists.first().map(|a| a.id.clone());
            present.insert((t.name.to_lowercase(), artist))
        });
        tracing::info!(songs = tracks.len(), "radio starts");
        let items = tracks.iter().map(QueueItem::from).collect();
        self.bus.publish(Action::TracksKnown(tracks));
        let _ = self.player.send(PlayerCommand::GoOnWith {
            tracks: items,
            context: PlayContext::None,
        });
    }
}
