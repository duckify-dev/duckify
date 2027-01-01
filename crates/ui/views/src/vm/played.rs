//! What the user listened to lately, as cards on Home.

use super::{album_card, AlbumCard, ArtistCard, MixCard, Route};
use duckify_app::{AppState, PlayContext, Played, PlayedList};
use duckify_domain::TrackId;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlayedItem {
    Album(AlbumCard),
    Artist(ArtistCard),
    Playlist(MixCard),
    Saved,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlayedCard {
    pub item: PlayedItem,
    pub route: Route,
    /// The song to go on from.
    pub track: Option<TrackId>,
    /// It is what the player has now, and whether it is not paused.
    pub current: bool,
    pub playing: bool,
}

impl PlayedCard {
    fn new(p: &Played, s: &AppState) -> Self {
        let (item, route, context) = match &p.list {
            PlayedList::Album(a) => (
                PlayedItem::Album(album_card(a)),
                Route::Album(a.id.clone()),
                PlayContext::Album(a.id.clone()),
            ),
            PlayedList::Artist(a) => (
                PlayedItem::Artist(ArtistCard::from(a)),
                Route::Artist(a.id.clone()),
                PlayContext::Artist(a.id.clone()),
            ),
            PlayedList::Playlist(p) => {
                // It may have got another name or cover since.
                let now = s.library.playlist(&p.id).unwrap_or(p);
                (
                    PlayedItem::Playlist(MixCard::from(now)),
                    Route::Playlist(p.id.clone()),
                    PlayContext::Playlist(p.id.clone()),
                )
            }
            PlayedList::Saved => (PlayedItem::Saved, Route::Saved, PlayContext::SavedTracks),
        };
        let current =
            !s.plays_elsewhere() && s.queue.current.is_some() && s.queue.context == context;
        Self {
            item,
            route,
            track: p.track.clone(),
            current,
            playing: current && s.playback.is_playing(),
        }
    }
}

/// The last one first.
pub fn recently_played(s: &AppState) -> Vec<PlayedCard> {
    let played = s.library.recently_played.iter();
    played.map(|p| PlayedCard::new(p, s)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use duckify_app::{Loadable, PlaybackStatus};
    use duckify_domain::testing::fake_playlist;
    use std::sync::Arc;

    #[test]
    fn a_card_has_the_new_name_and_knows_whether_it_plays() {
        let played = |list| Played {
            list,
            track: Some("t".into()),
        };
        let mut s = AppState::default();
        s.library.recently_played = Arc::new(vec![
            played(PlayedList::Playlist(fake_playlist("p", "Old"))),
            played(PlayedList::Saved),
        ]);
        s.library.playlists = Loadable::Loaded(vec![fake_playlist("p", "New")]);
        s.queue.current = Some("t".into());
        s.queue.context = PlayContext::Playlist("p".into());
        s.playback.status = PlaybackStatus::Playing;
        let cards = recently_played(&s);
        assert!(matches!(&cards[0].item, PlayedItem::Playlist(p) if p.name == "New"));
        assert!(cards[0].current && cards[0].playing);
        assert!(!cards[1].current && !cards[1].playing);
        // Another device plays: this computer's queue is not what is heard.
        s.local = Some(Box::default());
        assert!(!recently_played(&s)[0].current);
    }
}
