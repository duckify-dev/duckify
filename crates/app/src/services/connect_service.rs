//! Spotify Connect: the account's devices, moving the music to one of them and
//! controlling the one that plays.

use super::support::failed;
use crate::bus::EventBus;
use crate::store::{Action, SessionStatus};
use duckify_domain::ports::{ConnectCommand, ConnectDevices};
use duckify_domain::{CatalogError, ConnectDevice, TrackId};
use duckify_player::PlayerEvent;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::broadcast::{error::RecvError, Receiver};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

/// Spotify's list shows a change of the active device a moment later.
const DEVICES_SETTLE: Duration = Duration::from_secs(1);
/// Pause after a volume change: dragging the slider gives dozens of them.
const VOLUME_EVERY: Duration = Duration::from_millis(300);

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

/// The account's devices, as the server has them.
struct Devices<C> {
    catalog: Arc<C>,
    bus: EventBus,
    /// Connect name of the player on this computer.
    own: Option<String>,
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
        let mut devices = self.catalog.devices().await?;
        for d in &mut devices {
            d.own = self.own.as_ref() == Some(&d.name);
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

pub struct ConnectService<C> {
    inbox: mpsc::UnboundedReceiver<ConnectRequest>,
    events: Receiver<Action>,
    devices: Devices<C>,
    logged_in: bool,
    /// Track on another device, as last reported by the player.
    elsewhere: Option<TrackId>,
    /// Quiet refresh of the device list under way.
    refresh: Option<JoinHandle<()>>,
}

impl<C: ConnectDevices + 'static> ConnectService<C> {
    /// `own`: the Connect name of the player on this computer.
    pub fn new(
        inbox: mpsc::UnboundedReceiver<ConnectRequest>,
        catalog: Arc<C>,
        bus: EventBus,
        own: Option<String>,
    ) -> Self {
        Self {
            inbox,
            events: bus.subscribe(),
            devices: Devices { catalog, bus, own },
            logged_in: false,
            elsewhere: None,
            refresh: None,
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
                    }
                    Ok(Action::SignedOut) => self.logged_in = false,
                    Ok(Action::Player(PlayerEvent::Elsewhere(e))) => {
                        self.follow_elsewhere(e.map(|e| e.track));
                    }
                    Ok(Action::Player(PlayerEvent::ControlElsewhere(c))) => {
                        let _ = control.send(c);
                    }
                    Ok(_) | Err(RecvError::Lagged(_)) => {}
                    Err(RecvError::Closed) => break,
                },
            }
        }
    }

    fn handle(&self, req: ConnectRequest) {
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
