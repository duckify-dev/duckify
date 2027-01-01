//! The name of the button under the pointer. It shows only after the pointer has stayed on
//! the button for a while.

use super::*;
use crate::vm::NavSection;

/// How long the pointer stays on a button before its name shows.
const NAME_WAIT: Duration = Duration::from_millis(1500);

/// What can show its name while the pointer is over it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Named {
    Section(NavSection),
    FoldPins,
    Pin(PlaylistId),
    Quality,
    Spotify,
}

#[derive(Default)]
pub(super) struct HoverName {
    over: Option<Named>,
    shown: bool,
    /// Dropped when the name should not show after all.
    wait: Option<Task<()>>,
}

impl HoverName {
    fn enter(&mut self, item: Named) {
        *self = Self {
            over: Some(item),
            ..Self::default()
        };
    }

    /// Another button may have been entered before this one is left. Returns whether a name
    /// went away.
    fn leave(&mut self, item: &Named) -> bool {
        self.over.as_ref() == Some(item) && std::mem::take(self).shown
    }

    /// No name until the pointer comes again. Returns whether one went away.
    fn cancel(&mut self) -> bool {
        std::mem::take(self).shown
    }

    fn shows(&self, item: &Named) -> bool {
        self.shown && self.over.as_ref() == Some(item)
    }
}

impl ShellVm {
    pub fn shows_name(&self, item: &Named) -> bool {
        self.hover_name.shows(item)
    }

    /// The pointer came over `item`, or left it.
    pub fn hover_name(&mut self, item: Named, over: bool, cx: &mut Context<Self>) {
        if over {
            self.hover_name.enter(item);
            self.hover_name.wait = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(NAME_WAIT).await;
                let _ = this.update(cx, |vm, cx| {
                    vm.hover_name.shown = true;
                    cx.notify();
                });
            }));
            // The name of another button may still be there.
            cx.notify();
        } else if self.hover_name.leave(&item) {
            cx.notify();
        }
    }

    /// A mouse button was pressed: a click or a drag begins.
    pub fn cancel_name(&mut self, cx: &mut Context<Self>) {
        if self.hover_name.cancel() {
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOME: Named = Named::Section(NavSection::Home);

    fn shown(item: Named) -> HoverName {
        let mut name = HoverName::default();
        name.enter(item);
        name.shown = true;
        name
    }

    #[test]
    fn only_the_button_under_the_pointer_shows_its_name() {
        let mut name = HoverName::default();
        name.enter(HOME);
        assert!(!name.shows(&HOME), "not before the wait is over");
        name.shown = true;
        assert!(name.shows(&HOME) && !name.shows(&Named::FoldPins));
        name.enter(Named::FoldPins);
        assert!(!name.shows(&HOME) && !name.shows(&Named::FoldPins));
    }

    #[test]
    fn leaving_the_previous_button_does_not_stop_the_wait_for_this_one() {
        let mut name = shown(Named::Spotify);
        assert!(!name.leave(&HOME));
        assert!(name.shows(&Named::Spotify));
        assert!(name.leave(&Named::Spotify));
        assert!(!name.shows(&Named::Spotify));
    }

    #[test]
    fn a_click_hides_the_name() {
        let mut name = shown(HOME);
        assert!(name.cancel());
        assert!(!name.shows(&HOME) && !name.cancel());
    }
}
