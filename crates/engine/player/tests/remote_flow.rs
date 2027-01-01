//! The player over a fake remote player: queue, hand-over, capture, failures.

use duckify_domain::ports::{
    AudioCapture, AudioSink, CaptureState, ConnectCommand, RemoteCommand, RemoteEvent,
    RemotePlayer, RemoteStatus, SinkEvent,
};
use duckify_domain::testing::FakeSink;
use duckify_domain::{AudioFormat, AudioQuality, SourceError, TrackId};
use duckify_player::{
    Elsewhere, PlayContext, Player, PlayerCommand, PlayerConfig, PlayerEvent, PlayerState,
    QueueEdit, QueueItem, QueueLocation, QueueSection, QueueSlot, RepeatMode,
};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

struct FakeRemote {
    sent: Sender<RemoteCommand>,
    events: Receiver<RemoteEvent>,
    refuse: Arc<Mutex<Option<SourceError>>>,
}

impl RemotePlayer for FakeRemote {
    fn send(&mut self, command: RemoteCommand) -> Result<(), SourceError> {
        if let Some(e) = self.refuse.lock().unwrap().clone() {
            return Err(e);
        }
        let _ = self.sent.send(command);
        Ok(())
    }
    fn poll(&mut self) -> Vec<RemoteEvent> {
        self.events.try_iter().collect()
    }
}

#[derive(Clone)]
struct FakeCapture {
    state: Arc<Mutex<CaptureState>>,
    released: Arc<Mutex<bool>>,
    /// Frames given so far of a sine; `None` gives a constant level.
    sine: Arc<Mutex<Option<usize>>>,
}

impl AudioCapture for FakeCapture {
    fn state(&self) -> CaptureState {
        *self.state.lock().unwrap()
    }
    fn read(&mut self, _: AudioFormat, _: f32, out: &mut Vec<f32>) -> bool {
        match &mut *self.sine.lock().unwrap() {
            Some(at) => {
                out.extend((*at..*at + 256).flat_map(|i| [(i as f32 * 0.05).sin() * 0.5; 2]));
                *at += 256;
            }
            None => out.extend([0.5; 128]),
        }
        false
    }
    fn discard(&mut self) {}
    fn release(&mut self) {
        *self.released.lock().unwrap() = true;
        *self.state.lock().unwrap() = CaptureState::Direct;
    }
}

#[derive(Clone)]
struct SharedSink(Arc<Mutex<FakeSink>>);

impl AudioSink for SharedSink {
    fn input_format(&self) -> AudioFormat {
        self.0.lock().unwrap().input_format()
    }
    fn write(&mut self, samples: &[f32]) -> usize {
        self.0.lock().unwrap().write(samples)
    }
    fn free_space(&self) -> usize {
        self.0.lock().unwrap().free_space()
    }
    fn buffered(&self) -> usize {
        self.0.lock().unwrap().buffered()
    }
    fn clear(&mut self) {
        self.0.lock().unwrap().clear()
    }
    fn set_volume(&mut self, volume: f32) {
        self.0.lock().unwrap().set_volume(volume)
    }
    fn set_volume_immediately(&mut self, volume: f32) {
        self.0.lock().unwrap().set_volume_immediately(volume)
    }
    fn set_paused(&mut self, paused: bool) {
        self.0.lock().unwrap().set_paused(paused)
    }
    fn drain_events(&mut self) -> Vec<SinkEvent> {
        self.0.lock().unwrap().drain_events()
    }
}

struct Rig {
    player: Player,
    events: Receiver<PlayerEvent>,
    commands: Receiver<RemoteCommand>,
    remote: Sender<RemoteEvent>,
    refuse: Arc<Mutex<Option<SourceError>>>,
    capture: FakeCapture,
    sink: SharedSink,
}

/// The upcoming song of the played list at `index`.
fn in_context(index: usize, id: &str) -> QueueLocation {
    QueueLocation::Context {
        index,
        track_id: id.into(),
    }
}

fn id(s: &str) -> TrackId {
    TrackId::new(s)
}

fn rig() -> Rig {
    let (sent, commands) = mpsc::channel();
    let (remote, events) = mpsc::channel();
    let refuse = Arc::new(Mutex::new(None));
    let capture = FakeCapture {
        state: Arc::new(Mutex::new(CaptureState::Direct)),
        released: Arc::default(),
        sine: Arc::default(),
    };
    let mut sink = FakeSink::new(AudioFormat::CD);
    sink.capacity = Some(AudioFormat::CD.samples_for(Duration::from_millis(200)));
    let sink = SharedSink(Arc::new(Mutex::new(sink)));
    let (player, player_events) = Player::spawn_remote(
        FakeRemote {
            sent,
            events,
            refuse: refuse.clone(),
        },
        Some(Box::new(capture.clone())),
        sink.clone(),
        PlayerConfig::default(),
    )
    .unwrap();
    Rig {
        player,
        events: player_events,
        commands,
        remote,
        refuse,
        capture,
        sink,
    }
}

impl Rig {
    fn play(&self, ids: &[&str]) {
        self.player.send(PlayerCommand::PlayTracks {
            tracks: ids.iter().map(|i| QueueItem::new(id(i))).collect(),
            start: 0,
            context: PlayContext::None,
        });
    }

    fn expect(&self, wanted: RemoteCommand) {
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut seen = Vec::new();
        while Instant::now() < deadline {
            if let Ok(c) = self.commands.recv_timeout(Duration::from_millis(50)) {
                if c == wanted {
                    return;
                }
                seen.push(c);
            }
        }
        panic!("{wanted:?} not sent; sent {seen:?}");
    }

    fn wait(&self, mut pred: impl FnMut(&PlayerEvent) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut seen = Vec::new();
        while Instant::now() < deadline {
            if let Ok(e) = self.events.recv_timeout(Duration::from_millis(50)) {
                if pred(&e) {
                    return;
                }
                seen.push(e);
            }
        }
        panic!("event did not come; seen {seen:?}");
    }

    fn changed_to(&self, t: &str) {
        self.wait(|e| matches!(e, PlayerEvent::TrackChanged { track, .. } if *track == id(t)));
    }

    fn report(&self, events: impl IntoIterator<Item = RemoteEvent>) {
        for e in events {
            self.remote.send(e).unwrap();
        }
    }

    fn track(&self, t: &str) {
        self.report([RemoteEvent::Track {
            id: id(t),
            duration: Some(Duration::from_secs(100)),
        }]);
    }

    fn start(&self, t: &str) {
        self.expect(RemoteCommand::Play(id(t)));
        self.track(t);
        self.changed_to(t);
    }

    fn near_end(&self) {
        self.report([RemoteEvent::Position(Duration::from_secs(96))]);
    }

    fn silent(&self) {
        std::thread::sleep(Duration::from_millis(100));
        let extra: Vec<_> = self.commands.try_iter().collect();
        assert!(extra.is_empty(), "unexpected {extra:?}");
    }
}

#[test]
fn next_track_is_handed_over_and_follows_without_a_new_play() {
    let r = rig();
    r.play(&["a", "b", "c"]);
    r.start("a");
    r.near_end();
    r.expect(RemoteCommand::Enqueue(id("b")));
    r.report([RemoteEvent::Enqueued]);
    r.track("b");
    r.changed_to("b");
    r.silent();
}

#[test]
fn an_episode_is_started_not_handed_over() {
    let r = rig();
    let episode = "spotify:episode:e";
    r.play(&["a", episode]);
    r.start("a");
    r.near_end();
    r.silent();
    r.report([
        RemoteEvent::Position(Duration::from_secs(100)),
        RemoteEvent::Status(RemoteStatus::Idle),
    ]);
    r.start(episode);
}

#[test]
fn queue_changed_after_hand_over_still_plays_the_right_track() {
    let r = rig();
    r.play(&["a", "b"]);
    r.start("a");
    r.near_end();
    r.expect(RemoteCommand::Enqueue(id("b")));
    r.report([RemoteEvent::Enqueued]);
    r.player
        .send(QueueEdit::PlayNext(vec![QueueItem::new(id("x"))]));
    std::thread::sleep(Duration::from_millis(50));
    r.track("b");
    r.start("x");
}

#[test]
fn skipping_to_the_handed_over_track_uses_it_up() {
    let r = rig();
    r.play(&["a", "b"]);
    r.start("a");
    r.near_end();
    r.expect(RemoteCommand::Enqueue(id("b")));
    r.report([RemoteEvent::Enqueued]);
    std::thread::sleep(Duration::from_millis(50));
    r.player.send(PlayerCommand::Next);
    r.expect(RemoteCommand::SkipNext);
    r.track("b");
    r.changed_to("b");
}

#[test]
fn end_of_queue_stops_the_players_own_suggestions() {
    let r = rig();
    r.play(&["a"]);
    r.start("a");
    r.near_end();
    r.track("suggested");
    r.expect(RemoteCommand::Pause);
    r.wait(|e| matches!(e, PlayerEvent::EndOfQueue));
}

#[test]
fn suggestions_continue_the_music_after_the_last_track() {
    let r = rig();
    r.play(&["a"]);
    // Still about the track that played before.
    r.report([RemoteEvent::Suggestions(vec![id("old")])]);
    r.start("a");
    r.report([RemoteEvent::Suggestions(vec![id("s")])]);
    r.wait(|e| {
        assert_ne!(*e, PlayerEvent::Suggestions(vec![id("old")]));
        *e == PlayerEvent::Suggestions(vec![id("s")])
    });
    r.player.send(QueueEdit::Suggest {
        context_id: 1,
        tracks: vec![QueueItem::new(id("s"))],
    });
    r.near_end();
    r.expect(RemoteCommand::Enqueue(id("s")));
    r.report([RemoteEvent::Enqueued]);
    r.track("s");
    r.changed_to("s");
    r.silent();
}

#[test]
fn going_back_in_the_history_starts_that_track() {
    let r = rig();
    r.play(&["a", "b", "c"]);
    r.start("a");
    for next in ["b", "c"] {
        r.player.send(PlayerCommand::Next);
        r.start(next);
    }
    r.player.send(PlayerCommand::BackTo {
        back: 2,
        track_id: id("a"),
    });
    r.start("a");
    r.near_end();
    r.expect(RemoteCommand::Enqueue(id("b")));
}

#[test]
fn repeat_one_restarts_the_same_track() {
    let r = rig();
    r.player.send(QueueEdit::SetRepeat(RepeatMode::One));
    r.play(&["a", "b"]);
    r.start("a");
    r.near_end();
    r.expect(RemoteCommand::Enqueue(id("a")));
    r.report([
        RemoteEvent::Enqueued,
        RemoteEvent::Position(Duration::from_millis(200)),
    ]);
    r.changed_to("a");
    r.silent();
}

#[test]
fn late_start_of_a_skipped_track_is_ignored_and_substitutes_count() {
    let r = rig();
    r.play(&["a", "b", "c"]);
    r.start("a");
    r.player.send(PlayerCommand::Next);
    r.expect(RemoteCommand::Play(id("b")));
    r.player.send(PlayerCommand::Next);
    r.expect(RemoteCommand::Play(id("c")));
    // "b" starts late, then Spotify plays "c" under another ID.
    r.track("b");
    r.track("c-relinked");
    r.wait(|e| {
        assert!(!matches!(e, PlayerEvent::TrackChanged { track, .. } if *track == id("b")));
        matches!(e, PlayerEvent::TrackChanged { track, .. } if *track == id("c"))
    });
}

#[test]
fn pause_while_loading_stays_paused() {
    let r = rig();
    r.play(&["a"]);
    r.expect(RemoteCommand::Play(id("a")));
    r.player.send(PlayerCommand::Pause);
    r.expect(RemoteCommand::Pause);
    r.track("a");
    r.expect(RemoteCommand::Pause);
    r.wait(|e| matches!(e, PlayerEvent::StateChanged(PlayerState::Paused { .. })));
}

#[test]
fn track_that_fails_while_paused_does_not_start_the_next_one() {
    let r = rig();
    r.play(&["a", "b"]);
    r.expect(RemoteCommand::Play(id("a")));
    r.player.send(PlayerCommand::Pause);
    r.expect(RemoteCommand::Pause);
    r.report([RemoteEvent::PlayFailed(SourceError::NotFound)]);
    r.expect(RemoteCommand::Play(id("b")));
    r.track("b");
    r.expect(RemoteCommand::Pause);
    r.wait(|e| {
        matches!(e, PlayerEvent::StateChanged(PlayerState::Paused { track, .. }) if *track == id("b"))
    });
}

#[test]
fn unavailable_player_keeps_the_track_for_the_next_try() {
    let r = rig();
    *r.refuse.lock().unwrap() = Some(SourceError::NotAuthenticated);
    r.play(&["a", "b"]);
    r.wait(|e| matches!(e, PlayerEvent::TrackFailed { .. }));
    r.wait(|e| {
        matches!(e, PlayerEvent::StateChanged(PlayerState::Paused { track, .. }) if *track == id("a"))
    });
    *r.refuse.lock().unwrap() = None;
    r.player.send(PlayerCommand::Resume);
    r.start("a");
}

#[test]
fn playback_moved_away_resumes_here_at_the_same_position() {
    let r = rig();
    r.play(&["a"]);
    r.start("a");
    r.report([
        RemoteEvent::Position(Duration::from_secs(40)),
        RemoteEvent::Inactive,
    ]);
    r.wait(|e| matches!(e, PlayerEvent::StateChanged(PlayerState::Paused { .. })));
    r.player.send(PlayerCommand::Resume);
    r.expect(RemoteCommand::Play(id("a")));
    r.track("a");
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        assert!(Instant::now() < deadline, "no seek");
        if let Ok(RemoteCommand::Seek(p)) = r.commands.recv_timeout(Duration::from_millis(50)) {
            assert_eq!(p.as_secs(), 40);
            break;
        }
    }
}

fn volume(gain: f32) -> RemoteEvent {
    RemoteEvent::Volume {
        heard: gain,
        meant: gain,
    }
}

#[test]
fn a_volume_from_another_app_is_taken_as_it_is_meant_while_captured() {
    let r = rig();
    r.play(&["a"]);
    r.start("a");
    *r.capture.state.lock().unwrap() = CaptureState::Routed;
    r.expect(RemoteCommand::SetVolume(1.0));
    // Later than a level of the freshly opened stream.
    std::thread::sleep(Duration::from_millis(2600));
    r.report([RemoteEvent::Volume {
        heard: 0.1,
        meant: 0.25,
    }]);
    // The player goes back to full level, and our output plays the new one.
    r.expect(RemoteCommand::SetVolume(1.0));
    assert_eq!(r.sink.0.lock().unwrap().volume, 0.25);
}

#[test]
fn captured_audio_reaches_the_output_and_owns_the_volume() {
    let r = rig();
    r.player.send(PlayerCommand::SetVolume(0.3));
    r.expect(RemoteCommand::SetVolume(0.3));
    r.play(&["a"]);
    r.start("a");
    *r.capture.state.lock().unwrap() = CaptureState::Routed;
    r.expect(RemoteCommand::SetVolume(1.0));
    let deadline = Instant::now() + Duration::from_secs(3);
    while !r.sink.0.lock().unwrap().written.contains(&(0.5 * 0.3)) {
        assert!(Instant::now() < deadline, "no audio");
        std::thread::sleep(Duration::from_millis(5));
    }
    // Volume is now ours: the player is not told.
    r.player.send(PlayerCommand::SetVolume(0.6));
    r.silent();

    // Capture breaks: the player is turned down before it is heard directly.
    *r.capture.state.lock().unwrap() = CaptureState::Failed;
    r.expect(RemoteCommand::SetVolume(0.6));
    assert!(!*r.capture.released.lock().unwrap());
    r.report([volume(0.6)]);
    let deadline = Instant::now() + Duration::from_secs(1);
    while !*r.capture.released.lock().unwrap() {
        assert!(Instant::now() < deadline, "not released");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_player_about_to_be_captured_is_not_heard_until_then() {
    let r = rig();
    *r.capture.state.lock().unwrap() = CaptureState::Opening;
    r.report([RemoteEvent::Ready]);
    r.expect(RemoteCommand::SetVolume(0.0));
    r.player.send(PlayerCommand::SetVolume(0.3));
    r.play(&["a"]);
    r.start("a");
    r.remote.send(RemoteEvent::Active).unwrap();
    *r.capture.state.lock().unwrap() = CaptureState::Routed;
    // Never at 0.3 or full level before that.
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        assert!(Instant::now() < deadline, "not turned up");
        match r.commands.recv_timeout(Duration::from_millis(50)) {
            Ok(RemoteCommand::SetVolume(1.0)) => break,
            Ok(RemoteCommand::SetVolume(v)) => assert_eq!(v, 0.0),
            _ => {}
        }
    }
    assert_eq!(r.sink.0.lock().unwrap().volume, 0.3);
}

#[test]
fn a_player_that_cannot_be_captured_is_heard_directly() {
    let r = rig();
    *r.capture.state.lock().unwrap() = CaptureState::Opening;
    r.report([RemoteEvent::Ready]);
    r.expect(RemoteCommand::SetVolume(0.0));
    r.player.send(PlayerCommand::SetVolume(0.3));
    // Known at once, or after it played for a while.
    *r.capture.state.lock().unwrap() = CaptureState::Direct;
    r.expect(RemoteCommand::SetVolume(0.3));
    *r.capture.state.lock().unwrap() = CaptureState::Opening;
    r.expect(RemoteCommand::SetVolume(0.0));
    r.play(&["a"]);
    r.start("a");
    r.expect(RemoteCommand::SetVolume(0.3));
}

#[test]
fn a_full_output_leaves_out_one_piece_without_a_jump() {
    let r = rig();
    *r.capture.sine.lock().unwrap() = Some(0);
    r.play(&["a"]);
    r.start("a");
    *r.capture.state.lock().unwrap() = CaptureState::Routed;
    let capacity = r.sink.0.lock().unwrap().capacity.unwrap();
    let wait = |what: &str, done: &dyn Fn(&FakeSink) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !done(&r.sink.0.lock().unwrap()) {
            assert!(Instant::now() < deadline, "{what}");
            std::thread::sleep(Duration::from_millis(2));
        }
    };
    // Nothing plays while the output is away.
    wait("not full", &|s| s.pending == capacity);
    let full = r.sink.0.lock().unwrap().written.len();
    // It is back, but until it is half full nothing is added.
    r.sink.0.lock().unwrap().consume(capacity / 4);
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(r.sink.0.lock().unwrap().written.len(), full);
    r.sink.0.lock().unwrap().consume(capacity / 4 + 2);
    wait("not resumed", &|s| s.written.len() >= full + 2_048);
    let sink = r.sink.0.lock().unwrap();
    let left: Vec<f32> = sink.written.iter().step_by(2).copied().collect();
    let jump = left
        .windows(2)
        .map(|w| (w[0] - w[1]).abs())
        .fold(0.0, f32::max);
    // The sine itself moves by up to 0.025.
    assert!(jump < 0.031, "{jump}");
}

#[test]
fn quality_follows_the_track_that_plays() {
    let lossless = |bits| {
        Some(AudioQuality::Lossless {
            bit_depth: Some(bits),
        })
    };
    let r = rig();
    r.play(&["a", "b"]);
    r.start("a");
    r.report([RemoteEvent::Quality(lossless(24))]);
    r.wait(|e| {
        matches!(e, PlayerEvent::QualityChanged { track, quality }
            if *track == id("a") && *quality == lossless(24))
    });
    // The next track does not inherit it.
    r.player.send(PlayerCommand::Next);
    r.expect(RemoteCommand::Play(id("b")));
    r.track("b");
    r.wait(|e| {
        matches!(e, PlayerEvent::TrackChanged { track, quality: None, .. } if *track == id("b"))
    });
    r.report([RemoteEvent::Quality(lossless(16))]);
    r.wait(
        |e| matches!(e, PlayerEvent::QualityChanged { quality, .. } if *quality == lossless(16)),
    );
}

#[test]
fn tracks_left_in_the_players_queue_are_skipped() {
    let r = rig();
    r.play(&["a", "b", "c"]);
    r.start("a");
    r.near_end();
    r.expect(RemoteCommand::Enqueue(id("b")));
    r.report([RemoteEvent::Enqueued]);
    // Two tracks from an earlier run come before ours.
    r.track("old1");
    r.report([RemoteEvent::Waiting(vec![id("old2"), id("b")])]);
    r.expect(RemoteCommand::SkipNext);
    r.expect(RemoteCommand::SkipNext);
    r.track("old2");
    r.track("b");
    r.report([RemoteEvent::Waiting(vec![])]);
    r.changed_to("b");
    r.near_end();
    r.expect(RemoteCommand::Enqueue(id("c")));
    r.report([RemoteEvent::Enqueued]);
    r.track("c");
    r.changed_to("c");
    r.silent();
}

#[test]
fn skip_that_lands_on_an_old_track_goes_on_to_the_right_one() {
    let r = rig();
    r.play(&["a", "b"]);
    r.start("a");
    r.near_end();
    r.expect(RemoteCommand::Enqueue(id("b")));
    r.report([RemoteEvent::Enqueued]);
    std::thread::sleep(Duration::from_millis(50));
    r.player.send(PlayerCommand::Next);
    r.expect(RemoteCommand::SkipNext);
    r.track("old");
    r.report([RemoteEvent::Waiting(vec![id("b")])]);
    r.expect(RemoteCommand::SkipNext);
    r.silent();
}

#[test]
fn substitute_for_the_handed_over_track_is_left_playing() {
    let r = rig();
    r.play(&["a", "b", "c"]);
    r.start("a");
    r.near_end();
    r.expect(RemoteCommand::Enqueue(id("b")));
    r.report([RemoteEvent::Enqueued]);
    r.track("b2");
    r.report([RemoteEvent::Waiting(vec![])]);
    r.changed_to("b");
    r.silent();
}

#[test]
fn length_corrected_after_the_start_is_passed_on() {
    let r = rig();
    r.play(&["a", "b"]);
    r.start("a");
    r.report([RemoteEvent::Track {
        id: id("a"),
        duration: Some(Duration::from_secs(93)),
    }]);
    r.wait(|e| {
        matches!(e, PlayerEvent::DurationChanged { track, duration }
            if *track == id("a") && *duration == Duration::from_secs(93))
    });
    // A seek past it goes to the end that the player knows.
    r.player.send(PlayerCommand::Seek(Duration::from_secs(99)));
    r.expect(RemoteCommand::Seek(Duration::from_secs(93)));
}

/// The phone starts `t` at 20 s of 100.
fn phone_plays(r: &Rig, t: &str) {
    let event = |e| RemoteEvent::Elsewhere(Box::new(e));
    r.report([
        event(RemoteEvent::Track {
            id: id(t),
            duration: Some(Duration::from_secs(100)),
        }),
        event(RemoteEvent::Position(Duration::from_secs(20))),
        event(RemoteEvent::Status(RemoteStatus::Playing)),
    ]);
    r.wait(|e| matches!(e, PlayerEvent::Elsewhere(Some(o)) if o.track == id(t) && o.playing));
}

fn elsewhere(r: &Rig, pred: impl Fn(&Elsewhere) -> bool) {
    r.wait(|e| matches!(e, PlayerEvent::Elsewhere(Some(o)) if pred(o)));
}

#[test]
fn another_device_is_followed_and_controlled() {
    let r = rig();
    r.play(&["a", "b"]);
    r.start("a");
    r.report([RemoteEvent::Inactive]);
    r.wait(|e| matches!(e, PlayerEvent::StateChanged(PlayerState::Paused { .. })));
    phone_plays(&r, "x");
    while r.commands.try_recv().is_ok() {}
    // The position goes on by itself.
    elsewhere(&r, |o| o.position > Duration::from_millis(20_200));

    let told = |cmd, wanted: ConnectCommand| {
        r.player.send(cmd);
        r.wait(|e| *e == PlayerEvent::ControlElsewhere(wanted.clone()));
    };
    told(PlayerCommand::TogglePause, ConnectCommand::Pause);
    elsewhere(&r, |o| !o.playing);
    told(PlayerCommand::TogglePause, ConnectCommand::Play);
    let to = Duration::from_secs(50);
    told(PlayerCommand::Seek(to), ConnectCommand::Seek(to));
    elsewhere(&r, |o| o.position >= to);
    // A report from before the command does not undo it.
    r.report([RemoteEvent::Elsewhere(Box::new(RemoteEvent::Status(
        RemoteStatus::Paused,
    )))]);
    elsewhere(&r, |o| o.playing && o.position > to);
    told(
        PlayerCommand::Previous,
        ConnectCommand::Seek(Duration::ZERO),
    );
    told(PlayerCommand::Previous, ConnectCommand::Previous);
    told(
        PlayerCommand::SetVolume(0.3),
        ConnectCommand::SetVolume(0.3),
    );
    // Nothing of that goes to the player here: it could reach the phone.
    r.silent();
}

#[test]
fn own_queue_goes_on_after_another_device() {
    let r = rig();
    r.play(&["a", "b"]);
    r.start("a");
    r.report([
        RemoteEvent::Position(Duration::from_secs(40)),
        RemoteEvent::Inactive,
    ]);
    phone_plays(&r, "x");
    // Once the phone is gone a track plays here, and its late reports are ignored.
    r.player.send(PlayerCommand::ForgetElsewhere);
    r.player.send(PlayerCommand::SkipTo(in_context(0, "b")));
    r.wait(|e| *e == PlayerEvent::Elsewhere(None));
    r.expect(RemoteCommand::Play(id("b")));
    r.report([
        RemoteEvent::Elsewhere(Box::new(RemoteEvent::Status(RemoteStatus::Playing))),
        RemoteEvent::Active,
    ]);
    r.track("b");
    r.wait(|e| {
        assert!(!matches!(e, PlayerEvent::Elsewhere(Some(_))));
        matches!(e, PlayerEvent::TrackChanged { track, .. } if *track == id("b"))
    });
}

#[test]
fn track_moved_here_from_another_device_goes_on_where_it_was() {
    let r = rig();
    r.play(&["a", "b"]);
    r.start("a");
    r.report([RemoteEvent::Inactive]);
    phone_plays(&r, "x");
    r.report([RemoteEvent::Active]);
    r.wait(|e| *e == PlayerEvent::Elsewhere(None));
    std::thread::sleep(Duration::from_millis(1100));
    r.track("x");
    r.report([
        RemoteEvent::Position(Duration::from_secs(60)),
        RemoteEvent::Status(RemoteStatus::Playing),
    ]);
    r.changed_to("x");
    r.wait(|e| {
        matches!(e, PlayerEvent::Position { track, position }
            if *track == id("x") && position.as_secs() == 60)
    });
    // Then our own queue continues.
    r.near_end();
    r.expect(RemoteCommand::Enqueue(id("b")));
}

#[test]
fn track_left_paused_on_another_device_does_not_replace_ours() {
    let r = rig();
    let event = |e| RemoteEvent::Elsewhere(Box::new(e));
    r.report([
        event(RemoteEvent::Track {
            id: id("x"),
            duration: None,
        }),
        event(RemoteEvent::Status(RemoteStatus::Paused)),
    ]);
    std::thread::sleep(Duration::from_millis(100));
    r.play(&["a"]);
    r.wait(|e| {
        assert!(!matches!(e, PlayerEvent::Elsewhere(_)));
        matches!(e, PlayerEvent::StateChanged(PlayerState::Loading { .. }))
    });
    r.start("a");

    // The phone is gone: what follows is for the player here.
    r.report([RemoteEvent::Inactive]);
    phone_plays(&r, "x");
    r.player.send(PlayerCommand::ForgetElsewhere);
    r.wait(|e| *e == PlayerEvent::Elsewhere(None));
    r.player.send(PlayerCommand::Resume);
    r.expect(RemoteCommand::Play(id("a")));
}

#[test]
fn next_goes_on_from_the_track_another_device_got_to() {
    let r = rig();
    r.play(&["a", "b", "c", "d"]);
    r.start("a");
    r.report([RemoteEvent::Inactive]);
    // The phone went on to "c" before playback came back.
    phone_plays(&r, "c");
    r.report([RemoteEvent::Active]);
    std::thread::sleep(Duration::from_millis(1100));
    r.track("c");
    r.report([RemoteEvent::Status(RemoteStatus::Playing)]);
    r.changed_to("c");
    r.player.send(PlayerCommand::Next);
    r.expect(RemoteCommand::Play(id("d")));
}

/// Started from the phone, with nothing in Duckify's own queue.
fn started_from_the_phone(t: &str) -> Rig {
    let r = rig();
    std::thread::sleep(Duration::from_millis(50));
    r.track(t);
    r.report([RemoteEvent::Status(RemoteStatus::Playing)]);
    r.changed_to(t);
    r
}

#[test]
fn next_without_an_own_queue_uses_the_one_of_the_other_app() {
    let r = started_from_the_phone("x");
    r.player.send(PlayerCommand::Next);
    r.expect(RemoteCommand::SkipNext);
    r.track("y");
    r.changed_to("y");
}

#[test]
fn list_started_from_the_other_app_goes_on_after_a_track_ends() {
    let r = started_from_the_phone("x");
    // What the player would play once that list ends.
    r.report([RemoteEvent::Suggestions(vec![id("s")])]);
    for next in ["y", "z"] {
        r.near_end();
        r.track(next);
        r.wait(|e| {
            assert_ne!(*e, PlayerEvent::EndOfQueue);
            matches!(e, PlayerEvent::TrackChanged { track, .. } if *track == id(next))
        });
    }
    r.silent();
}

#[test]
fn players_suggestions_do_not_follow_the_list_of_the_other_app() {
    let r = started_from_the_phone("x");
    r.report([RemoteEvent::Suggestions(vec![id("s")])]);
    r.near_end();
    r.track("s");
    r.expect(RemoteCommand::Pause);
    r.wait(|e| *e == PlayerEvent::EndOfQueue);
}

/// The phone is told to play these, and Duckify shows the first one at once.
fn sent(r: &Rig, tracks: &[&str]) {
    let wanted = ConnectCommand::PlayTracks(tracks.iter().map(|t| id(t)).collect());
    r.wait(|e| *e == PlayerEvent::ControlElsewhere(wanted.clone()));
    elsewhere(r, |o| o.track == id(tracks[0]) && o.playing);
}

fn queue_at(r: &Rig, t: &str) {
    r.wait(|e| matches!(e, PlayerEvent::QueueChanged(q) if q.current == Some(id(t))));
}

#[test]
fn own_queue_plays_on_the_other_device() {
    let r = rig();
    r.play(&["a", "b", "c", "d"]);
    r.start("a");
    r.report([RemoteEvent::Inactive]);
    // The phone has only a track of its own, so its "next" would lead nowhere.
    phone_plays(&r, "x");
    while r.commands.try_recv().is_ok() {}

    r.player.send(PlayerCommand::Next);
    sent(&r, &["b", "c", "d"]);
    // The phone reports the old track once more before the new one.
    let old = RemoteEvent::Track {
        id: id("x"),
        duration: Some(Duration::from_secs(100)),
    };
    r.report([RemoteEvent::Elsewhere(Box::new(old))]);
    std::thread::sleep(Duration::from_millis(600));
    while let Ok(e) = r.events.try_recv() {
        assert!(!matches!(e, PlayerEvent::Elsewhere(Some(o)) if o.track == id("x")));
    }
    phone_plays(&r, "b");

    // Chosen in the queue panel.
    r.player.send(PlayerCommand::SkipTo(in_context(1, "d")));
    sent(&r, &["d"]);
    r.player.send(PlayerCommand::Previous);
    sent(&r, &["c", "d"]);
    // Chosen in a list.
    r.play(&["k", "l"]);
    sent(&r, &["k", "l"]);
    // The play button of a list.
    r.player.send(PlayerCommand::PlayFromStart {
        tracks: vec![QueueItem::new(id("m")), QueueItem::new(id("n"))],
        context: PlayContext::None,
    });
    sent(&r, &["m", "n"]);
    // All of it on the phone.
    r.silent();
}

#[test]
fn queue_follows_the_other_device_and_keeps_it_supplied() {
    let r = rig();
    r.play(&["a", "b", "c"]);
    r.start("a");
    r.player.send(PlayerCommand::Pause);
    r.player
        .send(PlayerCommand::SentElsewhere(vec![id("a"), id("b")]));
    r.report([RemoteEvent::Inactive]);
    phone_plays(&r, "a");
    phone_plays(&r, "b");
    queue_at(&r, "b");
    // "b" was the last one it got: near its end it gets "c".
    phone_near_end(&r);
    fed(&r, "c");
    // It is there already, so "next" only skips to it.
    r.player.send(PlayerCommand::Next);
    r.wait(|e| *e == PlayerEvent::ControlElsewhere(ConnectCommand::Next));
    queue_at(&r, "c");
    r.player.send(PlayerCommand::ForgetElsewhere);
    r.player.send(PlayerCommand::Resume);
    r.expect(RemoteCommand::Play(id("c")));
}

fn phone_near_end(r: &Rig) {
    let end = RemoteEvent::Position(Duration::from_secs(90));
    r.report([RemoteEvent::Elsewhere(Box::new(end))]);
}

/// The phone gets `t` to play next, and nothing else before that.
fn fed(r: &Rig, t: &str) {
    r.wait(|e| {
        let PlayerEvent::ControlElsewhere(c) = e else {
            return false;
        };
        assert_eq!(*c, ConnectCommand::Enqueue(id(t)));
        true
    });
}

/// The phone has our queue, which starts with `tracks`, and plays its first track.
fn queue_on_the_phone(tracks: &[&str], repeat: RepeatMode) -> Rig {
    let r = rig();
    r.player.send(QueueEdit::SetRepeat(repeat));
    r.play(tracks);
    r.start(tracks[0]);
    r.player.send(PlayerCommand::Pause);
    let sent = tracks.iter().map(|t| id(t)).collect();
    r.player.send(PlayerCommand::SentElsewhere(sent));
    r.report([RemoteEvent::Inactive]);
    phone_plays(&r, tracks[0]);
    r
}

#[test]
fn repeated_list_goes_on_on_the_other_device() {
    let r = queue_on_the_phone(&["a", "b"], RepeatMode::All);
    phone_plays(&r, "b");
    for t in ["a", "b", "a"] {
        phone_near_end(&r);
        fed(&r, t);
        phone_plays(&r, t);
        queue_at(&r, t);
    }
}

#[test]
fn track_queued_while_the_other_device_plays_is_played_there() {
    let r = queue_on_the_phone(&["a", "b", "c", "d"], RepeatMode::Off);
    let play_next = |t| {
        r.player
            .send(QueueEdit::PlayNext(vec![QueueItem::new(id(t))]))
    };
    play_next("x");
    phone_near_end(&r);
    fed(&r, "x");
    phone_plays(&r, "x");
    queue_at(&r, "x");
    // It has "b". One that is in the list too comes up twice, as here.
    play_next("d");
    phone_near_end(&r);
    fed(&r, "d");
    phone_plays(&r, "d");
    queue_at(&r, "d");
    phone_near_end(&r);
    phone_plays(&r, "b");
    queue_at(&r, "b");

    // Skipped to the next one on the phone, before it got ours.
    play_next("y");
    phone_plays(&r, "c");
    queue_at(&r, "c");
    phone_near_end(&r);
    fed(&r, "y");
}

#[test]
fn queue_goes_back_with_the_other_device() {
    let r = queue_on_the_phone(&["a", "b", "c"], RepeatMode::Off);
    phone_plays(&r, "b");
    queue_at(&r, "b");
    phone_plays(&r, "a");
    queue_at(&r, "a");
    r.player.send(PlayerCommand::Next);
    sent(&r, &["b", "c"]);
}

#[test]
fn next_with_repeat_one_leaves_the_last_track_in_the_queue() {
    let r = rig();
    r.play(&["a"]);
    r.start("a");
    r.player.send(QueueEdit::SetRepeat(RepeatMode::One));
    r.report([RemoteEvent::Inactive]);
    phone_plays(&r, "a");
    // Nothing of ours follows, so the phone goes on by itself.
    r.player.send(PlayerCommand::Next);
    r.wait(|e| *e == PlayerEvent::ControlElsewhere(ConnectCommand::Next));
    r.player
        .send(QueueEdit::Enqueue(vec![QueueItem::new(id("b"))]));
    queue_at(&r, "a");
}

#[test]
fn volume_of_a_phone_that_already_plays_is_left_alone() {
    let r = rig();
    std::thread::sleep(Duration::from_millis(50));
    while r.commands.try_recv().is_ok() {}
    r.report([RemoteEvent::Inactive, RemoteEvent::Ready]);
    r.silent();
    r.report([RemoteEvent::Active]);
    r.expect(RemoteCommand::SetVolume(1.0));
}

fn seeks_to(r: &Rig, seconds: u64) {
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if let Ok(RemoteCommand::Seek(p)) = r.commands.recv_timeout(Duration::from_millis(50)) {
            assert_eq!(p.as_secs(), seconds);
            return;
        }
    }
    panic!("no seek");
}

#[test]
fn restart_of_the_player_goes_on_at_the_same_position() {
    let r = rig();
    r.play(&["a"]);
    r.start("a");
    r.player.send(PlayerCommand::Seek(Duration::from_secs(50)));
    seeks_to(&r, 50);
    r.report([RemoteEvent::Restarting]);
    r.wait(|e| {
        matches!(e, PlayerEvent::StateChanged(PlayerState::Buffering { pos, .. })
            if pos.as_secs() == 50)
    });
    // The new run is not the active device until it is told to play.
    r.report([RemoteEvent::Inactive, RemoteEvent::Ready]);
    r.start("a");
    seeks_to(&r, 50);
}

#[test]
fn restart_of_a_paused_player_leaves_it_paused() {
    let r = rig();
    r.play(&["a"]);
    r.start("a");
    r.player.send(PlayerCommand::Seek(Duration::from_secs(40)));
    r.player.send(PlayerCommand::Pause);
    r.expect(RemoteCommand::Pause);
    r.report([RemoteEvent::Restarting, RemoteEvent::Ready]);
    // Nothing else: it does not start to play.
    r.expect(RemoteCommand::SetVolume(1.0));
    r.silent();
    r.player.send(PlayerCommand::Resume);
    r.start("a");
    seeks_to(&r, 40);
}

#[test]
fn what_is_chosen_during_a_restart_waits_for_it() {
    let r = rig();
    r.play(&["a", "b"]);
    r.start("a");
    r.report([RemoteEvent::Restarting]);
    r.wait(|e| matches!(e, PlayerEvent::StateChanged(PlayerState::Buffering { .. })));
    r.player.send(PlayerCommand::Next);
    r.wait(|e| matches!(e, PlayerEvent::StateChanged(PlayerState::Loading { track }) if *track == id("b")));
    r.silent();
    r.report([RemoteEvent::Ready]);
    r.start("b");
}

#[test]
fn player_that_does_not_come_back_leaves_the_track_paused() {
    let r = rig();
    r.play(&["a"]);
    r.start("a");
    r.report([
        RemoteEvent::Restarting,
        RemoteEvent::Lost(SourceError::Other("gone".into())),
    ]);
    r.wait(|e| matches!(e, PlayerEvent::TrackFailed { .. }));
    r.wait(|e| matches!(e, PlayerEvent::StateChanged(PlayerState::Paused { .. })));
}

#[test]
fn restart_of_the_player_does_not_concern_another_device() {
    let r = queue_on_the_phone(&["a", "b"], RepeatMode::Off);
    r.player
        .send(QueueEdit::Enqueue(vec![QueueItem::new(id("x"))]));
    r.report([RemoteEvent::Restarting]);
    let gone = |e: &PlayerEvent| matches!(e, PlayerEvent::Elsewhere(None));
    std::thread::sleep(Duration::from_millis(100));
    assert!(!r.events.try_iter().any(|e| gone(&e)));
    // The buttons are for the phone all the time.
    r.player.send(PlayerCommand::Pause);
    r.wait(|e| *e == PlayerEvent::ControlElsewhere(ConnectCommand::Pause));
    r.player.send(PlayerCommand::Resume);
    r.wait(|e| *e == PlayerEvent::ControlElsewhere(ConnectCommand::Play));

    while r.commands.try_recv().is_ok() {}
    r.report([RemoteEvent::Inactive, RemoteEvent::Ready]);
    std::thread::sleep(Duration::from_millis(1100));
    phone_near_end(&r);
    fed(&r, "x");
    r.silent();
}

const FADE: Duration = Duration::from_millis(1200);

fn fell_asleep(r: &Rig) {
    r.wait(|e| *e == PlayerEvent::FellAsleep);
}

#[test]
fn fade_out_turns_the_player_down_and_back_up_after_the_pause() {
    let r = rig();
    r.player.send(PlayerCommand::SetVolume(0.8));
    r.expect(RemoteCommand::SetVolume(0.8));
    r.play(&["a"]);
    r.start("a");
    r.player.send(PlayerCommand::FadeOut(FADE));
    let mut told = Vec::new();
    loop {
        match r.commands.recv_timeout(Duration::from_secs(3)).unwrap() {
            RemoteCommand::SetVolume(v) => {
                // What the player reports back is not a choice of the user.
                r.report([volume(told.last().copied().unwrap_or(0.8))]);
                told.push(v);
            }
            RemoteCommand::Pause => break,
            other => panic!("{other:?}"),
        }
    }
    assert!(told.len() >= 3, "{told:?}");
    assert!(told.windows(2).all(|w| w[1] < w[0]), "{told:?}");
    assert_eq!(told.last(), Some(&0.0));
    fell_asleep(&r);
    let paused = Instant::now();
    r.expect(RemoteCommand::SetVolume(0.8));
    assert!(paused.elapsed() > Duration::from_millis(500));
}

#[test]
fn playing_again_right_after_the_fade_is_heard_at_once() {
    let r = rig();
    r.play(&["a"]);
    r.start("a");
    r.player.send(PlayerCommand::FadeOut(Duration::ZERO));
    r.expect(RemoteCommand::Pause);
    let paused = Instant::now();
    r.player.send(PlayerCommand::Resume);
    r.expect(RemoteCommand::Resume);
    r.expect(RemoteCommand::SetVolume(1.0));
    assert!(paused.elapsed() < Duration::from_millis(500));
}

#[test]
fn captured_audio_fades_in_our_output() {
    let r = rig();
    r.play(&["a"]);
    r.start("a");
    *r.capture.state.lock().unwrap() = CaptureState::Routed;
    std::thread::sleep(Duration::from_millis(100));
    while r.commands.try_recv().is_ok() {}
    r.player.send(PlayerCommand::FadeOut(FADE));
    std::thread::sleep(FADE / 2);
    let volume = r.sink.0.lock().unwrap().volume;
    assert!(volume > 0.0 && volume < 0.6, "{volume}");
    // The player itself stays at the full level.
    r.expect(RemoteCommand::Pause);
    fell_asleep(&r);
    std::thread::sleep(Duration::from_millis(1100));
    assert_eq!(r.sink.0.lock().unwrap().volume, 1.0);
    r.silent();
}

#[test]
fn pause_after_track_does_not_hand_over_the_next_one() {
    let r = rig();
    r.play(&["a", "b"]);
    r.start("a");
    r.player.send(PlayerCommand::PauseAfterTrack);
    r.near_end();
    r.silent();
    // The player goes on to a suggestion of its own.
    r.track("x");
    r.expect(RemoteCommand::Pause);
    r.wait(|e| {
        matches!(e, PlayerEvent::StateChanged(PlayerState::Paused { track, pos })
            if *track == id("b") && pos.is_zero())
    });
    fell_asleep(&r);
    r.player.send(PlayerCommand::Resume);
    r.start("b");
}

#[test]
fn pause_after_track_works_when_the_next_one_was_handed_over_already() {
    let r = rig();
    r.play(&["a", "b"]);
    r.start("a");
    r.near_end();
    r.expect(RemoteCommand::Enqueue(id("b")));
    r.report([RemoteEvent::Enqueued]);
    r.player.send(PlayerCommand::PauseAfterTrack);
    r.silent();
    r.track("b");
    r.expect(RemoteCommand::Pause);
    fell_asleep(&r);
    r.player.send(PlayerCommand::Resume);
    r.start("b");
}

#[test]
fn another_device_is_paused_without_touching_its_volume() {
    let r = rig();
    phone_plays(&r, "x");
    r.player.send(PlayerCommand::FadeOut(FADE));
    r.wait(|e| match e {
        PlayerEvent::ControlElsewhere(c) => {
            assert_eq!(*c, ConnectCommand::Pause);
            true
        }
        _ => false,
    });
    fell_asleep(&r);
}

#[test]
fn another_device_is_paused_at_the_end_of_its_track() {
    let r = rig();
    let at = |s| RemoteEvent::Elsewhere(Box::new(RemoteEvent::Position(Duration::from_secs(s))));
    phone_plays(&r, "x");
    r.player.send(PlayerCommand::PauseAfterTrack);
    // A track chosen on the phone meanwhile is not the end of this one.
    phone_plays(&r, "y");
    std::thread::sleep(Duration::from_millis(100));
    assert!(r.events.try_iter().all(|e| e != PlayerEvent::FellAsleep));
    r.report([at(99)]);
    r.wait(|e| *e == PlayerEvent::ControlElsewhere(ConnectCommand::Pause));
    fell_asleep(&r);
}

#[test]
fn another_device_that_already_went_on_is_paused() {
    let r = rig();
    phone_plays(&r, "x");
    r.player.send(PlayerCommand::PauseAfterTrack);
    r.report([RemoteEvent::Elsewhere(Box::new(RemoteEvent::Position(
        Duration::from_secs(96),
    )))]);
    r.report([RemoteEvent::Elsewhere(Box::new(RemoteEvent::Track {
        id: id("y"),
        duration: Some(Duration::from_secs(100)),
    }))]);
    r.wait(|e| *e == PlayerEvent::ControlElsewhere(ConnectCommand::Pause));
    fell_asleep(&r);
}

#[test]
fn a_moved_track_plays_next_here_and_on_the_other_device() {
    let to = |section, index| QueueSlot { section, index };
    let moved = |index, t| QueueLocation::Context {
        index,
        track_id: id(t),
    };
    let r = rig();
    r.play(&["a", "b", "c", "d"]);
    r.start("a");
    r.player.send(QueueEdit::Move {
        from: moved(1, "c"),
        to: to(QueueSection::Context, 0),
    });
    r.near_end();
    r.expect(RemoteCommand::Enqueue(id("c")));

    let r = queue_on_the_phone(&["a", "b", "c", "d"], RepeatMode::Off);
    r.player.send(QueueEdit::Move {
        from: moved(2, "d"),
        to: to(QueueSection::Manual, 0),
    });
    phone_near_end(&r);
    fed(&r, "d");
}

fn go_on_with(r: &Rig, ids: &[&str]) {
    r.player.send(PlayerCommand::GoOnWith {
        tracks: ids.iter().map(|i| QueueItem::new(id(i))).collect(),
        context: PlayContext::None,
    });
}

#[test]
fn a_new_list_goes_on_from_the_song_that_plays() {
    let r = rig();
    r.play(&["a", "b"]);
    r.start("a");
    go_on_with(&r, &["a", "r1"]);
    r.wait(|e| matches!(e, PlayerEvent::QueueChanged(q) if q.next_in_context == [id("r1")]));
    r.silent();
    r.player.send(PlayerCommand::Pause);
    r.expect(RemoteCommand::Pause);
    go_on_with(&r, &["a", "r2"]);
    r.expect(RemoteCommand::Resume);
    go_on_with(&r, &["x", "r3"]);
    r.start("x");
}

#[test]
fn what_the_phone_plays_goes_on_here_without_the_web_api() {
    let r = queue_on_the_phone(&["a", "b", "c"], RepeatMode::Off);
    phone_plays(&r, "b");
    queue_at(&r, "b");
    while r.commands.try_recv().is_ok() {}
    r.player.send(PlayerCommand::TakeBack);
    r.wait(|e| *e == PlayerEvent::Elsewhere(None));
    // Soloist makes itself the active device before it plays.
    r.expect(RemoteCommand::Play(id("b")));
    r.report([RemoteEvent::Active]);
    r.track("b");
    r.changed_to("b");
    seeks_to(&r, 20);
    r.near_end();
    r.expect(RemoteCommand::Enqueue(id("c")));
}

fn phone_queue(r: &Rig, track: &str, next: &[&str]) {
    r.player.send(PlayerCommand::ReportQueue {
        track: id(track),
        next: next.iter().map(|t| id(t)).collect(),
    });
}

#[test]
fn queue_of_the_phone_becomes_ours() {
    let r = rig();
    r.play(&["a", "b"]);
    r.start("a");
    r.report([RemoteEvent::Inactive]);
    phone_plays(&r, "x");
    // An answer for an earlier track does not count.
    phone_queue(&r, "w", &["q"]);
    phone_queue(&r, "x", &["y", "z"]);
    r.wait(|e| {
        let PlayerEvent::QueueChanged(q) = e else {
            return false;
        };
        assert_ne!(q.current, Some(id("w")));
        q.current == Some(id("x")) && q.next_in_context == [id("y"), id("z")]
    });
    // Its list stays as it is there: "next" only skips.
    r.player.send(PlayerCommand::Next);
    r.wait(|e| *e == PlayerEvent::ControlElsewhere(ConnectCommand::Next));
    phone_plays(&r, "y");
    std::thread::sleep(Duration::from_millis(1100));
    phone_queue(&r, "y", &["z", "v"]);
    r.wait(
        |e| matches!(e, PlayerEvent::QueueChanged(q) if q.next_in_context == [id("z"), id("v")]),
    );
    // Near the end nothing is added that it has anyway, or that it goes on to by itself.
    phone_near_end(&r);
    std::thread::sleep(Duration::from_millis(200));
    while let Ok(e) = r.events.try_recv() {
        assert!(!matches!(e, PlayerEvent::ControlElsewhere(_)), "{e:?}");
    }
    r.player.send(PlayerCommand::SkipTo(in_context(1, "v")));
    sent(&r, &["v"]);
}

#[test]
fn queue_we_gave_to_the_phone_is_not_replaced() {
    let r = queue_on_the_phone(&["a", "b"], RepeatMode::Off);
    elsewhere(&r, |o| o.our_queue);
    phone_queue(&r, "a", &["other"]);
    std::thread::sleep(Duration::from_millis(200));
    while let Ok(e) = r.events.try_recv() {
        assert!(!matches!(e, PlayerEvent::QueueAdopted(_)));
    }
}

#[test]
fn list_that_another_computer_starts_here_replaces_our_queue() {
    let r = rig();
    r.play(&["a", "b"]);
    r.start("a");
    let upcoming =
        |t: &[&str]| r.report([RemoteEvent::Upcoming(t.iter().map(|t| id(t)).collect())]);
    // Our own track: what the player has there is not news.
    upcoming(&["q"]);
    r.track("x");
    r.changed_to("x");
    upcoming(&["y", "z"]);
    r.wait(|e| {
        matches!(e, PlayerEvent::QueueChanged(q)
            if q.current == Some(id("x")) && q.next_in_context == [id("y"), id("z")])
    });
    while r.commands.try_recv().is_ok() {}
    // The player goes on by itself, and "b" does not come in between.
    r.near_end();
    r.silent();
    r.track("y");
    r.changed_to("y");
    upcoming(&["z", "v"]);
    r.wait(
        |e| matches!(e, PlayerEvent::QueueChanged(q) if q.next_in_context == [id("z"), id("v")]),
    );
    r.player.send(PlayerCommand::Next);
    r.expect(RemoteCommand::SkipNext);
    r.track("z");
    queue_at(&r, "z");
    // A song queued by hand here still comes next, and then their list.
    r.player
        .send(QueueEdit::PlayNext(vec![QueueItem::new(id("m"))]));
    r.near_end();
    r.expect(RemoteCommand::Enqueue(id("m")));
    r.report([RemoteEvent::Enqueued]);
    r.track("m");
    r.changed_to("m");
    upcoming(&["v"]);
    r.near_end();
    r.track("v");
    r.changed_to("v");
    // Chosen here: ours again.
    r.play(&["k", "l"]);
    r.start("k");
    r.near_end();
    r.expect(RemoteCommand::Enqueue(id("l")));
}

#[test]
fn list_of_another_computer_is_ours_once_it_is_changed_here() {
    let r = rig();
    std::thread::sleep(Duration::from_millis(50));
    r.track("x");
    r.report([RemoteEvent::Status(RemoteStatus::Playing)]);
    r.changed_to("x");
    r.report([RemoteEvent::Upcoming(vec![id("y"), id("z")])]);
    queue_at(&r, "x");
    r.player.send(QueueEdit::Remove(in_context(0, "y")));
    r.near_end();
    r.expect(RemoteCommand::Enqueue(id("z")));
}
