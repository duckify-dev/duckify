//! The equalizer screen and its saved profiles.

use super::*;

impl ShellVm {
    pub(super) fn eq_hook(cx: &Context<Self>) -> Option<std::sync::Arc<dyn crate::EqualizerHook>> {
        crate::hook(cx, |h| h.equalizer.clone())
    }

    pub fn set_eq_enabled(&mut self, on: bool, cx: &mut Context<Self>) {
        if let Some(eq) = Self::eq_hook(cx) {
            if eq.enabled() != on {
                self.eq_transition_id = self.eq_transition_id.wrapping_add(1);
                self.eq_naming = None;
            }
            eq.set_enabled(on);
        }
        cx.notify();
    }

    pub fn eq_transition_id(&self) -> u64 {
        self.eq_transition_id
    }

    /// Sets bands; written to disk once changes stop for a moment.
    pub fn set_eq_gains(&mut self, gains: &[(usize, f32)], cx: &mut Context<Self>) {
        let Some(eq) = Self::eq_hook(cx) else {
            return;
        };
        for &(band, db) in gains {
            eq.set_gain(band, db);
        }
        self.eq_save = Some(cx.spawn(async move |_, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(600))
                .await;
            eq.save();
        }));
        cx.notify();
    }

    /// Applies a profile and turns the equalizer on.
    pub fn pick_eq(&mut self, profile: &EqMatch, cx: &mut Context<Self>) {
        let Some(eq) = Self::eq_hook(cx) else {
            return;
        };
        let (gains, own) = match profile {
            EqMatch::Preset(i) => (crate::vm::EQ_PRESETS[*i].1.to_vec(), None),
            EqMatch::Own(name) => match eq.profiles().get(name) {
                Some(p) => (p.gains.clone(), Some(name.clone())),
                None => return,
            },
        };
        self.eq_naming = None;
        eq.select_profile(own);
        let gains: Vec<_> = gains.into_iter().enumerate().collect();
        self.set_eq_gains(&gains, cx);
        self.set_eq_enabled(true, cx);
    }

    pub fn eq_naming(&self) -> Option<&EqNaming> {
        self.eq_naming.as_ref()
    }

    /// Asks for the name of a new profile, or another one for `renamed`.
    pub fn start_eq_name(
        &mut self,
        renamed: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.menu = None;
        let field = cx.new(|cx| {
            let mut f = TextField::new(cx, duckify_i18n::t("eq.name_hint")).without_icon();
            f.set_text(renamed.clone().unwrap_or_default(), cx);
            f
        });
        let sub = cx.subscribe(&field, |vm, _, e: &TextFieldEvent, cx| match e {
            TextFieldEvent::Changed(_) => {
                if let Some(n) = &mut vm.eq_naming {
                    n.problem = None;
                }
                cx.notify();
            }
            TextFieldEvent::Submitted(_) => vm.finish_eq_name(cx),
        });
        field.read(cx).focus_handle(cx).focus(window, cx);
        self.eq_naming = Some(EqNaming {
            renamed,
            field,
            problem: None,
            _sub: sub,
        });
        cx.notify();
    }

    pub fn cancel_eq_name(&mut self, cx: &mut Context<Self>) {
        self.eq_naming = None;
        cx.notify();
    }

    /// Saves the typed name; if that is not possible, says why and keeps the field.
    pub fn finish_eq_name(&mut self, cx: &mut Context<Self>) {
        let (Some(eq), Some(naming)) = (Self::eq_hook(cx), &mut self.eq_naming) else {
            return;
        };
        let name = naming.field.read(cx).text().to_string();
        let mut profiles = eq.profiles();
        let named = match &naming.renamed {
            Some(old) => profiles.rename(old, &name),
            None => profiles.add(&name, eq.gains()),
        };
        let saved = named
            .map_err(|problem| {
                duckify_i18n::t(match problem {
                    EqNameProblem::Empty => "eq.name_empty",
                    EqNameProblem::Taken => "eq.name_taken",
                })
            })
            .and_then(|()| eq.set_profiles(profiles).map_err(eq_not_saved));
        match saved {
            Ok(()) => self.eq_naming = None,
            Err(problem) => naming.problem = Some(problem),
        }
        cx.notify();
    }

    /// Puts the moved bands into the picked profile.
    pub fn save_eq_changes(&mut self, cx: &mut Context<Self>) {
        self.edit_eq_profiles(cx, |profiles, gains| {
            if let Some(name) = profiles.changed(&gains).map(|p| p.name.clone()) {
                profiles.set_gains(&name, gains);
            }
        });
    }

    /// Turns the open profile menu into the "Delete profile?" question.
    pub fn ask_delete_eq_profile(&mut self, name: String, cx: &mut Context<Self>) {
        if let Some(m) = self.menu.as_mut() {
            m.kind = MenuKind::DeleteEqProfile(name);
            cx.notify();
        }
    }

    pub fn delete_eq_profile(&mut self, name: &str, cx: &mut Context<Self>) {
        self.menu = None;
        self.eq_naming = None;
        self.edit_eq_profiles(cx, |profiles, _| profiles.remove(name));
    }

    pub(super) fn edit_eq_profiles(
        &mut self,
        cx: &mut Context<Self>,
        edit: impl FnOnce(&mut EqProfiles, Vec<f32>),
    ) {
        if let Some(eq) = Self::eq_hook(cx) {
            let mut profiles = eq.profiles();
            edit(&mut profiles, eq.gains());
            if let Err(e) = eq.set_profiles(profiles) {
                self.app.notice(eq_not_saved(e));
            }
        }
        cx.notify();
    }
}
