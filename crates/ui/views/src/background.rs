//! Duckify with no window open: started that way, or left to play in the background.
//!
//! Memory is freed then. What the last window showed stays, so that it opens again as it
//! was.

use crate::last_page::LastPage;
use duckify_app::{AppHandle, SessionStatus};
use duckify_components::release_cover_images;
use duckify_domain::AuthError;
use gpui::{App, Global};
use std::sync::Arc;
use std::time::Duration;

/// A window opened again this soon finds everything still loaded.
const GRACE: Duration = Duration::from_secs(5);

/// The app lets go of its data on other threads, a little later than it is told to.
const LET_GO: Duration = Duration::from_secs(2);

/// Pauses between sign-ins that fail without a network; the last one repeats.
const SIGN_IN_AGAIN: [Duration; 5] = [
    Duration::from_secs(5),
    Duration::from_secs(10),
    Duration::from_secs(30),
    Duration::from_secs(60),
    Duration::from_secs(300),
];

/// Duckify was started in the background and no main window has been opened yet.
struct Quiet(Arc<dyn Fn() + Send + Sync>);

impl Global for Quiet {}

/// When the computer starts, the network often comes after Duckify, and there is no
/// window with a "try again" button. So the sign-in is repeated until it works.
pub(crate) fn start(app: AppHandle, allow_browser: Arc<dyn Fn() + Send + Sync>, cx: &mut App) {
    cx.set_global(Quiet(allow_browser));
    cx.spawn(async move |cx| {
        let last = SIGN_IN_AGAIN[SIGN_IN_AGAIN.len() - 1];
        for pause in SIGN_IN_AGAIN.into_iter().chain(std::iter::repeat(last)) {
            cx.background_executor().timer(pause).await;
            if !cx.update(|cx| cx.has_global::<Quiet>()) {
                return;
            }
            match app.state().session {
                SessionStatus::LoggingIn(_) => {}
                SessionStatus::Failed(AuthError::Network(_)) => app.login(),
                _ => return,
            }
        }
    })
    .detach();
}

/// The user opens the main window: from here on it is as if Duckify was started now.
pub(crate) fn end(app: &AppHandle, cx: &mut App) {
    if !cx.has_global::<Quiet>() {
        return;
    }
    cx.remove_global::<Quiet>().0();
    if matches!(
        app.state().session,
        SessionStatus::LoggedOut | SessionStatus::Failed(_)
    ) {
        app.login();
    }
}

/// Watches for the last window to close. The mini player counts as a window.
pub(crate) fn install(app: AppHandle, cx: &mut App) {
    cx.on_window_closed(move |cx, _| {
        if !cx.windows().is_empty() {
            return;
        }
        let app = app.clone();
        cx.spawn(async move |cx| {
            cx.background_executor().timer(GRACE).await;
            let give_back = cx.update(|cx| {
                if !cx.windows().is_empty() {
                    return None;
                }
                release_cover_images(cx);
                app.free_memory(cx.try_global::<LastPage>().and_then(LastPage::kept));
                tracing::debug!("memory freed in the background");
                crate::hook(cx, |h| h.give_back_memory)
            });
            if let Some(give_back) = give_back {
                let background = cx.background_executor().clone();
                background.timer(LET_GO).await;
                background.spawn(async move { give_back() }).await;
            }
        })
        .detach();
    })
    .detach();
}
