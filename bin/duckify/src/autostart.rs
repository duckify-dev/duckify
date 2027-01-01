//! Starting with the system: from Settings to the entry in the system.

use crate::wiring::Args;
use duckify_app::AppHandle;
use duckify_autostart::{Autostart, State};
use duckify_views::{AutostartHook, AutostartState, BACKGROUND_ARG};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The entry can also be changed outside Duckify. Asking the system is too slow for
/// every frame.
const FRESH: Duration = Duration::from_secs(2);

struct Hook {
    entry: Autostart,
    app: AppHandle,
    seen: Mutex<Option<(State, Instant)>>,
}

/// `None` in the demo, and where Duckify cannot be started with the system.
pub fn hook(args: &Args, app: AppHandle) -> Option<Arc<dyn AutostartHook>> {
    let entry =
        Autostart::new(BACKGROUND_ARG, duckify_update::appimage()).filter(|_| !args.demo)?;
    entry.repair();
    Some(Arc::new(Hook {
        entry,
        app,
        seen: Mutex::default(),
    }))
}

impl Hook {
    fn read(&self) -> State {
        let state = self.entry.state();
        *self.seen.lock().unwrap_or_else(|p| p.into_inner()) = Some((state, Instant::now()));
        state
    }
}

impl AutostartHook for Hook {
    fn state(&self) -> AutostartState {
        let seen = *self.seen.lock().unwrap_or_else(|p| p.into_inner());
        let state = match seen {
            Some((state, at)) if at.elapsed() < FRESH => state,
            _ => self.read(),
        };
        match state {
            State::Off => AutostartState::Off,
            State::On => AutostartState::On,
            State::Blocked => AutostartState::Blocked,
        }
    }

    fn set(&self, on: bool) {
        if let Err(e) = self.entry.set(on) {
            tracing::warn!(error = %e, "start with the system not changed");
            self.app
                .notice(duckify_i18n::tf("autostart.not_changed", &[("error", &e)]));
        }
        self.interface_started();
    }

    fn interface_started(&self) {
        self.entry.allow_relaunch(self.read() != State::On);
    }
}
