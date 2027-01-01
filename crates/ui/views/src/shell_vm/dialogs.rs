//! The dialogs over the window: login, setup of Soloist, choice of the player, updates.

use super::*;
use crate::ListenBrainzStatus;
use duckify_domain::ports::Permission;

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

    pub fn auth_dialog(&self) -> Option<AuthDialogVm> {
        match self.auth_dialog {
            Some(d) => AuthDialogVm::from_state(d, &self.state, self.link_copied),
            None => {
                let (library, copied) = (&self.state.library, self.link_copied);
                let covers = &library.cover_access;
                AuthDialogVm::for_access(Permission::Following, &library.follow_access, copied)
                    .or_else(|| AuthDialogVm::for_access(Permission::Covers, covers, copied))
            }
        }
    }

    pub fn ask_logout(&mut self, cx: &mut Context<Self>) {
        let listenbrainz = crate::hook(cx, |h| h.listenbrainz.clone()).is_some_and(|l| {
            matches!(
                l.status(),
                ListenBrainzStatus::Connected { .. } | ListenBrainzStatus::Expired { .. }
            )
        });
        self.auth_dialog = Some(AuthDialog::ConfirmLogout { listenbrainz });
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
            AuthAction::CopyLink(url) => self.copy_text(url, cx),
            AuthAction::Close => self.auth_dialog = None,
            AuthAction::Allow(permission) => self.app.allow(permission),
            AuthAction::Refuse(permission) => self.app.refuse(permission),
        }
        cx.notify();
    }

    pub fn copy_text(&mut self, link: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(link));
        self.link_copied = true;
        cx.notify();
    }

    pub fn link_copied(&self) -> bool {
        self.link_copied
    }

    /// The guide to the user's own API key. The login goes first, and so does an update
    /// under way, unless the user opened the guide.
    pub fn api_key_dialog(&self, cx: &gpui::App) -> Option<ApiKeyVm> {
        let logged_in = matches!(self.state.session, SessionStatus::LoggedIn(_));
        if !logged_in || self.auth_dialog().is_some() {
            return None;
        }
        self.api_key.dialog(&self.state.api_key, Self::updating(cx))
    }

    pub fn api_key_field(&self) -> Option<&Entity<TextField>> {
        self.api_key_field.as_ref().map(|(field, _)| field)
    }

    /// The library and search wait for a key.
    pub fn needs_api_key(&self) -> bool {
        let key = self.state.api_key.key.as_ref();
        key.is_some_and(|k| k.is_needed())
    }

    pub(super) fn key_check_changed(&mut self, check: &KeyCheck, cx: &mut Context<Self>) {
        self.link_copied = false;
        let back = match check {
            KeyCheck::Done => {
                self.api_key = ApiKeyPrompt::default();
                self.app.toast(duckify_i18n::t("api_key.connected"));
                // What could not be loaded without the key.
                self.enter_current(cx);
                true
            }
            // Nobody is at the browser any more: do not steal the focus.
            KeyCheck::Failed(e) => *e != AuthError::TimedOut,
            KeyCheck::Idle | KeyCheck::Waiting(_) => false,
        };
        if back {
            cx.activate(true);
        }
    }

    /// The field is there from when the guide opens until it closes.
    pub(super) fn sync_api_key_field(&mut self, cx: &mut Context<Self>) {
        if self.api_key_dialog(cx).is_none() {
            self.api_key_field = None;
        } else if self.api_key_field.is_none() {
            let field =
                cx.new(|cx| TextField::new(cx, duckify_i18n::t("api_key.field")).without_icon());
            let sub = cx.subscribe(&field, |vm, _, e: &TextFieldEvent, cx| match e {
                TextFieldEvent::Changed(_) => {
                    vm.api_key.edited();
                    if matches!(vm.state.api_key.check, KeyCheck::Failed(_)) {
                        vm.app.cancel_api_key();
                    }
                    cx.notify();
                }
                TextFieldEvent::Submitted(_) => vm.submit_api_key(cx),
            });
            self.api_key_field = Some((field, sub));
        }
    }

    pub fn open_api_key(&mut self, cx: &mut Context<Self>) {
        self.link_copied = false;
        self.api_key.open();
        self.sync_api_key_field(cx);
        cx.notify();
    }

    /// Closes the guide, or goes back to it from the browser.
    pub fn close_api_key(&mut self, cx: &mut Context<Self>) {
        self.link_copied = false;
        if !matches!(self.state.api_key.check, KeyCheck::Waiting(_)) {
            self.api_key.close();
        }
        self.app.cancel_api_key();
        self.sync_api_key_field(cx);
        cx.notify();
    }

    pub fn paste_api_key(&mut self, cx: &mut Context<Self>) {
        let text = cx.read_from_clipboard().and_then(|c| c.text());
        if let (Some(text), Some(field)) = (text, self.api_key_field()) {
            let text = text.trim().to_string();
            field.clone().update(cx, |f, cx| f.set_text(text, cx));
        }
    }

    pub fn submit_api_key(&mut self, cx: &mut Context<Self>) {
        let Some(field) = self.api_key_field() else {
            return;
        };
        let text = field.read(cx).text().to_string();
        if let Some(id) = self.api_key.submit(&text) {
            self.app.use_api_key(id);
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
    pub fn setup_dialog(&self, cx: &gpui::App) -> Option<SetupDialogVm> {
        if self.auth_dialog().is_some() || self.api_key_dialog(cx).is_some() {
            return None;
        }
        self.setup.dialog().map(SetupDialogVm::from)
    }

    /// Field for the name in Spotify Connect, while it is being changed. Only what the
    /// app cannot go on without goes first.
    pub fn connect_name_dialog(&self, cx: &gpui::App) -> Option<Entity<TextField>> {
        let naming = self.connect_naming.as_ref().filter(|_| !self.busy(cx))?;
        Some(naming.0.clone())
    }

    pub fn start_connect_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(engine) = Self::engine_hook(cx) else {
            return;
        };
        let field = cx.new(|cx| {
            TextField::new(cx, engine.default_connect_name())
                .without_icon()
                .with_text(engine.connect_name())
        });
        let sub = cx.subscribe(&field, |vm, _, e: &TextFieldEvent, cx| {
            if matches!(e, TextFieldEvent::Submitted(_)) {
                vm.finish_connect_name(cx);
            }
        });
        field.read(cx).focus_handle(cx).focus(window, cx);
        self.connect_naming = Some((field, sub));
        cx.notify();
    }

    pub fn cancel_connect_name(&mut self, cx: &mut Context<Self>) {
        self.connect_naming = None;
        cx.notify();
    }

    /// An empty field brings back the name of the computer.
    pub fn finish_connect_name(&mut self, cx: &mut Context<Self>) {
        let Some((field, _)) = self.connect_naming.take() else {
            return;
        };
        if let Some(engine) = Self::engine_hook(cx) {
            engine.set_connect_name(field.read(cx).text());
        }
        cx.notify();
    }

    /// Restarts for another player; first says so if Soloist is still to be set up.
    pub fn restart_for_engine(&mut self, cx: &mut Context<Self>) {
        if Self::engine_hook(cx).is_some_and(|e| e.selected() && !e.key_saved()) {
            self.setup.ask_restart();
            cx.notify();
        } else {
            crate::restart(cx);
        }
    }

    /// A button of the setup dialog.
    pub fn setup_action(&mut self, action: SetupAction, cx: &mut Context<Self>) {
        self.app.answer_refusal();
        match action {
            SetupAction::UseSoloist => {
                if let Some(engine) = Self::engine_hook(cx) {
                    engine.select(true);
                    crate::restart(cx);
                }
            }
            SetupAction::Restart => crate::restart(cx),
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

    fn updating(cx: &gpui::App) -> bool {
        Self::update_hook(cx).is_some_and(|u| {
            matches!(
                u.status(),
                UpdateStatus::Downloading(..)
                    | UpdateStatus::Preparing(_)
                    | UpdateStatus::Installing(_)
                    | UpdateStatus::Installed
            )
        })
    }

    /// Asked after the login. An update under way goes first: it ends in a restart.
    pub fn player_choice(&self, cx: &gpui::App) -> Option<PlayerChoiceVm> {
        let engine = crate::hook(cx, |h| h.engine.clone())?;
        let due = engine.undecided()
            && matches!(self.state.session, SessionStatus::LoggedIn(_))
            && self.auth_dialog().is_none()
            && self.api_key_dialog(cx).is_none()
            && self.setup_dialog(cx).is_none()
            && !Self::updating(cx);
        due.then(|| PlayerChoiceVm::new(engine.captures_audio()))
    }

    /// The answer. Soloist needs a restart, and its setup guide goes on after it.
    pub fn choose_player(&mut self, soloist: bool, cx: &mut Context<Self>) {
        if let Some(engine) = Self::engine_hook(cx) {
            engine.select(soloist);
            if soloist {
                crate::restart(cx);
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
            || self.api_key_dialog(cx).is_some()
            || self.setup_dialog(cx).is_some()
            || self.player_choice(cx).is_some()
        {
            return None;
        }
        self.update.dialog(&Self::update_hook(cx)?.status())
    }

    /// The user opened it; only what the app cannot go on without goes first.
    pub fn duplicates_dialog(&self, cx: &gpui::App) -> Option<DuplicatesVm> {
        let search = self.duplicates.as_ref()?;
        (!self.busy(cx)).then(|| DuplicatesVm::new(search, &self.state))
    }

    pub fn add_question(&self, cx: &gpui::App) -> Option<AddAgainVm> {
        let question = self.state.library.add_questions.first()?;
        (!self.busy(cx)).then(|| AddAgainVm::new(question, &self.state.tracks))
    }

    pub(super) fn busy(&self, cx: &gpui::App) -> bool {
        self.auth_dialog().is_some()
            || self.api_key_dialog(cx).is_some()
            || self.setup_dialog(cx).is_some()
            || self.player_choice(cx).is_some()
            || self.update_dialog(cx).is_some()
    }

    /// A button of the dialog about the new version.
    pub fn update_action(&mut self, action: UpdateAction, cx: &mut Context<Self>) {
        let Some(updates) = Self::update_hook(cx) else {
            return;
        };
        let status = updates.status();
        match action {
            UpdateAction::Install => updates.install(),
            UpdateAction::Cancel => {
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
