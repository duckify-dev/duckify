//! Playback on another device of the account, as the remote player reports it.
//!
//! Our queue goes along: it follows what that device plays, is what "next" plays there,
//! and takes over that device's queue when it plays something else.

use crate::command::PlayerCommand;
use crate::event::{Elsewhere, PlayerEvent};
use crate::player::RESTART_THRESHOLD;
use crate::queue::Queue;
use duckify_domain::ports::{ConnectCommand, RemoteEvent, RemoteStatus};
use duckify_domain::TrackId;
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

/// What is reported this soon after a command may be from before it.
const SETTLE: Duration = Duration::from_secs(1);
/// A track we started there shows up within this time, or it did not start.
const START_TIMEOUT: Duration = Duration::from_secs(6);

/// A track change with at most this much left is the natural end, not a choice made in
/// another Spotify app.
pub(crate) const NEAR_END: Duration = Duration::from_secs(6);
/// Another device gets the next track, if it does not have it, this long before the
/// end of the current one. Not earlier: it would stay in that device's queue if
/// something else is chosen.
const FEED_BEFORE_END: Duration = Duration::from_secs(15);
/// Another device is paused this long before the end of the track, because the command
/// takes a moment to reach it and the next track must not start.
const SLEEP_BEFORE_END: Duration = Duration::from_secs(1);

/// A track we started, not reported yet.
struct Starting {
    /// Reports of these are from before it.
    old: Vec<TrackId>,
    until: Instant,
}

struct Other {
    track: Option<TrackId>,
    duration: Option<Duration>,
    playing: bool,
    position: Duration,
    /// When `position` was right.
    at: Instant,
    /// It has played since it became the active device. A track left paused there
    /// long ago does not replace Duckify's own.
    shown: bool,
    settle_until: Instant,
    starting: Option<Starting>,
}

impl Other {
    fn new() -> Self {
        let now = Instant::now();
        Self {
            track: None,
            duration: None,
            playing: false,
            position: Duration::ZERO,
            at: now,
            shown: false,
            settle_until: now,
            starting: None,
        }
    }

    fn state(&self) -> Option<Elsewhere> {
        let track = self.track.clone().filter(|_| self.shown)?;
        Some(Elsewhere {
            track,
            duration: self.duration,
            playing: self.playing,
            position: self.now(),
            our_queue: false,
        })
    }

    fn settled(&self) -> bool {
        self.starting.is_none() && Instant::now() >= self.settle_until
    }

    /// The track that plays there, as far as it is certain.
    fn settled_track(&self) -> Option<&TrackId> {
        self.track.as_ref().filter(|_| self.shown && self.settled())
    }

    fn remaining(&self) -> Option<Duration> {
        self.duration.map(|d| d.saturating_sub(self.now()))
    }

    /// We start `track` there: shown at once, without waiting for the report.
    fn start(&mut self, track: TrackId) {
        let mut old = self.starting.take().map_or_else(Vec::new, |s| s.old);
        old.extend(self.track.take());
        old.retain(|t| *t != track);
        self.starting = (!old.is_empty()).then(|| Starting {
            old,
            until: Instant::now() + START_TIMEOUT,
        });
        self.track = Some(track);
        self.duration = None;
        self.playing = true;
        self.shown = true;
        self.set_position(Duration::ZERO);
        self.settle_until = Instant::now() + SETTLE;
    }

    fn now(&self) -> Duration {
        let position = if self.playing {
            self.position + self.at.elapsed()
        } else {
            self.position
        };
        self.duration.map_or(position, |d| position.min(d))
    }

    fn set_position(&mut self, position: Duration) {
        self.position = position;
        self.at = Instant::now();
    }

    fn set_playing(&mut self, playing: bool) {
        self.set_position(self.now());
        self.playing = playing;
    }

    fn on_event(&mut self, event: RemoteEvent) {
        if let Some(starting) = &self.starting {
            let old = match &event {
                RemoteEvent::Track { id, .. } => starting.old.contains(id),
                _ => true,
            };
            if old && Instant::now() < starting.until {
                return;
            }
            self.starting = None;
        }
        let settled = Instant::now() >= self.settle_until;
        match event {
            RemoteEvent::Track { id, duration } => {
                if self.track.as_ref() != Some(&id) {
                    self.track = Some(id);
                    self.duration = None;
                    self.set_position(Duration::ZERO);
                }
                self.duration = duration.or(self.duration);
            }
            RemoteEvent::Status(RemoteStatus::Idle) => *self = Self::new(),
            RemoteEvent::Status(status) if settled => {
                let playing = status != RemoteStatus::Paused;
                self.set_playing(playing);
                self.shown |= playing;
            }
            RemoteEvent::Position(position) if settled => self.set_position(position),
            _ => {}
        }
    }

    /// Does the command at once here, and says what to tell the device.
    fn command(&mut self, command: &PlayerCommand) -> Option<ConnectCommand> {
        let wanted = match command {
            PlayerCommand::Pause | PlayerCommand::Stop => ConnectCommand::Pause,
            PlayerCommand::Resume => ConnectCommand::Play,
            PlayerCommand::TogglePause if self.playing => ConnectCommand::Pause,
            PlayerCommand::TogglePause => ConnectCommand::Play,
            PlayerCommand::Previous if self.now() > RESTART_THRESHOLD => {
                ConnectCommand::Seek(Duration::ZERO)
            }
            // The track that follows is known only once the device reports it.
            PlayerCommand::Previous => return Some(ConnectCommand::Previous),
            PlayerCommand::Next => return Some(ConnectCommand::Next),
            PlayerCommand::Seek(p) => {
                ConnectCommand::Seek(self.duration.map_or(*p, |d| (*p).min(d)))
            }
            PlayerCommand::SetVolume(v) => ConnectCommand::SetVolume(v.clamp(0.0, 1.0)),
            _ => return None,
        };
        match &wanted {
            ConnectCommand::Play => self.set_playing(true),
            ConnectCommand::Pause => self.set_playing(false),
            ConnectCommand::Seek(p) => self.set_position(*p),
            ConnectCommand::SetVolume(_) => return Some(wanted),
            _ => {}
        }
        self.settle_until = Instant::now() + SETTLE;
        Some(wanted)
    }
}

/// Tracks of our queue that the other device has.
struct Sent {
    /// Given at once; it plays them one after another.
    tracks: Vec<TrackId>,
    /// Which of `tracks` it goes on to.
    next: usize,
    /// Put in that device's own queue, so it plays before `tracks` go on.
    fed: Option<TrackId>,
    /// They are that device's own queue, which ours took over.
    theirs: bool,
}

impl Sent {
    /// `playing` is what that device plays now, as far as it is known.
    fn new(tracks: Vec<TrackId>, playing: Option<&TrackId>) -> Self {
        let next = usize::from(playing.is_some() && playing == tracks.first());
        Self {
            tracks,
            next,
            fed: None,
            theirs: false,
        }
    }

    fn fed(&self) -> Option<&TrackId> {
        self.fed.as_ref()
    }

    fn feed(&mut self, track: TrackId) {
        self.fed = Some(track);
    }

    /// The device plays `track` now; `true` = it went back to it.
    fn moved_to(&mut self, track: &TrackId) -> bool {
        if self.fed.as_ref() == Some(track) {
            self.fed = None;
            return false;
        }
        let (before, after) = self.tracks.split_at(self.next);
        if before.last() == Some(track) {
            return true;
        }
        let ahead = after.iter().position(|t| t == track);
        let back = ahead.is_none();
        let at = ahead
            .map(|i| self.next + i)
            .or_else(|| before.iter().rposition(|t| t == track));
        let Some(at) = at else {
            // A track of its own.
            return false;
        };
        self.next = at + 1;
        // Its own queue comes first, so what we put there did not arrive.
        self.fed = None;
        back
    }

    /// Whether the device plays `track` without being told: right after the current
    /// one, or for one that is not `urgent` also later.
    fn has(&self, track: &TrackId, urgent: bool) -> bool {
        let ahead = &self.tracks[self.next..];
        if urgent {
            ahead.first() == Some(track)
        } else {
            ahead.contains(track)
        }
    }
}

/// Who takes a command while another device may be the active one.
pub(crate) enum Routed {
    /// The player here.
    Here,
    /// That device was told.
    There,
    /// That device plays this track now, which our queue went to.
    Plays(TrackId),
}

/// What a report changed.
#[derive(Default)]
pub(crate) struct Followed {
    /// Our queue went to this track too.
    pub(crate) track: Option<TrackId>,
    /// One track ended there and another one started.
    pub(crate) went_on: bool,
}

/// The other device and our queue on it, for every kind of player here.
pub(crate) struct Away {
    other: Other,
    /// What that device has of our queue; `None` = nothing, as far as we know.
    sent: Option<Sent>,
    events: Sender<PlayerEvent>,
    reported: Instant,
}

impl Away {
    pub(crate) fn new(events: Sender<PlayerEvent>) -> Self {
        Self {
            other: Other::new(),
            sent: None,
            events,
            reported: Instant::now(),
        }
    }

    pub(crate) fn state(&self) -> Option<Elsewhere> {
        self.other.state()
    }

    pub(crate) fn shown(&self) -> bool {
        self.other.shown && self.other.track.is_some()
    }

    /// Our queue is a copy of that device's own one.
    pub(crate) fn has_theirs(&self) -> bool {
        self.sent.as_ref().is_some_and(|s| s.theirs)
    }

    fn emit(&mut self, queue: &Queue) {
        self.reported = Instant::now();
        let mut state = self.state();
        if let Some(e) = &mut state {
            let current = queue.current().is_some_and(|i| i.id == e.track);
            e.our_queue = current && self.sent.as_ref().is_some_and(|s| !s.theirs);
        }
        let _ = self.events.send(PlayerEvent::Elsewhere(state));
    }

    fn tell(&self, command: ConnectCommand) {
        let _ = self.events.send(PlayerEvent::ControlElsewhere(command));
    }

    pub(crate) fn report_position(&mut self, interval: Duration, queue: &Queue) {
        if self.shown() && self.other.playing && self.reported.elapsed() >= interval {
            self.emit(queue);
        }
    }

    pub(crate) fn forget(&mut self, queue: &Queue) {
        let shown = self.shown();
        self.other = Other::new();
        self.sent = None;
        if shown {
            self.emit(queue);
        }
    }

    /// That device got these tracks of our queue, the current one first.
    pub(crate) fn sent(&mut self, tracks: Vec<TrackId>) {
        let playing = self.state().map(|e| e.track);
        self.sent = Some(Sent::new(tracks, playing.as_ref()));
    }

    /// While another device plays, our queue plays there.
    pub(crate) fn command(&mut self, cmd: &PlayerCommand, queue: &mut Queue) -> Routed {
        let Some(playing) = self.state().map(|e| e.track) else {
            return Routed::Here;
        };
        let ours = queue.current().map(|i| &i.id) == Some(&playing) && !self.has_theirs();
        let restart = self.other.now() > RESTART_THRESHOLD;
        let track = match cmd {
            PlayerCommand::Next if queue.peek_skip().is_some() => queue.advance(true),
            PlayerCommand::Previous if ours && !restart => queue.previous(),
            PlayerCommand::SkipTo(target) => queue.skip_to(target),
            PlayerCommand::BackTo { back, track_id } => queue.back_to(*back, track_id),
            PlayerCommand::PlayTracks {
                tracks,
                start,
                context,
            } if !tracks.is_empty() => queue.set_context(tracks.clone(), *start, context.clone()),
            PlayerCommand::GoOnWith { tracks, context } if !tracks.is_empty() => {
                queue.set_context(tracks.clone(), 0, context.clone())
            }
            PlayerCommand::PlayFromStart { tracks, context } if !tracks.is_empty() => {
                queue.set_context_from_start(tracks.clone(), context.clone())
            }
            _ => None,
        };
        if let Some(track) = track.map(|i| i.id.clone()) {
            self.play(track.clone(), *cmd == PlayerCommand::Next, queue);
            return Routed::Plays(track);
        }
        if let Some(c) = self.other.command(cmd) {
            self.tell(c);
            self.emit(queue);
            return Routed::There;
        }
        match cmd {
            PlayerCommand::SkipTo(_) | PlayerCommand::BackTo { .. } => Routed::There,
            _ => Routed::Here,
        }
    }

    /// `track`, now the current one of our queue, with what follows it.
    fn play(&mut self, track: TrackId, next: bool, queue: &Queue) {
        // Already the next one there. Starting it by name would play a fed one twice,
        // and cut a queue of that device's own down to what we know of it.
        let there = |s: &&mut Sent| {
            s.fed() == Some(&track) || (s.theirs && s.fed().is_none() && s.has(&track, true))
        };
        let command = match self.sent.as_mut().filter(|_| next).filter(there) {
            Some(sent) => {
                sent.moved_to(&track);
                ConnectCommand::Next
            }
            None => {
                let tracks = queue.snapshot().from_track(track.clone());
                self.sent = Some(Sent::new(tracks.clone(), Some(&track)));
                ConnectCommand::PlayTracks(tracks)
            }
        };
        tracing::info!(%track, "our queue plays on the other device");
        self.other.start(track);
        self.tell(command);
        self.emit(queue);
    }

    /// What that device does, as the player here or the Web API reports it.
    pub(crate) fn on_events(
        &mut self,
        events: impl IntoIterator<Item = RemoteEvent>,
        queue: &mut Queue,
    ) -> Followed {
        let shown = self.state();
        let ended = self.other.remaining().map_or(true, |left| left <= NEAR_END);
        for event in events {
            self.other.on_event(event);
        }
        let now = self.state();
        if shown == now {
            return Followed::default();
        }
        let before = shown.as_ref().map(|e| &e.track);
        let track = now.map(|e| e.track).filter(|t| before != Some(t));
        let back = match (&mut self.sent, &track) {
            (Some(sent), Some(track)) => sent.moved_to(track),
            _ => false,
        };
        let followed = Followed {
            went_on: track.is_some() && shown.is_some() && ended,
            track: self.follow(back, queue),
        };
        self.emit(queue);
        followed
    }

    /// A whole answer of the Web API; `None` = no device is active.
    pub(crate) fn on_report(&mut self, state: Option<Elsewhere>, queue: &mut Queue) -> Followed {
        let Some(e) = state else {
            // Right after a command the answer may still be from before it.
            if self.other.settled() {
                self.forget(queue);
            }
            return Followed::default();
        };
        let status = if e.playing {
            RemoteStatus::Playing
        } else {
            RemoteStatus::Paused
        };
        let events = [
            RemoteEvent::Track {
                id: e.track,
                duration: e.duration,
            },
            RemoteEvent::Position(e.position),
            RemoteEvent::Status(status),
        ];
        self.on_events(events, queue)
    }

    /// The other device went on, or `back`, to another track of our queue: so does the
    /// queue. Gives that track.
    pub(crate) fn follow(&self, back: bool, queue: &mut Queue) -> Option<TrackId> {
        let track = self.state()?.track;
        if queue.current().is_some_and(|i| i.id == track) {
            return None;
        }
        let followed = if back && queue.peek_previous().is_some_and(|i| i.id == track) {
            queue.previous()
        } else {
            queue.follow_to(&track)
        };
        followed.map(|i| i.id.clone())
    }

    /// That device's own queue, read while it played `track`: ours becomes the same,
    /// unless it is the one that plays there. `true` = it changed.
    pub(crate) fn adopt(&mut self, track: TrackId, next: Vec<TrackId>, queue: &mut Queue) -> bool {
        if !self.other.settled() || self.state().map_or(true, |e| e.track != track) {
            return false;
        }
        let current = queue.current().is_some_and(|i| i.id == track);
        if current && self.sent.as_ref().is_some_and(|s| !s.theirs) {
            return false;
        }
        // Queued by hand for what played before, so not for this device.
        let first = !self.has_theirs();
        let mut tracks = vec![track.clone()];
        tracks.extend(next);
        let fed = self.sent.take().filter(|s| s.theirs).and_then(|s| s.fed);
        self.sent = Some(Sent {
            fed,
            theirs: true,
            ..Sent::new(tracks.clone(), Some(&track))
        });
        if first {
            queue.clear_up_next();
        }
        let _ = self.events.send(PlayerEvent::QueueAdopted(tracks.clone()));
        queue.adopt(tracks);
        self.emit(queue);
        true
    }

    /// The device is about to go on to something else than our next track, because it
    /// does not have it: hand it over.
    pub(crate) fn feed(&mut self, queue: &Queue) {
        let Some(sent) = self.sent.as_mut().filter(|s| s.fed().is_none()) else {
            return;
        };
        let Some(playing) = self.other.settled_track() else {
            return;
        };
        let left = self.other.remaining();
        if queue.current().map(|i| &i.id) != Some(playing)
            || !self.other.playing
            || left.map_or(true, |left| left > FEED_BEFORE_END)
        {
            return;
        }
        let manual = queue.next_is_manual();
        let Some(next) = queue.peek_next().map(|i| i.id.clone()) else {
            return;
        };
        // Its own queue goes on by itself, also past the part that we know.
        if next == *playing || sent.has(&next, manual) || (sent.theirs && !manual) {
            return;
        }
        sent.feed(next.clone());
        self.tell(ConnectCommand::Enqueue(next));
    }

    /// The track there ends in a moment, so a sleep timer that waits for it has to act.
    pub(crate) fn ends_now(&self) -> bool {
        let left = self.other.remaining();
        self.other.playing
            && self.other.settled_track().is_some()
            && left.is_some_and(|left| left <= SLEEP_BEFORE_END)
    }

    /// Playback comes to this computer: what to play here, and from where.
    pub(crate) fn take_back(&mut self, queue: &Queue) -> Option<(TrackId, Duration)> {
        let e = self.state()?;
        self.forget(queue);
        Some((e.track, e.position))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(t: &str) -> TrackId {
        t.into()
    }

    fn sent(tracks: &[&str]) -> Sent {
        Sent::new(tracks.iter().map(|t| id(t)).collect(), None)
    }

    #[test]
    fn sent_tracks_are_followed_forward_and_back() {
        let mut s = sent(&["a", "b", "c", "a"]);
        assert!(s.has(&id("a"), true), "not started yet");
        assert!(!s.moved_to(&id("a")));
        assert!(s.has(&id("b"), true));
        // Reported again: still the first "a", not the last.
        s.moved_to(&id("a"));
        assert!(s.has(&id("b"), true));
        assert!(!s.moved_to(&id("c")), "skipped one");
        assert!(!s.has(&id("b"), false));
        assert!(s.moved_to(&id("b")), "went back");
        assert!(s.has(&id("c"), true));
        assert!(!s.moved_to(&id("own")));
        assert!(s.has(&id("c"), true));
        assert!(s.has(&id("a"), false) && !s.has(&id("a"), true));
    }

    #[test]
    fn track_that_was_fed_comes_before_the_rest() {
        let mut s = Sent::new(vec![id("a"), id("b"), id("c")], Some(&id("a")));
        s.feed(id("x"));
        s.moved_to(&id("x"));
        assert!(s.fed().is_none());
        assert!(s.has(&id("b"), true));
        // Never arrived there: the device went on without it.
        s.feed(id("y"));
        s.moved_to(&id("b"));
        assert!(s.fed().is_none());
        assert!(s.has(&id("c"), true));
    }
}
