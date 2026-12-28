//! The dialogs over the window: login, setup of Soloist, choice of the player, updates.

use super::*;

impl ShellVm {
    pub(super) fn session_changed(&mut self, s: &SessionStatus, cx: &mut Context<Self>) {
        self.auth_dialog = AuthDialog::for_status(s);
        self.link_copied = false;
        match s {
            SessionStatus::LoggingIn(Some(_)) => self.from_browser = true,
            // Between the browser and the end of the login.
            SessionStatus::LoggingIn(None) => {}
            s => {
                let back = match s {
                    SessionStatus::LoggedIn(_) => true,
                    // Nobody is at the browser any more: do not steal the focus.
                    SessionStatus::Failed(e) => *e != AuthError::TimedOut,
                    _ => false,
                };
                if std::mem::take(&mut self.from_browser) && back {
                    cx.activate(true);
                }
            }
        }
    }

    /// The user comes back from the browser to what they were doing.
    pub(super) fn follow_access_changed(&mut self, access: &FollowAccess, cx: &mut Context<Self>) {
        self.link_copied = false;
        let waited = matches!(self.state.library.follow_access, FollowAccess::Waiting(_));
        let back = match access {
            FollowAccess::Allowed => true,
            // As with the login: nobody is at the browser any more.
            FollowAccess::Failed(e) => *e != AuthError::TimedOut,
            _ => false,
        };
        if waited && back {
            cx.activate(true);
        }
    }

    pub fn auth_dialog(&self) -> Option<AuthDialogVm> {
        match self.auth_dialog {
            Some(d) => AuthDialogVm::from_state(d, &self.state, self.link_copied),
            None => {
                AuthDialogVm::for_following(&self.state.library.follow_access, self.link_copied)
            }
        }
    }

    pub fn ask_logout(&mut self, cx: &mut Context<Self>) {
        self.auth_dialog = Some(AuthDialog::ConfirmLogout);
        cx.notify();
    }

    /// A button of the login or logout dialog.
    pub fn auth_action(&mut self, action: AuthAction, cx: &mut Context<Self>) {
        match action {
            // These change the session, and that changes the dialog.
            AuthAction::Login => self.app.login(),
            AuthAction::CancelLogin => self.app.cancel_login(),
            AuthAction::ReopenBrowser => self.app.reopen_browser(),
            AuthAction::Logout => self.app.logout(),
            AuthAction::CopyLink(url) => {
                cx.write_to_clipboard(ClipboardItem::new_string(url));
                self.link_copied = true;
            }
            AuthAction::Close => self.auth_dialog = None,
            AuthAction::AllowFollowing => self.app.allow_following(),
            AuthAction::RefuseFollowing => self.app.refuse_following(),
        }
        cx.notify();
    }

    pub(super) fn refusal_changed(&mut self, refusal: Refusal, cx: &Context<Self>) {
        self.setup.withdraw_suggestion();
        // No hook: Soloist does not run on this computer.
        let engine = Self::engine_hook(cx).filter(|_| refusal == Refusal::Unanswered);
        if let Some(engine) = engine {
            self.setup.suggest(engine.key_saved());
        }
    }

    pub(super) fn engine_hook(cx: &Context<Self>) -> Option<std::sync::Arc<dyn crate::EngineHook>> {
        crate::hook(cx, |h| h.engine.clone())
    }

    /// Soloist's status may have changed.
    pub(super) fn follow_setup(&mut self, cx: &mut Context<Self>) {
        let Some(status) = Self::engine_hook(cx).and_then(|e| e.status()) else {
            return;
        };
        if self.setup.status(&status) {
            cx.activate(true);
        }
        if !matches!(status, EngineStatus::Pairing(_)) {
            self.setup_wait = None;
        } else if self.setup_wait.is_none() {
            self.setup_wait = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(PAIR_WAIT).await;
                let _ = this.update(cx, |vm, cx| {
                    if let Some(EngineStatus::Pairing(name)) =
                        Self::engine_hook(cx).and_then(|e| e.status())
                    {
                        vm.setup.still_pairing(&name);
                        cx.notify();
                    }
                });
            }));
        }
        cx.notify();
    }

    /// The login dialog goes first.
    pub fn setup_dialog(&self) -> Option<SetupDialogVm> {
        if self.auth_dialog().is_some() {
            return None;
        }
        self.setup.dialog().map(SetupDialogVm::from)
    }

    /// Restarts for another player; first says so if Soloist is still to be set up.
    pub fn restart_for_engine(&mut self, cx: &mut Context<Self>) {
        if Self::engine_hook(cx).is_some_and(|e| e.selected() && !e.key_saved()) {
            self.setup.ask_restart();
            cx.notify();
        } else {
            cx.restart();
        }
    }

    /// A button of the setup dialog.
    pub fn setup_action(&mut self, action: SetupAction, cx: &mut Context<Self>) {
        self.app.answer_refusal();
        match action {
            SetupAction::UseSoloist => {
                if let Some(engine) = Self::engine_hook(cx) {
                    engine.select(true);
                    cx.restart();
                }
            }
            SetupAction::Restart => cx.restart(),
            // The dialog stays with its instructions until Soloist is paired.
            SetupAction::OpenSpotify => Self::open_spotify(cx),
            SetupAction::OpenSettings => {
                self.setup.close();
                self.setup_marked = Some(Instant::now());
                self.navigate(Route::Settings, cx);
            }
            SetupAction::Close => self.setup.close(),
        }
        cx.notify();
    }

    pub(super) fn open_spotify(cx: &mut Context<Self>) {
        // Another player may have taken over `spotify:` links, and only Spotify can pair.
        #[cfg(target_os = "macos")]
        cx.spawn(async move |_, cx| {
            let open = || {
                std::process::Command::new("/usr/bin/open")
                    .args(["-b", "com.spotify.client"])
                    .status()
                    .is_ok_and(|s| s.success())
            };
            let opened = cx.background_executor().spawn(async move { open() }).await;
            if !opened {
                cx.update(|cx| cx.open_url("spotify:"));
            }
        })
        .detach();
        #[cfg(not(target_os = "macos"))]
        cx.open_url("spotify:");
    }

    /// Asked after the login. An update under way goes first: it ends in a restart.
    pub fn player_choice(&self, cx: &gpui::App) -> Option<PlayerChoiceVm> {
        let engine = crate::hook(cx, |h| h.engine.clone())?;
        let updating = Self::update_hook(cx).is_some_and(|u| {
            matches!(
                u.status(),
                UpdateStatus::Downloading(..)
                    | UpdateStatus::Installing(_)
                    | UpdateStatus::Installed
            )
        });
        let due = engine.undecided()
            && matches!(self.state.session, SessionStatus::LoggedIn(_))
            && self.auth_dialog().is_none()
            && self.setup_dialog().is_none()
            && !updating;
        due.then(|| PlayerChoiceVm::new(engine.captures_audio()))
    }

    /// The answer. Soloist needs a restart, and its setup guide goes on after it.
    pub fn choose_player(&mut self, soloist: bool, cx: &mut Context<Self>) {
        if let Some(engine) = Self::engine_hook(cx) {
            engine.select(soloist);
            if soloist {
                cx.restart();
            }
        }
        cx.notify();
    }

    pub(super) fn update_hook(cx: &gpui::App) -> Option<std::sync::Arc<dyn crate::UpdateHook>> {
        crate::hook(cx, |h| h.updates.clone())
    }

    /// The other dialogs go first.
    pub fn update_dialog(&self, cx: &gpui::App) -> Option<UpdateDialogVm> {
        if self.auth_dialog().is_some()
            || self.setup_dialog().is_some()
            || self.player_choice(cx).is_some()
        {
            return None;
        }
        self.update.dialog(&Self::update_hook(cx)?.status())
    }

    /// A button of the dialog about the new version.
    pub fn update_action(&mut self, action: UpdateAction, cx: &mut Context<Self>) {
        let Some(updates) = Self::update_hook(cx) else {
            return;
        };
        let status = updates.status();
        match action {
            UpdateAction::Install => updates.install(),
            UpdateAction::CancelDownload => {
                updates.cancel();
                self.update.close(&updates.status());
            }
            UpdateAction::OpenPage => {
                if let UpdateStatus::Available(v) | UpdateStatus::Failed(v) = &status {
                    cx.open_url(&v.page);
                }
                self.update.close(&status);
            }
            UpdateAction::Close => self.update.close(&status),
        }
        cx.notify();
    }

    /// Asks again about a version whose dialog was closed.
    pub fn show_update(&mut self, cx: &mut Context<Self>) {
        self.update.open();
        cx.notify();
    }

    pub fn setup_marked(&self) -> Option<Instant> {
        self.setup_marked
    }
}
