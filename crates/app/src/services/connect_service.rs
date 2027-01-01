//! Spotify Connect: the account's devices, moving the music to one of them and
//! controlling the one that plays.

use super::support::{failed, wait_until};
use crate::app::DeviceName;
use crate::bus::EventBus;
use crate::store::{Action, SessionStatus};
use duckify_domain::ports::{ConnectCommand, ConnectDevices, DevicePlayback};
use duckify_domain::{CatalogError, ConnectDevice, TrackId};
use duckify_player::{Elsewhere, PlayerCommand, PlayerEvent, PlayerState};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::broadcast::{error::RecvError, Receiver};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

/// Spotify's list shows a change of the active device a moment later.
const DEVICES_SETTLE: Duration = Duration::from_secs(1);
/// Pause after a volume change: dragging the slider gives dozens of them.
const VOLUME_EVERY: Duration = Duration::from_millis(300);

/// How often the Web API is asked what another device plays, when the player here does not
/// say. It counts against the app's limit, so rarely while nothing is known to play.
const LOOK_PLAYING: Duration = Duration::from_secs(5);
const LOOK_PAUSED: Duration = Duration::from_secs(20);
const LOOK_IDLE: Duration = Duration::from_secs(60);
/// The answer follows a command, or the end of a track, this much later.
const LOOK_SETTLE: Duration = Duration::from_millis(1200);
/// A player that is told by Spotify reports another device within this time.
const SILENT_AFTER: Duration = Duration::from_secs(5);
/// How many times the queue of a device is read until it is that of the right track.
const QUEUE_TRIES: u32 = 3;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConnectRequest {
    LoadDevices,
    /// Continue with `tracks`, the first at `position`, on a Connect device (none =
    /// move the account's current playback there).
    PlayOn {
        device: String,
        tracks: Vec<TrackId>,
        position: Duration,
    },
}

/// Finds the player on this computer in the account's list. Soloist does not tell its ID
/// there, only its name, and another computer may have the same one. Which of them is
/// this one then shows in where the music plays.
struct Own {
    name: DeviceName,
    seen: Mutex<Seen>,
}

struct Seen {
    /// Learned while the music played here.
    id: Option<String>,
    /// Whether it plays here (`true`) or on another device; `None` = not certain.
    here: Option<bool>,
    since: Instant,
}

impl Own {
    fn new(name: DeviceName) -> Self {
        Self {
            name,
            seen: Mutex::new(Seen {
                id: None,
                here: None,
                since: Instant::now(),
            }),
        }
    }

    fn on_event(&self, event: &PlayerEvent) {
        let mut seen = self.seen.lock().unwrap_or_else(|p| p.into_inner());
        let here = match event {
            PlayerEvent::Elsewhere(Some(_)) => Some(false),
            PlayerEvent::Elsewhere(None) => seen.here.filter(|here| *here),
            PlayerEvent::StateChanged(PlayerState::Playing { .. }) => Some(true),
            PlayerEvent::StateChanged(_) => seen.here.filter(|here| !*here),
            _ => return,
        };
        if seen.here != here {
            seen.here = here;
            seen.since = Instant::now();
        }
    }

    /// `asked`: when the list was requested. Right after a change it may still be old.
    fn mark(&self, devices: &mut [ConnectDevice], asked: Instant) {
        let mut seen = self.seen.lock().unwrap_or_else(|p| p.into_inner());
        let here = seen.here.filter(|_| seen.since + DEVICES_SETTLE <= asked);
        let name = (self.name)();
        let named = |d: &ConnectDevice| d.name == name;
        let only = |fits: &dyn Fn(&ConnectDevice) -> bool| {
            let mut found = (0..devices.len()).filter(|i| fits(&devices[*i]));
            found.next().filter(|_| found.next().is_none())
        };
        let playing = only(&|d| named(d) && d.active).filter(|_| here == Some(true));
        // The list may still have it under an older name.
        let known = || only(&|d| d.id.is_some() && d.id == seen.id);
        let left = || only(&|d| named(d) && !(d.active && here == Some(false)));
        let own = playing.or_else(known).or_else(left);
        if let Some(i) = playing {
            seen.id = devices[i].id.clone();
        }
        for (i, d) in devices.iter_mut().enumerate() {
            d.own = own == Some(i);
        }
    }
}

/// The account's devices, as the server has them.
struct Devices<C> {
    catalog: Arc<C>,
    bus: EventBus,
    /// The player on this computer, if it is a Connect device.
    own: Option<Arc<Own>>,
}

impl<C> Clone for Devices<C> {
    fn clone(&self) -> Self {
        Self {
            catalog: self.catalog.clone(),
            bus: self.bus.clone(),
            own: self.own.clone(),
        }
    }
}

impl<C: ConnectDevices> Devices<C> {
    /// With Duckify's own one marked and put first.
    async fn read(&self) -> Result<Vec<ConnectDevice>, CatalogError> {
        let asked = Instant::now();
        let mut devices = self.catalog.devices().await?;
        match &self.own {
            Some(own) => own.mark(&mut devices, asked),
            // Not a device for Spotify, but music can still be moved back here.
            None => devices.push(ConnectDevice {
                id: None,
                name: "Duckify".into(),
                kind: "Computer".into(),
                active: false,
                restricted: false,
                volume: None,
                own: true,
            }),
        }
        devices.sort_by_key(|d| !d.own);
        Ok(devices)
    }

    async fn load(&self) {
        self.bus.publish(Action::ConnectLoaded(self.read().await));
    }

    /// The list on screen stays if it cannot be read again.
    async fn refresh(&self) {
        match self.read().await {
            Ok(list) => self.bus.publish(Action::ConnectLoaded(Ok(list))),
            Err(e) => tracing::debug!(error = %e, "devices not refreshed"),
        }
    }

    async fn play_on(&self, device: &str, tracks: &[TrackId], position: Duration) {
        if let Err(e) = self.catalog.play_on(device, tracks, position).await {
            self.bus.publish(failed("notice.action_play_on_device", &e));
        }
        // Refresh which device is active.
        self.load().await;
        tokio::time::sleep(DEVICES_SETTLE).await;
        self.refresh().await;
    }
}

/// Tells the active device what the user wants. Of several volumes or seeks that
/// wait in a row only the last one is sent.
async fn control_device<C: ConnectDevices>(
    mut commands: mpsc::UnboundedReceiver<ConnectCommand>,
    devices: Devices<C>,
) {
    let (catalog, bus) = (&devices.catalog, &devices.bus);
    let mut next = None;
    loop {
        let mut command = match next.take() {
            Some(c) => c,
            None => match commands.recv().await {
                Some(c) => c,
                None => return,
            },
        };
        while let Ok(c) = commands.try_recv() {
            let replaces = matches!(
                (&command, &c),
                (ConnectCommand::SetVolume(_), ConnectCommand::SetVolume(_))
                    | (ConnectCommand::Seek(_), ConnectCommand::Seek(_))
                    | (ConnectCommand::PlayTracks(_), ConnectCommand::PlayTracks(_))
            );
            if !replaces {
                next = Some(c);
                break;
            }
            command = c;
        }
        let mut result = catalog.control(&command).await;
        if command == ConnectCommand::Previous && result == Err(CatalogError::Forbidden) {
            // Nothing to go back to there: from the start, as in Spotify.
            let start = ConnectCommand::Seek(Duration::ZERO);
            result = catalog.control(&start).await;
        }
        let refused = result.is_err();
        if let Err(e) = result {
            tracing::warn!(error = %e, "the other device refused a command");
            if e == CatalogError::NotFound {
                bus.publish(Action::ElsewhereGone);
            }
            bus.publish(failed("notice.action_control_device", &e));
        }
        if matches!(command, ConnectCommand::SetVolume(_)) {
            tokio::time::sleep(VOLUME_EVERY).await;
            if refused && commands.is_empty() {
                // The slider already shows it: back to what the device has.
                devices.refresh().await;
            }
        }
    }
}

type Answer = Result<Option<DevicePlayback>, CatalogError>;

/// Asks the Web API what another device plays. The built-in player needs it all the time
/// nothing plays here; Soloist knows by itself, and if it ever does not, this fills in.
struct Watch {
    /// The player here is told by Spotify what other devices do.
    told: bool,
    /// It should have reported another device by now, and did not.
    silent: bool,
    /// Something is heard here.
    here: bool,
    next: Option<Instant>,
    /// Music was moved to another device and the player may still report it until then.
    moved: Option<Instant>,
    asking: Option<JoinHandle<Answer>>,
}

impl Watch {
    fn soon(&mut self, after: Duration) {
        let at = Instant::now() + after;
        self.next = Some(self.next.map_or(at, |next| next.min(at)));
    }

    /// What was asked before a command does not count after it.
    fn again(&mut self, after: Duration) {
        if let Some(t) = self.asking.take() {
            t.abort();
        }
        self.next = Some(Instant::now() + after);
    }

    fn stop(&mut self) {
        if let Some(t) = self.asking.take() {
            t.abort();
        }
        self.next = None;
        self.moved = None;
        self.silent = false;
    }

    fn wanted(&self) -> bool {
        !self.here && (!self.told || self.silent)
    }

    fn on_event(&mut self, event: &PlayerEvent) {
        match event {
            PlayerEvent::StateChanged(state) => {
                let here = matches!(state, PlayerState::Loading { .. }) || state.is_rendering();
                if here && !self.here {
                    self.stop();
                } else if !here && self.here {
                    self.soon(LOOK_IDLE);
                }
                self.here = here;
            }
            PlayerEvent::Elsewhere(Some(_)) => self.moved = None,
            PlayerEvent::ControlElsewhere(c) if !matches!(c, ConnectCommand::SetVolume(_)) => {
                self.again(LOOK_SETTLE);
            }
            _ => {}
        }
    }
}

/// The answer of a running request; waits forever when there is none.
async fn answer(asking: &mut Option<JoinHandle<Answer>>) -> Answer {
    let Some(task) = asking else {
        return std::future::pending().await;
    };
    let result = task.await;
    *asking = None;
    result.unwrap_or_else(|e| Err(CatalogError::Other(e.to_string())))
}

pub struct ConnectService<C> {
    inbox: mpsc::UnboundedReceiver<ConnectRequest>,
    events: Receiver<Action>,
    devices: Devices<C>,
    logged_in: bool,
    /// Track on another device, as last reported by the player.
    elsewhere: Option<TrackId>,
    /// Quiet refresh of the device list under way.
    refresh: Option<JoinHandle<()>>,
    player: mpsc::UnboundedSender<PlayerCommand>,
    watch: Watch,
    /// The track whose device has a queue of its own, which is read or was already.
    theirs: Option<TrackId>,
    queue: Option<JoinHandle<()>>,
}

impl<C: ConnectDevices + 'static> ConnectService<C> {
    /// `own`: the Connect name of the player on this computer.
    pub fn new(
        inbox: mpsc::UnboundedReceiver<ConnectRequest>,
        catalog: Arc<C>,
        bus: EventBus,
        player: mpsc::UnboundedSender<PlayerCommand>,
        own: Option<DeviceName>,
    ) -> Self {
        let watch = Watch {
            told: own.is_some(),
            silent: false,
            here: false,
            next: None,
            moved: None,
            asking: None,
        };
        let own = own.map(|name| Arc::new(Own::new(name)));
        Self {
            inbox,
            events: bus.subscribe(),
            devices: Devices { catalog, bus, own },
            logged_in: false,
            elsewhere: None,
            refresh: None,
            player,
            watch,
            theirs: None,
            queue: None,
        }
    }

    pub async fn run(mut self) {
        // Commands for the active device, sent one at a time.
        let (control, commands) = mpsc::unbounded_channel();
        tokio::spawn(control_device(commands, self.devices.clone()));
        loop {
            tokio::select! {
                req = self.inbox.recv() => match req {
                    Some(req) => self.handle(req),
                    None => break,
                },
                ev = self.events.recv() => match ev {
                    Ok(Action::Session(SessionStatus::LoggedIn(p))) => {
                        self.logged_in |= !p.id.as_str().is_empty();
                        if self.logged_in {
                            self.watch.soon(Duration::ZERO);
                        }
                    }
                    Ok(Action::SignedOut) => {
                        self.logged_in = false;
                        self.watch.stop();
                    }
                    Ok(Action::Player(e)) => self.on_player(e, &control),
                    Ok(_) | Err(RecvError::Lagged(_)) => {}
                    Err(RecvError::Closed) => break,
                },
                () = wait_until(self.watch.moved.map(Into::into)) => {
                    self.watch.moved = None;
                    if self.watch.told && !self.watch.here {
                        tracing::info!("the player does not report the other device, asking Spotify");
                        self.watch.silent = true;
                        self.watch.again(Duration::ZERO);
                    }
                }
                () = wait_until(self.watch.next.map(Into::into)) => self.look(),
                a = answer(&mut self.watch.asking) => self.seen(a),
            }
        }
    }

    fn look(&mut self) {
        self.watch.next = None;
        if !self.logged_in || !self.watch.wanted() || self.watch.asking.is_some() {
            return;
        }
        let catalog = self.devices.catalog.clone();
        self.watch.asking = Some(tokio::spawn(async move { catalog.playback().await }));
    }

    fn seen(&mut self, answer: Answer) {
        if !self.watch.wanted() {
            return;
        }
        let playback = match answer {
            Ok(p) => p.filter(|p| !self.is_own(p)),
            Err(e) => {
                tracing::debug!(error = %e, "what another device plays is not known");
                self.watch.soon(LOOK_IDLE);
                return;
            }
        };
        self.watch.soon(match &playback {
            Some(p) if p.playing => p
                .duration
                .map(|d| d.saturating_sub(p.position) + LOOK_SETTLE)
                .map_or(LOOK_PLAYING, |end| end.min(LOOK_PLAYING)),
            Some(_) => LOOK_PAUSED,
            None => LOOK_IDLE,
        });
        let state = playback.map(|p| Elsewhere {
            track: p.track,
            duration: p.duration,
            playing: p.playing,
            position: p.position,
            our_queue: false,
        });
        let _ = self.player.send(PlayerCommand::ReportElsewhere(state));
    }

    fn is_own(&self, p: &DevicePlayback) -> bool {
        let Some(own) = &self.devices.own else {
            return false;
        };
        let seen = own.seen.lock().unwrap_or_else(|p| p.into_inner());
        p.device.is_some() && p.device == seen.id
    }

    /// The device that plays `track` has a queue of its own: ours becomes the same. Read
    /// once per track, as Spotify does not tell when it changes.
    fn read_queue(&mut self, track: TrackId) {
        if let Some(t) = self.queue.take() {
            t.abort();
        }
        let (catalog, player) = (self.devices.catalog.clone(), self.player.clone());
        self.queue = Some(tokio::spawn(async move {
            for _ in 0..QUEUE_TRIES {
                // The server is a little behind the device.
                tokio::time::sleep(LOOK_SETTLE).await;
                match catalog.device_queue().await {
                    Ok(Some((current, next))) if current == track => {
                        let _ = player.send(PlayerCommand::ReportQueue { track, next });
                        return;
                    }
                    Ok(_) => {}
                    Err(e) => {
                        tracing::debug!(error = %e, "the queue of the other device is not known");
                        return;
                    }
                }
            }
        }));
    }

    fn on_player(&mut self, event: PlayerEvent, control: &mpsc::UnboundedSender<ConnectCommand>) {
        if let Some(own) = &self.devices.own {
            own.on_event(&event);
        }
        self.watch.on_event(&event);
        match event {
            PlayerEvent::Elsewhere(e) => {
                let theirs = e.as_ref().filter(|e| !e.our_queue).map(|e| e.track.clone());
                if self.theirs != theirs && self.logged_in {
                    self.theirs = theirs.clone();
                    match theirs {
                        Some(track) => self.read_queue(track),
                        None => drop(self.queue.take().map(|t| t.abort())),
                    }
                }
                self.follow_elsewhere(e.map(|e| e.track));
            }
            PlayerEvent::ControlElsewhere(c) => {
                let _ = control.send(c);
            }
            _ => {}
        }
    }

    fn handle(&mut self, req: ConnectRequest) {
        match &req {
            ConnectRequest::LoadDevices => self.watch.soon(Duration::ZERO),
            ConnectRequest::PlayOn { .. } if self.watch.told => {
                self.watch.moved = Some(Instant::now() + SILENT_AFTER);
            }
            ConnectRequest::PlayOn { .. } => self.watch.again(LOOK_SETTLE),
        }
        let devices = self.devices.clone();
        match req {
            ConnectRequest::LoadDevices => {
                devices.bus.publish(Action::ConnectLoading);
                tokio::spawn(async move { devices.load().await });
            }
            ConnectRequest::PlayOn {
                device,
                tracks,
                position,
            } => {
                tokio::spawn(async move { devices.play_on(&device, &tracks, position).await });
            }
        }
    }

    /// Another device started, changed the track or stopped being the active one: which
    /// one it is now. The list on screen stays until the answer.
    fn follow_elsewhere(&mut self, track: Option<TrackId>) {
        if self.elsewhere == track || !self.logged_in {
            return;
        }
        self.elsewhere = track;
        if let Some(t) = self.refresh.take() {
            t.abort();
        }
        let devices = self.devices.clone();
        self.refresh = Some(tokio::spawn(async move {
            tokio::time::sleep(DEVICES_SETTLE).await;
            devices.refresh().await;
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use duckify_player::Elsewhere;

    fn device(id: &str, name: &str, active: bool) -> ConnectDevice {
        ConnectDevice {
            id: Some(id.into()),
            ..duckify_domain::testing::fake_device(name, active, None)
        }
    }

    /// IDs of the devices marked as this computer, in a list asked for `after` from now.
    fn marked(own: &Own, devices: &[ConnectDevice], after: Duration) -> Vec<String> {
        let mut devices = devices.to_vec();
        own.mark(&mut devices, Instant::now() + after);
        let marked = devices.into_iter().filter(|d| d.own);
        marked.filter_map(|d| d.id).collect()
    }

    fn elsewhere() -> PlayerEvent {
        PlayerEvent::Elsewhere(Some(Elsewhere {
            track: "t".into(),
            duration: None,
            playing: true,
            position: Duration::ZERO,
            our_queue: false,
        }))
    }

    fn playing() -> PlayerEvent {
        PlayerEvent::StateChanged(PlayerState::Playing {
            track: "t".into(),
            pos: Duration::ZERO,
        })
    }

    #[test]
    fn own_device_is_found_by_name() {
        let own = Own::new(Arc::new(|| "Duckify - Mac".into()));
        let list = [
            device("pc", "Duckify - PC", true),
            device("mac", "Duckify - Mac", false),
        ];
        assert_eq!(marked(&own, &list, DEVICES_SETTLE), ["mac"]);
        own.on_event(&elsewhere());
        assert_eq!(marked(&own, &list, DEVICES_SETTLE), ["mac"]);
    }

    #[test]
    fn of_two_with_the_same_name_only_this_one_is_own() {
        let own = Own::new(Arc::new(|| "Duckify".into()));
        let list = |a, b| [device("a", "Duckify", a), device("b", "Duckify", b)];
        let settled = DEVICES_SETTLE;
        assert!(marked(&own, &list(false, true), settled).is_empty());

        own.on_event(&elsewhere());
        assert!(marked(&own, &list(false, true), Duration::ZERO).is_empty());
        assert_eq!(marked(&own, &list(false, true), settled), ["a"]);
        let other = [device("b", "Duckify", true)];
        assert!(marked(&own, &other, settled).is_empty());

        // Once it has played here its ID is known.
        own.on_event(&PlayerEvent::Elsewhere(None));
        own.on_event(&playing());
        assert_eq!(marked(&own, &list(true, false), settled), ["a"]);
        own.on_event(&PlayerEvent::StateChanged(PlayerState::Idle));
        assert_eq!(marked(&own, &list(false, false), settled), ["a"]);
        own.on_event(&elsewhere());
        // The list does not show the move yet.
        assert_eq!(marked(&own, &list(true, false), settled), ["a"]);
    }
}
