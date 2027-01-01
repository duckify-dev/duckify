//! Plejer: nit koja vodi red, stanje, mikser i izlaz.
//!
//! ```text
//! PlayerHandle ──Msg──▶ [engine nit] ──render──▶ Mixer ──write──▶ AudioSink
//!                          │   ▲
//!                  LoadReq ▼   │ Msg::Loaded
//!                       [loader nit] ── TrackSource::open (sme da blokira)
//! ```

use crate::command::{PlayerCommand, QueueEdit, QueueItem};
use crate::elsewhere::{Away, Followed, Routed};
use crate::event::PlayerEvent;
use crate::fade_out::FadeOut;
use crate::policy::shuffle::{BalancedShuffle, ShuffleStrategy};
use crate::queue::Queue;
use crate::remote::RemoteEngine;
use crate::smart;
use crate::state::{transition, Effect, Input, PlaybackError, PlayerState};
use duckify_domain::ports::{
    AudioCapture, AudioSink, PcmStream, RemotePlayer, SinkEvent, TrackSource,
};
use duckify_domain::{AudioFormat, AudioQuality, SourceError, TrackId};
use duckify_mixer::smart::Transition;
use duckify_mixer::{FadeContext, FadePolicy, Mixer, MixerConfig, MixerEvent};
use std::collections::VecDeque;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Posle ovoliko uzastopnih neuspešnih otvaranja plejer staje.
pub(crate) const MAX_CONSECUTIVE_FAILURES: usize = 10;
/// Fewer when Spotify refuses the tracks: the ones after them are hardly any different.
const MAX_CONSECUTIVE_REFUSALS: usize = 3;
/// UI thread must not wait indefinitely for a decoder or audio driver during exit.
const SHUTDOWN_WAIT: Duration = Duration::from_millis(250);
/// "Previous" vraća na početak pesme ako je prošlo više od ovoga.
pub(crate) const RESTART_THRESHOLD: Duration = Duration::from_secs(3);
/// Najviše blokova po jednom krugu petlje, da komande ne čekaju.
const MAX_CHUNKS_PER_PUMP: usize = 64;

/// How often the player looks around when nothing plays. Commands do not wait for it.
pub(crate) const IDLE_TICK: Duration = Duration::from_millis(50);

/// How often audio is added while playing: every wake costs power, so as rarely as the
/// buffer allows, with room for several late ones.
pub(crate) fn playing_tick(sink: &impl AudioSink) -> Duration {
    let room = sink.buffered().saturating_add(sink.free_space());
    let buffer = sink.input_format().duration_of(room);
    (buffer / 10).clamp(Duration::from_millis(5), Duration::from_millis(20))
}

#[derive(Clone, Debug)]
pub struct PlayerConfig {
    pub mixer: MixerConfig,
    pub fade: FadePolicy,
    /// Veličina bloka koji se meša odjednom, u frejmovima.
    pub chunk_frames: usize,
    /// Koliko često se šalje `PlayerEvent::Position`.
    pub position_interval: Duration,
    pub shuffle: Arc<dyn ShuffleStrategy>,
}

impl Default for PlayerConfig {
    fn default() -> Self {
        Self {
            mixer: MixerConfig::default(),
            fade: FadePolicy::default(),
            chunk_frames: 1024,
            position_interval: Duration::from_millis(250),
            shuffle: Arc::new(BalancedShuffle),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Purpose {
    Play,
    Preload,
}

pub(crate) enum Msg {
    Command(PlayerCommand),
    Loaded {
        generation: u64,
        purpose: Purpose,
        track: TrackId,
        result: Result<Box<dyn PcmStream>, SourceError>,
        /// Smart crossfade only: how to go over to this track.
        measured: Option<Transition>,
    },
    Shutdown,
}

struct LoadReq {
    generation: u64,
    purpose: Purpose,
    track: TrackId,
    /// Smart crossfade: measure the transition from this track.
    after: Option<TrackId>,
}

/// Jeftin, klonirajući način da se šalju komande plejeru.
#[derive(Clone)]
pub struct PlayerHandle {
    tx: Sender<Msg>,
}

impl PlayerHandle {
    /// Šalje komandu; `false` ako plejer više ne radi.
    pub fn send(&self, cmd: impl Into<PlayerCommand>) -> bool {
        self.tx.send(Msg::Command(cmd.into())).is_ok()
    }
}

/// Vlasnik niti plejera. Kad se ispusti, plejer se gasi.
pub struct Player {
    handle: PlayerHandle,
    engine: Option<JoinHandle<()>>,
    shutdown_done: Receiver<()>,
}

impl Player {
    /// Pokreće plejer. Događaji stižu na vraćeni `Receiver`.
    pub fn spawn<S, O>(
        source: S,
        sink: O,
        config: PlayerConfig,
    ) -> std::io::Result<(Self, Receiver<PlayerEvent>)>
    where
        S: TrackSource + 'static,
        O: AudioSink + 'static,
    {
        let (tx, rx) = mpsc::channel::<Msg>();
        let (ev_tx, ev_rx) = mpsc::channel::<PlayerEvent>();
        let (load_tx, load_rx) = mpsc::channel::<LoadReq>();

        // Measuring reads much more than opening does, so it has its own thread: a
        // track the user picks meanwhile does not wait for it.
        let (measure_tx, measure_rx) = mpsc::channel::<LoadReq>();
        let source: Arc<dyn TrackSource> = Arc::new(source);
        spawn_loader("duckify-loader", source.clone(), load_rx, tx.clone())?;
        spawn_loader("duckify-measure", source, measure_rx, tx.clone())?;

        let (shutdown_tx, shutdown_done) = mpsc::sync_channel(1);
        let engine = std::thread::Builder::new()
            .name("duckify-player".into())
            .spawn(move || {
                Engine::new(sink, config, ev_tx, load_tx, measure_tx).run(rx);
                let _ = shutdown_tx.send(());
            })?;

        Ok((
            Self {
                handle: PlayerHandle { tx },
                engine: Some(engine),
                shutdown_done,
            },
            ev_rx,
        ))
    }

    /// Starts the player over a program that streams by itself. With `capture`, its
    /// audio goes through the equalizer and `sink`.
    pub fn spawn_remote<R, O>(
        remote: R,
        capture: Option<Box<dyn AudioCapture>>,
        sink: O,
        config: PlayerConfig,
    ) -> std::io::Result<(Self, Receiver<PlayerEvent>)>
    where
        R: RemotePlayer + 'static,
        O: AudioSink + 'static,
    {
        let (tx, rx) = mpsc::channel::<Msg>();
        let (ev_tx, ev_rx) = mpsc::channel::<PlayerEvent>();
        let (shutdown_tx, shutdown_done) = mpsc::sync_channel(1);
        let engine = std::thread::Builder::new()
            .name("duckify-player".into())
            .spawn(move || {
                RemoteEngine::new(remote, capture, sink, config, ev_tx).run(rx);
                let _ = shutdown_tx.send(());
            })?;
        Ok((
            Self {
                handle: PlayerHandle { tx },
                engine: Some(engine),
                shutdown_done,
            },
            ev_rx,
        ))
    }

    pub fn handle(&self) -> PlayerHandle {
        self.handle.clone()
    }

    pub fn send(&self, cmd: impl Into<PlayerCommand>) -> bool {
        self.handle.send(cmd)
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        let _ = self.handle.tx.send(Msg::Shutdown);
        if let Some(t) = self.engine.take() {
            // A PcmStream read may be waiting on Spotify's network buffer, and the
            // audio backend may be waiting on a device. Don't block the UI forever.
            if self.shutdown_done.recv_timeout(SHUTDOWN_WAIT).is_ok() {
                let _ = t.join();
            }
        }
    }
}

fn spawn_loader(
    name: &str,
    source: Arc<dyn TrackSource>,
    rx: Receiver<LoadReq>,
    tx: Sender<Msg>,
) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name(name.into())
        .spawn(move || {
            let mut waiting = VecDeque::new();
            while let Some(req) = next_request(&rx, &mut waiting) {
                let _span = tracing::debug_span!("open", track = %req.track).entered();
                let opened = source.open(&req.track).and_then(|stream| match &req.after {
                    Some(previous) => smart::prepare(source.as_ref(), previous, stream),
                    None => Ok((stream, None)),
                });
                let (result, measured) = match opened {
                    Ok((stream, measured)) => (Ok(stream), measured),
                    Err(error) => (Err(error), None),
                };
                let msg = Msg::Loaded {
                    generation: req.generation,
                    purpose: req.purpose,
                    track: req.track,
                    result,
                    measured,
                };
                if tx.send(msg).is_err() {
                    break;
                }
            }
        })?;
    Ok(())
}

/// Sledeći zahtev koji još ima smisla otvoriti; `None` kad plejera više nema.
/// Dok se jedna pesma otvara, korisnik može da preskoči još nekoliko: otvaranje
/// svake redom bi odložilo onu koju je stvarno izabrao.
fn next_request(rx: &Receiver<LoadReq>, waiting: &mut VecDeque<LoadReq>) -> Option<LoadReq> {
    if waiting.is_empty() {
        waiting.push_back(rx.recv().ok()?);
    }
    waiting.extend(rx.try_iter());
    if let Some(last_play) = waiting.iter().rposition(|r| r.purpose == Purpose::Play) {
        waiting.drain(..last_play);
    }
    if let Some(last_preload) = waiting.iter().rposition(|r| r.purpose == Purpose::Preload) {
        let mut i = 0;
        waiting.retain(|r| {
            i += 1;
            r.purpose == Purpose::Play || i > last_preload
        });
    }
    waiting.pop_front()
}

struct Engine<O: AudioSink> {
    sink: O,
    mixer: Mixer,
    queue: Queue,
    state: PlayerState,
    fade: FadePolicy,
    format: AudioFormat,
    events: Sender<PlayerEvent>,
    loader: Sender<LoadReq>,
    /// Preloads for smart crossfade.
    measurer: Sender<LoadReq>,
    play_gen: u64,
    /// Izabrana pesma se još otvara.
    opening: bool,
    preload_gen: u64,
    /// Pesma koja se upravo otvara za traku B.
    preload_pending: Option<QueueItem>,
    /// Mikser je tražio sledeću pesmu za trenutnu.
    preload_wanted: bool,
    failures: usize,
    /// Kvalitet otvorenih tokova (trenutni i preload), čita se kad pesma krene.
    qualities: Vec<(TrackId, Option<String>)>,
    buf: Vec<f32>,
    position_interval: Duration,
    last_position: Instant,
    /// The user's volume, without the fade of the sleep timer.
    volume: f32,
    fade_out: Option<FadeOut>,
    pause_after_track: bool,
    elsewhere: Away,
    /// Where this track starts, once it is open.
    start_from: Option<(TrackId, Duration)>,
}

impl<O: AudioSink> Engine<O> {
    fn new(
        mut sink: O,
        mut config: PlayerConfig,
        events: Sender<PlayerEvent>,
        loader: Sender<LoadReq>,
        measurer: Sender<LoadReq>,
    ) -> Self {
        let initial_volume = config.mixer.initial_volume;
        config.mixer.initial_volume = 1.0;
        sink.set_volume_immediately(initial_volume);
        let format = config.mixer.format;
        let chunk = config.chunk_frames.max(64) * usize::from(format.channels.get());
        Self {
            sink,
            mixer: Mixer::new(config.mixer),
            queue: Queue::new(config.shuffle),
            state: PlayerState::Idle,
            fade: config.fade,
            format,
            elsewhere: Away::new(events.clone()),
            start_from: None,
            events,
            loader,
            measurer,
            play_gen: 0,
            opening: false,
            preload_gen: 0,
            preload_pending: None,
            preload_wanted: false,
            failures: 0,
            qualities: Vec::new(),
            buf: vec![0.0; chunk],
            position_interval: config.position_interval,
            last_position: Instant::now(),
            volume: initial_volume,
            fade_out: None,
            pause_after_track: false,
        }
    }

    fn run(mut self, rx: Receiver<Msg>) {
        let playing = playing_tick(&self.sink);
        loop {
            let timeout = if self.state.is_rendering() {
                playing
            } else {
                IDLE_TICK
            };
            match rx.recv_timeout(timeout) {
                Ok(Msg::Shutdown) | Err(RecvTimeoutError::Disconnected) => break,
                Ok(msg) => self.handle(msg),
                Err(RecvTimeoutError::Timeout) => {}
            }
            loop {
                match rx.try_recv() {
                    Ok(Msg::Shutdown) => return self.shutdown(),
                    Ok(msg) => self.handle(msg),
                    Err(_) => break,
                }
            }
            if self.state.is_rendering() {
                self.pump();
            }
            self.follow_sleep_timer();
            if !self.pause_after_track {
                self.elsewhere.feed(&self.queue);
            }
            self.sink_events();
            self.report_position();
        }
        self.shutdown();
    }

    fn shutdown(&mut self) {
        self.mixer.stop();
        self.sink.clear();
    }

    fn emit(&self, e: PlayerEvent) {
        let _ = self.events.send(e);
    }

    fn emit_queue(&self) {
        self.emit(PlayerEvent::QueueChanged(self.queue.snapshot()));
    }

    // --- poruke ---

    fn handle(&mut self, msg: Msg) {
        match msg {
            Msg::Command(cmd) => {
                let _span = tracing::debug_span!("command", ?cmd).entered();
                self.command(cmd);
            }
            Msg::Loaded {
                generation,
                purpose: Purpose::Play,
                track,
                result,
                ..
            } => {
                if generation == self.play_gen {
                    self.opening = false;
                    self.loaded_for_play(track, result);
                }
            }
            Msg::Loaded {
                generation,
                purpose: Purpose::Preload,
                track,
                result,
                measured,
            } => {
                if generation == self.preload_gen {
                    self.loaded_for_preload(track, result, measured);
                }
            }
            Msg::Shutdown => {}
        }
    }

    fn command(&mut self, cmd: PlayerCommand) {
        match self.elsewhere.command(&cmd, &mut self.queue) {
            Routed::Here => {}
            Routed::There => return,
            Routed::Plays(track) => {
                self.wait_with(track, Duration::ZERO);
                self.emit_queue();
                return;
            }
        }
        match cmd {
            PlayerCommand::PlayTracks {
                tracks,
                start,
                context,
            } => {
                let first = self.queue.set_context(tracks, start, context).cloned();
                self.start_with(first);
            }
            PlayerCommand::GoOnWith { tracks, context } => {
                if self.state.track().is_some() && self.queue.go_on_with(&tracks, &context) {
                    self.resume();
                    self.queue_changed();
                } else {
                    self.command(PlayerCommand::PlayTracks {
                        tracks,
                        start: 0,
                        context,
                    });
                }
            }
            PlayerCommand::ForgetElsewhere => self.elsewhere.forget(&self.queue),
            PlayerCommand::SentElsewhere(tracks) => self.elsewhere.sent(tracks),
            PlayerCommand::ReportElsewhere(state) => {
                // What plays here does not stop because of another device.
                if !self.sounds() {
                    let followed = self.elsewhere.on_report(state, &mut self.queue);
                    self.followed(followed);
                }
            }
            PlayerCommand::ReportQueue { track, next } => {
                if self.elsewhere.adopt(track.clone(), next, &mut self.queue) {
                    self.wait_with(track, Duration::ZERO);
                    self.emit_queue();
                }
            }
            PlayerCommand::TakeBack => self.take_back(),
            PlayerCommand::Load {
                tracks,
                start,
                context,
                position,
            } => {
                if let Some(item) = self.queue.set_context(tracks, start, context).cloned() {
                    self.wait_with(item.id, position);
                }
                if let Some(track) = self.elsewhere.follow(false, &mut self.queue) {
                    self.wait_with(track, Duration::ZERO);
                }
                self.emit_queue();
            }
            PlayerCommand::Pause => self.dispatch(Input::Pause),
            PlayerCommand::Resume => self.resume(),
            PlayerCommand::TogglePause => match self.state {
                PlayerState::Paused { .. } => self.resume(),
                _ => self.dispatch(Input::Pause),
            },
            PlayerCommand::Stop => self.dispatch(Input::Stop),
            PlayerCommand::Next => {
                self.failures = 0;
                match self.queue.advance(true).cloned() {
                    Some(item) => self.jump_to(item.id),
                    None => {
                        self.dispatch(Input::Stop);
                        self.emit(PlayerEvent::EndOfQueue);
                    }
                }
                self.emit_queue();
            }
            PlayerCommand::Previous => {
                let pos = self.state.position().unwrap_or_default();
                if pos > RESTART_THRESHOLD {
                    self.dispatch(Input::Seek(Duration::ZERO));
                } else if let Some(item) = self.queue.previous().cloned() {
                    self.jump_to(item.id);
                    self.emit_queue();
                } else {
                    self.dispatch(Input::Seek(Duration::ZERO));
                }
            }
            PlayerCommand::Seek(pos) => self.dispatch(Input::Seek(pos)),
            PlayerCommand::SkipTo(target) => {
                let item = self.queue.skip_to(&target).cloned();
                self.go_to(item);
            }
            PlayerCommand::BackTo { back, track_id } => {
                let item = self.queue.back_to(back, &track_id).cloned();
                self.go_to(item);
            }
            PlayerCommand::SetVolume(v) => {
                self.volume = v.clamp(0.0, 1.0);
                self.apply_volume();
                self.emit(PlayerEvent::VolumeChanged(self.volume));
            }
            PlayerCommand::PlayFromStart { tracks, context } => {
                let first = self.queue.set_context_from_start(tracks, context).cloned();
                self.start_with(first);
            }
            // The songs stay in the order they have there.
            PlayerCommand::Queue(QueueEdit::MixIn(_)) if self.elsewhere.has_theirs() => {}
            PlayerCommand::Queue(edit) => {
                let applied = self.queue.apply(edit);
                if let Some(event) = applied.event {
                    self.emit(event);
                }
                if applied.changed {
                    self.queue_changed();
                }
            }
            PlayerCommand::FadeOut(length) => self.fade_out = Some(FadeOut::new(length)),
            PlayerCommand::PauseAfterTrack => {
                self.pause_after_track = true;
                self.queue_changed();
            }
            PlayerCommand::StayAwake => {
                if self.fade_out.take().is_some() {
                    self.apply_volume();
                }
                if std::mem::take(&mut self.pause_after_track) {
                    self.queue_changed();
                }
            }
        }
    }

    /// A new context plays from `first`; without one there is nothing to play.
    fn start_with(&mut self, first: Option<QueueItem>) {
        self.failures = 0;
        match first {
            Some(item) => self.jump_to(item.id),
            None => self.dispatch(Input::Stop),
        }
        self.emit_queue();
    }

    /// The user picked a song in the queue; `None` = it is no longer there.
    fn go_to(&mut self, item: Option<QueueItem>) {
        let Some(item) = item else {
            tracing::warn!("the picked song is not in the queue");
            return;
        };
        self.failures = 0;
        self.jump_to(item.id);
        self.emit_queue();
    }

    // --- another device ---

    /// Something is heard here, or is about to be.
    fn sounds(&self) -> bool {
        self.state.is_rendering() || matches!(self.state, PlayerState::Loading { .. })
    }

    /// Nothing is open here; `track` is what resuming here would start.
    fn wait_with(&mut self, track: TrackId, pos: Duration) {
        self.reset_preload();
        self.play_gen += 1;
        self.opening = false;
        self.mixer.stop();
        self.sink.clear();
        let changed = !matches!(&self.state, PlayerState::Paused { track: t, .. } if *t == track);
        self.state = PlayerState::Paused { track, pos };
        if changed {
            self.emit(PlayerEvent::StateChanged(self.state.clone()));
        }
    }

    fn followed(&mut self, followed: Followed) {
        if let Some(track) = followed.track {
            self.wait_with(track, Duration::ZERO);
            self.emit_queue();
        }
        if self.pause_after_track && followed.went_on {
            self.sleep_elsewhere();
        }
    }

    /// This player is not a device of the account, so the other one does not stop by
    /// itself when music starts here.
    fn take_back(&mut self) {
        if self.elsewhere.state().is_some_and(|e| e.playing) {
            self.command(PlayerCommand::Pause);
        }
        match self.elsewhere.take_back(&self.queue) {
            Some((track, position)) => self.jump_to_position(track, position),
            None => self.resume(),
        }
    }

    fn jump_to_position(&mut self, track: TrackId, position: Duration) {
        self.start_from = (!position.is_zero()).then(|| (track.clone(), position));
        self.jump_to(track);
    }

    fn sleep_elsewhere(&mut self) {
        self.pause_after_track = false;
        self.command(PlayerCommand::Pause);
        self.emit(PlayerEvent::FellAsleep);
    }

    // --- sleep timer ---

    fn apply_volume(&mut self) {
        let gain = self.fade_out.as_ref().map_or(1.0, FadeOut::gain);
        let v = self.volume * gain;
        if self.state.is_rendering() {
            self.sink.set_volume(v);
        } else {
            self.sink.set_volume_immediately(v);
        }
    }

    fn follow_sleep_timer(&mut self) {
        if self.pause_after_track && self.elsewhere.ends_now() {
            self.sleep_elsewhere();
        }
        let Some(fade_out) = &self.fade_out else {
            return;
        };
        if fade_out.done() {
            match self.elsewhere.state() {
                Some(other) if !other.playing => {}
                _ => self.command(PlayerCommand::Pause),
            }
            // Only once it is paused, so nothing is heard at the full volume.
            self.fade_out = None;
            self.emit(PlayerEvent::FellAsleep);
        }
        self.apply_volume();
    }

    /// The track ended and the sleep timer waited for that: the next one is ready, but
    /// does not play. Without a next one, the same track can be played again.
    fn sleep_after_track(&mut self) {
        self.pause_after_track = false;
        let next = if self.queue.peek_next().is_some() {
            self.queue.advance(false).map(|i| i.id.clone())
        } else {
            self.state.track().cloned()
        };
        self.reset_preload();
        // The output is not paused: the last milliseconds are still to be heard.
        self.mixer.stop();
        if let Some(track) = next {
            let position = Duration::ZERO;
            self.state = PlayerState::Paused {
                track: track.clone(),
                pos: position,
            };
            self.emit(PlayerEvent::StateChanged(self.state.clone()));
            self.emit(PlayerEvent::Position { track, position });
        }
        self.emit_queue();
        self.emit(PlayerEvent::FellAsleep);
    }

    /// What plays by itself after the current track.
    fn upcoming(&self) -> Option<&QueueItem> {
        self.queue.peek_next().filter(|_| !self.pause_after_track)
    }

    /// Pauzirana pesma možda još nije otvorena, ili otvaranje nije uspelo dok je
    /// bila pauzirana; bez toka bi "nastavi" bilo večita tišina.
    fn resume(&mut self) {
        match &self.state {
            PlayerState::Paused { .. } if self.opening => self.dispatch(Input::ResumeLoading),
            PlayerState::Paused { track, pos } if self.mixer.current().is_none() => {
                self.jump_to_position(track.clone(), *pos);
            }
            _ => self.dispatch(Input::Resume),
        }
    }

    /// Korisnik je izabrao drugu pesmu: staro se odmah prekida.
    fn jump_to(&mut self, track: TrackId) {
        self.reset_preload();
        self.mixer.stop();
        self.sink.clear();
        self.dispatch(Input::Load(track));
    }

    /// Red se promenio: preload mora da prati novu sledeću pesmu.
    fn queue_changed(&mut self) {
        let next = self.upcoming().map(|i| i.id.clone());
        let preloaded = self.mixer.preloaded().cloned();
        let pending = self.preload_pending.as_ref().map(|i| i.id.clone());
        if preloaded.is_some() && preloaded != next {
            self.mixer.cancel_preload();
        }
        if pending.is_some() && pending != next {
            self.preload_pending = None;
            self.preload_gen += 1;
        }
        if self.preload_wanted {
            self.request_preload();
        }
        self.emit_queue();
    }

    fn reset_preload(&mut self) {
        self.preload_wanted = false;
        self.preload_pending = None;
        self.preload_gen += 1;
    }

    fn request_preload(&mut self) {
        let Some(next) = self.upcoming().cloned() else {
            return;
        };
        if self.mixer.preloaded() == Some(&next.id)
            || self.preload_pending.as_ref().map(|i| &i.id) == Some(&next.id)
        {
            return;
        }
        self.preload_gen += 1;
        let after = self
            .mixer
            .current()
            .filter(|_| self.fade.wants_measurement(self.no_overlap(&next)))
            .cloned();
        let loader = if after.is_some() {
            &self.measurer
        } else {
            &self.loader
        };
        let _ = loader.send(LoadReq {
            generation: self.preload_gen,
            purpose: Purpose::Preload,
            track: next.id.clone(),
            after,
        });
        self.preload_pending = Some(next);
    }

    /// Whether `next` starts only when the current track ends: it is from the same
    /// album, or one of them is an episode and would be talked over.
    fn no_overlap(&self, next: &QueueItem) -> bool {
        let Some(current) = self.queue.current() else {
            return next.id.is_episode();
        };
        let same_album = current.album.is_some() && current.album == next.album;
        same_album || current.id.is_episode() || next.id.is_episode()
    }

    fn loaded_for_play(&mut self, track: TrackId, result: Result<Box<dyn PcmStream>, SourceError>) {
        let opened = result.map_err(PlaybackError::from).and_then(|stream| {
            let duration = stream.duration();
            self.qualities.clear();
            self.qualities.push((track.clone(), stream.quality()));
            self.mixer
                .play_now(track.clone(), stream)
                .map(|()| duration)
                .map_err(|e| PlaybackError::Other(e.to_string()))
        });
        let from = self.start_from.take().filter(|(t, _)| *t == track);
        match opened {
            Ok(duration) => {
                self.failures = 0;
                self.preload_wanted = false;
                self.dispatch(Input::Opened(track.clone()));
                let quality = self.take_quality(&track);
                self.emit(PlayerEvent::TrackChanged {
                    track,
                    duration,
                    quality,
                });
                if let Some((_, position)) = from {
                    self.dispatch(Input::Seek(position));
                }
            }
            Err(error) => {
                tracing::warn!(%track, %error, "failed to open track");
                self.failures += 1;
                self.emit(PlayerEvent::TrackFailed {
                    track: track.clone(),
                    error: error.clone(),
                });
                let refused = match &error {
                    PlaybackError::Source(SourceError::AccountRefused) => true,
                    PlaybackError::Source(SourceError::AccessDenied(_)) => {
                        self.failures >= MAX_CONSECUTIVE_REFUSALS
                    }
                    _ => false,
                };
                if refused {
                    tracing::error!(%track, "playback is refused; stopping instead of skipping tracks");
                    self.dispatch(Input::FatalOpenFailed(track, error));
                    return;
                }
                if self.failures >= MAX_CONSECUTIVE_FAILURES {
                    self.dispatch(Input::Stop);
                    return;
                }
                self.dispatch(Input::OpenFailed(track, error));
            }
        }
    }

    /// Kvalitet pesme koja upravo kreće; ostali zapisi (stari) se brišu.
    fn take_quality(&mut self, track: &TrackId) -> Option<AudioQuality> {
        let q = self
            .qualities
            .iter()
            .find(|(t, _)| t == track)
            .and_then(|(_, q)| q.clone().map(AudioQuality::Format));
        self.qualities.retain(|(t, _)| t == track);
        q
    }

    fn loaded_for_preload(
        &mut self,
        track: TrackId,
        result: Result<Box<dyn PcmStream>, SourceError>,
        measured: Option<Transition>,
    ) {
        let Some(item) = self.preload_pending.take().filter(|i| i.id == track) else {
            return;
        };
        match result {
            Ok(stream) => {
                self.qualities.retain(|(t, _)| *t != track);
                self.qualities.push((track.clone(), stream.quality()));
                let same_album = self.no_overlap(&item);
                let shorter = [self.mixer.duration(), stream.duration()]
                    .into_iter()
                    .flatten()
                    .min();
                let plan = self.fade.decide(FadeContext {
                    same_album,
                    shorter,
                    measured,
                });
                if let Err(e) = self.mixer.preload(track.clone(), stream, plan) {
                    tracing::warn!(%track, error = %e, "preload rejected");
                }
            }
            // Pokušaće ponovo kao obično otvaranje kad trenutna pesma završi.
            Err(e) => tracing::warn!(%track, error = %e, "preload failed"),
        }
    }

    // --- mašina stanja ---

    fn dispatch(&mut self, input: Input) {
        let old = std::mem::replace(&mut self.state, PlayerState::Idle);
        let (new, effects) = transition(old.clone(), input);
        let changed = std::mem::discriminant(&old) != std::mem::discriminant(&new)
            || old.track() != new.track();
        self.state = new;
        if changed {
            self.emit(PlayerEvent::StateChanged(self.state.clone()));
        }
        for e in effects {
            self.apply(e);
        }
    }

    fn apply(&mut self, effect: Effect) {
        match effect {
            Effect::Open(track) => {
                self.play_gen += 1;
                self.opening = true;
                let _ = self.loader.send(LoadReq {
                    generation: self.play_gen,
                    purpose: Purpose::Play,
                    track,
                    after: None,
                });
            }
            Effect::PauseOutput => self.sink.set_paused(true),
            Effect::ResumeOutput => self.sink.set_paused(false),
            Effect::StopOutput => {
                self.reset_preload();
                self.play_gen += 1;
                self.opening = false;
                self.mixer.stop();
                self.sink.clear();
            }
            Effect::SeekOutput(pos) => match self.mixer.seek(pos) {
                Ok(()) => {
                    self.reset_preload();
                    self.sink.clear();
                    // Odmah javi novu poziciju: dok je pauzirano nema periodičnih
                    // izveštaja, pa bi traka stajala do nastavka.
                    if let Some(track) = self.mixer.current().cloned() {
                        self.last_position = Instant::now();
                        self.emit(PlayerEvent::Position {
                            track,
                            position: pos,
                        });
                    }
                }
                Err(e) => tracing::warn!(error = %e, "seek failed"),
            },
            Effect::Advance => self.advance_naturally(),
        }
    }

    /// Prirodni kraj (ili greška): sledeća iz reda, bez prekidanja onoga što je u baferu.
    fn advance_naturally(&mut self) {
        match self.queue.advance(false).cloned() {
            Some(item) => {
                self.reset_preload();
                self.dispatch(Input::Load(item.id));
            }
            None => {
                // Ne brišemo izlaz: poslednje milisekunde pesme treba da se čuju.
                self.reset_preload();
                self.mixer.stop();
                self.state = PlayerState::Idle;
                self.emit(PlayerEvent::StateChanged(PlayerState::Idle));
                self.emit(PlayerEvent::EndOfQueue);
            }
        }
        self.emit_queue();
    }

    // --- zvuk ---

    fn pump(&mut self) {
        for _ in 0..MAX_CHUNKS_PER_PUMP {
            if !self.state.is_rendering() || self.sink.free_space() < self.buf.len() {
                break;
            }
            let mut info = self.mixer.render(&mut self.buf);
            if let Some((track, error)) = info.source_error.take() {
                if self.mixer.current() == Some(&track) {
                    let playback_error = PlaybackError::Source(error);
                    tracing::warn!(%track, error = %playback_error, "stream decoding failed");
                    self.emit(PlayerEvent::TrackFailed {
                        track,
                        error: playback_error.clone(),
                    });
                    self.dispatch(Input::StreamFailed(playback_error));
                    break;
                }
                // Pesma koja se upravo stišava ne sme da zaustavi novu.
                tracing::warn!(%track, %error, "fading track failed to decode");
            }
            let written = self.sink.write(&self.buf[..info.written]);
            if written < info.written {
                tracing::warn!(
                    lost = info.written - written,
                    "output accepted fewer samples than reported"
                );
            }
            let mut drained = false;
            for event in info.events().cloned().collect::<Vec<_>>() {
                drained |= event == MixerEvent::Drained;
                self.mixer_event(event);
            }
            if drained {
                break;
            }
        }
    }

    fn mixer_event(&mut self, event: MixerEvent) {
        match event {
            MixerEvent::PreloadWanted { .. } => {
                self.preload_wanted = true;
                self.request_preload();
            }
            MixerEvent::TrackStarted(track) => {
                let advanced = self.queue.advance(false).map(|i| i.id.clone());
                if advanced.as_ref() != Some(&track) {
                    tracing::warn!(%track, ?advanced, "queue and mixer disagree");
                }
                self.preload_wanted = false;
                self.preload_pending = None;
                self.failures = 0;
                self.dispatch(Input::Switched(track.clone()));
                let quality = self.take_quality(&track);
                self.emit(PlayerEvent::TrackChanged {
                    track,
                    duration: self.mixer.duration(),
                    quality,
                });
                self.emit_queue();
            }
            MixerEvent::TrackFinished(_) => {}
            MixerEvent::Drained if self.pause_after_track => self.sleep_after_track(),
            MixerEvent::Drained => self.dispatch(Input::Drained),
        }
    }

    fn sink_events(&mut self) {
        for e in self.sink.drain_events() {
            match e {
                SinkEvent::Underrun => {
                    self.dispatch(Input::Underrun);
                    self.emit(PlayerEvent::Underrun);
                }
                SinkEvent::DeviceChanged { name } => self.emit(PlayerEvent::DeviceChanged { name }),
                SinkEvent::Error(error) => tracing::warn!(%error, "output error"),
            }
        }
    }

    fn report_position(&mut self) {
        self.elsewhere
            .report_position(self.position_interval, &self.queue);
        if !self.state.is_rendering() || self.last_position.elapsed() < self.position_interval {
            return;
        }
        self.last_position = Instant::now();
        let (Some(track), Some(mixed)) = (self.mixer.current().cloned(), self.mixer.position())
        else {
            return;
        };
        let position = mixed.saturating_sub(self.format.duration_of(self.sink.buffered()));
        self.dispatch(Input::Progress(position));
        self.emit(PlayerEvent::Position { track, position });
    }
}
