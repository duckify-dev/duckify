//! Komande plejera (Command pattern).

use crate::event::Elsewhere;
use crate::policy::repeat::RepeatMode;
use crate::policy::shuffle::ShuffleMode;
use duckify_domain::{AlbumId, ArtistId, PlaylistId, TrackId};
use std::time::Duration;

/// Pesma u redu, sa podacima koji trebaju politikama (gapless, smart shuffle).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueueItem {
    pub id: TrackId,
    pub album: Option<AlbumId>,
    pub artist: Option<ArtistId>,
    /// Suggested by smart shuffle: not a part of the album or playlist.
    pub mixed_in: bool,
}

impl QueueItem {
    pub fn new(id: TrackId) -> Self {
        Self {
            id,
            album: None,
            artist: None,
            mixed_in: false,
        }
    }
}

impl From<TrackId> for QueueItem {
    fn from(id: TrackId) -> Self {
        Self::new(id)
    }
}

impl From<&duckify_domain::Track> for QueueItem {
    fn from(t: &duckify_domain::Track) -> Self {
        Self {
            id: t.id.clone(),
            album: t.album.as_ref().map(|a| a.id.clone()),
            artist: t.artists.first().map(|a| a.id.clone()),
            mixed_in: false,
        }
    }
}

/// Stable location of an upcoming item in the queue snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QueueLocation {
    /// Position in the manually queued items, including play-next items.
    Manual { index: usize, track_id: TrackId },
    /// Position in the upcoming items from the current album or playlist.
    Context { index: usize, track_id: TrackId },
    /// Position in the tracks that follow the context.
    Suggested { index: usize, track_id: TrackId },
}

/// The lists that upcoming songs come from, in the order they play.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QueueSection {
    Manual,
    Context,
    Suggested,
}

/// Where a moved song lands: before the song that has this index once the moved one is
/// taken out. Past the end of the list means at its end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QueueSlot {
    pub section: QueueSection,
    pub index: usize,
}

impl QueueLocation {
    pub fn track_id(&self) -> &TrackId {
        match self {
            Self::Manual { track_id, .. }
            | Self::Context { track_id, .. }
            | Self::Suggested { track_id, .. } => track_id,
        }
    }

    /// The slot that puts the song back where it is.
    pub fn slot(&self) -> QueueSlot {
        let (section, index) = match self {
            Self::Manual { index, .. } => (QueueSection::Manual, *index),
            Self::Context { index, .. } => (QueueSection::Context, *index),
            Self::Suggested { index, .. } => (QueueSection::Suggested, *index),
        };
        QueueSlot { section, index }
    }
}

/// Odakle dolaze pesme koje se puštaju.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum PlayContext {
    #[default]
    None,
    Album(AlbumId),
    Playlist(PlaylistId),
    Artist(ArtistId),
    SavedTracks,
}

impl PlayContext {
    /// Episodes of a podcast, which are heard in their order.
    pub fn is_podcast(&self) -> bool {
        matches!(self, Self::Album(id) if id.is_show())
    }
}

/// A change of the queue that does not touch what plays now. Every player does these the
/// same way, with [`Queue::apply`](crate::Queue::apply).
#[derive(Clone, Debug, PartialEq)]
pub enum QueueEdit {
    /// Songs heard before this run of the app, the newest first. Shuffle puts them late.
    SetRecent(Vec<TrackId>),
    SetShuffle(ShuffleMode),
    /// Suggested songs to spread between the upcoming ones (only in smart shuffle).
    MixIn(Vec<QueueItem>),
    /// The suggested song became a part of the playlist.
    KeepMixedIn(TrackId),
    SetRepeat(RepeatMode),
    /// Behind everything that was queued by hand.
    Enqueue(Vec<QueueItem>),
    /// Right after the current song.
    PlayNext(Vec<QueueItem>),
    /// Songs for when the context runs out; they count only for the
    /// `QueueSnapshot::context_id` they were found for.
    Suggest {
        context_id: u64,
        tracks: Vec<QueueItem>,
    },
    /// Empties what was queued by hand.
    Clear,
    /// Takes out one upcoming song.
    Remove(QueueLocation),
    /// Moves one upcoming song to another place, also from one list to another.
    Move {
        from: QueueLocation,
        to: QueueSlot,
    },
}

impl From<QueueEdit> for PlayerCommand {
    fn from(edit: QueueEdit) -> Self {
        Self::Queue(edit)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum PlayerCommand {
    /// Zamenjuje kontekst reda i pušta `tracks[start]`.
    PlayTracks {
        tracks: Vec<QueueItem>,
        start: usize,
        context: PlayContext,
    },
    /// Replaces the context and plays it from the beginning: its first song, or any
    /// with shuffle on.
    PlayFromStart {
        tracks: Vec<QueueItem>,
        context: PlayContext,
    },
    /// Like `PlayTracks` from the first one, but if that is the current track already, it
    /// goes on where it is and only what follows changes.
    GoOnWith {
        tracks: Vec<QueueItem>,
        context: PlayContext,
    },
    Pause,
    Resume,
    TogglePause,
    Stop,
    Next,
    /// Na početak pesme ako je prošlo više od 3 s, inače prethodna.
    Previous,
    /// Povratak na pesmu iz istorije, `back`-tu unazad (1 = poslednja puštena).
    BackTo {
        back: usize,
        track_id: TrackId,
    },
    Seek(Duration),
    /// 0.0 ..= 1.0
    SetVolume(f32),
    /// Changes what comes next; the current song goes on.
    Queue(QueueEdit),
    /// Jumps to an upcoming song; the skipped ones go to the history.
    SkipTo(QueueLocation),
    /// The other device that was playing is gone: control this player again.
    ForgetElsewhere,
    /// Another device was given these tracks of our queue, the current one first.
    SentElsewhere(Vec<TrackId>),
    /// What the Web API says about the active device, for a player that is not told by
    /// Spotify itself; `None` = no device is active. Ignored while this player plays.
    ReportElsewhere(Option<Elsewhere>),
    /// The queue of the device that plays `track`.
    ReportQueue {
        track: TrackId,
        next: Vec<TrackId>,
    },
    /// Continues here what another device plays.
    TakeBack,
    /// Fills the queue without playing: `tracks[start]` waits, paused at `position`.
    Load {
        tracks: Vec<QueueItem>,
        start: usize,
        context: PlayContext,
        position: Duration,
    },
    /// Sleep timer: the music fades out over this long and then pauses.
    FadeOut(Duration),
    /// Sleep timer: pause when the current track ends, with the next one waiting.
    PauseAfterTrack,
    /// Takes back `FadeOut` and `PauseAfterTrack`.
    StayAwake,
}

impl PlayerCommand {
    /// Goes to the device that plays now, whichever that is.
    pub fn controls_playback(&self) -> bool {
        matches!(
            self,
            Self::Pause
                | Self::Resume
                | Self::TogglePause
                | Self::Stop
                | Self::Next
                | Self::Previous
                | Self::Seek(_)
                | Self::SetVolume(_)
        )
    }
}
