//! The dialog where the user changes their own playlist: cover, name, description and
//! who can open it. Nothing changes before Save.

use super::*;
use duckify_domain::PlaylistDetails;
use gpui::{Image, ImageFormat, PathPromptOptions};
use std::path::PathBuf;

/// The most characters Spotify's own apps let people type.
const NAME_LIMIT: usize = 100;
const DESCRIPTION_LIMIT: usize = 300;

pub(super) struct PlaylistEdit {
    id: PlaylistId,
    /// As it was when the dialog opened.
    before: PlaylistDetails,
    name: Entity<TextField>,
    description: Entity<TextField>,
    public: Option<bool>,
    cover: NewCover,
    problem: Option<String>,
    _subs: [Subscription; 2],
}

#[derive(Clone, Default)]
pub enum NewCover {
    #[default]
    None,
    Reading,
    Ready {
        jpeg: Arc<Vec<u8>>,
        shown: Arc<Image>,
    },
}

/// What the dialog shows.
#[derive(Clone)]
pub struct PlaylistEditVm {
    pub name: Entity<TextField>,
    pub description: Entity<TextField>,
    pub public: bool,
    /// Others add songs to it too. Spotify does not let such a playlist be public.
    pub collaborative: bool,
    pub cover: NewCover,
    pub cover_seed: String,
    /// The cover it has now.
    pub cover_url: Option<String>,
    pub problem: Option<String>,
}

/// What is different from `before`.
fn changed(before: &PlaylistDetails, now: PlaylistDetails) -> Option<PlaylistDetails> {
    let changes = PlaylistDetails {
        name: now.name.filter(|n| Some(n) != before.name.as_ref()),
        description: now
            .description
            .filter(|d| Some(d) != before.description.as_ref()),
        public: now.public.filter(|p| Some(*p) != before.public),
    };
    (changes != PlaylistDetails::default()).then_some(changes)
}

impl ShellVm {
    /// Only for the user's own playlists.
    pub fn edit_playlist(&mut self, id: PlaylistId, window: &mut Window, cx: &mut Context<Self>) {
        let playlist = self.state.library.playlist(&id);
        let Some(playlist) = playlist.filter(|p| self.is_owner(p)) else {
            return;
        };
        let mut before = playlist.details();
        // The field has no lines of its own.
        before.description = before.description.map(|d| d.replace('\n', " "));
        let (name, description) = (before.name.clone(), before.description.clone());
        let name = cx.new(|cx| {
            TextField::new(cx, duckify_i18n::t("edit_playlist.name"))
                .without_icon()
                .with_limit(NAME_LIMIT)
                .with_text(name.unwrap_or_default())
                .selected()
        });
        let description = cx.new(|cx| {
            TextField::new(cx, duckify_i18n::t("edit_playlist.description"))
                .without_icon()
                .wrapping()
                .with_limit(DESCRIPTION_LIMIT)
                .with_text(description.unwrap_or_default())
        });
        let subs = [&name, &description].map(|field| {
            cx.subscribe(field, |vm, _, e: &TextFieldEvent, cx| match e {
                TextFieldEvent::Changed(_) => {
                    if let Some(edit) = &mut vm.playlist_edit {
                        edit.problem = None;
                        cx.notify();
                    }
                }
                TextFieldEvent::Submitted(_) => vm.save_playlist_edit(cx),
            })
        });
        name.read(cx).focus_handle(cx).focus(window, cx);
        self.menu = None;
        self.playlist_edit = Some(PlaylistEdit {
            id,
            public: before.public,
            before,
            name,
            description,
            cover: NewCover::None,
            problem: None,
            _subs: subs,
        });
        cx.notify();
    }

    /// The user opened it; only what the app cannot go on without goes first.
    pub fn playlist_edit_dialog(&self, cx: &gpui::App) -> Option<PlaylistEditVm> {
        let edit = self.playlist_edit.as_ref().filter(|_| !self.busy(cx))?;
        let playlist = self.state.library.playlist(&edit.id)?;
        Some(PlaylistEditVm {
            name: edit.name.clone(),
            description: edit.description.clone(),
            public: edit.public == Some(true),
            collaborative: playlist.collaborative,
            cover: edit.cover.clone(),
            cover_seed: edit.id.to_string(),
            cover_url: crate::vm::image_url(&playlist.images, crate::vm::COVER_LARGE),
            problem: edit.problem.clone(),
        })
    }

    pub fn close_playlist_edit(&mut self, cx: &mut Context<Self>) {
        self.playlist_edit = None;
        cx.notify();
    }

    pub fn save_playlist_edit(&mut self, cx: &mut Context<Self>) {
        let Some(edit) = &mut self.playlist_edit else {
            return;
        };
        let text = |field: &Entity<TextField>| field.read(cx).text().trim().to_string();
        let now = PlaylistDetails {
            name: Some(text(&edit.name)),
            description: Some(text(&edit.description)),
            public: edit.public,
        };
        if now.name.as_deref() == Some("") {
            edit.problem = Some(duckify_i18n::t("edit_playlist.no_name"));
            cx.notify();
            return;
        }
        // It takes a moment, and the picture would be lost.
        if matches!(edit.cover, NewCover::Reading) {
            return;
        }
        if let Some(details) = changed(&edit.before, now) {
            self.app.change_playlist(edit.id.clone(), details);
        }
        if let NewCover::Ready { jpeg, .. } = &edit.cover {
            self.app.change_cover(edit.id.clone(), jpeg.clone());
        }
        self.close_playlist_edit(cx);
    }

    pub fn set_playlist_public(&mut self, public: bool, cx: &mut Context<Self>) {
        if let Some(edit) = &mut self.playlist_edit {
            edit.public = Some(public);
            cx.notify();
        }
    }

    /// Opens the system's window for choosing a file.
    pub fn choose_playlist_cover(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.playlist_edit.as_ref().map(|e| e.id.clone()) else {
            return;
        };
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(duckify_i18n::t("edit_playlist.choose").into()),
        });
        cx.spawn(async move |this, cx| {
            let paths = match chosen.await {
                Ok(Ok(Some(paths))) => paths,
                // On Linux the window belongs to the desktop, and a small one has none.
                Ok(Err(e)) => {
                    tracing::warn!(error = %e, "no window for choosing a file");
                    let _ = this.update(cx, |vm, cx| {
                        if let Some(edit) = vm.playlist_edit.as_mut().filter(|e| e.id == id) {
                            edit.problem = Some(duckify_i18n::t("edit_playlist.no_chooser"));
                            cx.notify();
                        }
                    });
                    return;
                }
                _ => return,
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update(cx, |vm, cx| {
                // The dialog may have been closed meanwhile.
                if vm.playlist_edit.as_ref().is_some_and(|e| e.id == id) {
                    vm.read_playlist_cover(path, cx);
                }
            });
        })
        .detach();
    }

    /// A chosen file, or one dropped on the cover.
    pub fn read_playlist_cover(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let Some(edit) = &mut self.playlist_edit else {
            return;
        };
        let last = std::mem::replace(&mut edit.cover, NewCover::Reading);
        edit.problem = None;
        let field = edit.name.entity_id();
        let read = cx.background_spawn(async move { crate::playlist_cover::read(&path) });
        cx.spawn(async move |this, cx| {
            let read = read.await;
            let _ = this.update(cx, |vm, cx| {
                let edit = vm.playlist_edit.as_mut();
                let Some(edit) = edit.filter(|e| e.name.entity_id() == field) else {
                    return;
                };
                match read {
                    Ok(jpeg) => {
                        let shown = Image::from_bytes(ImageFormat::Jpeg, jpeg.clone());
                        edit.cover = NewCover::Ready {
                            jpeg: Arc::new(jpeg),
                            shown: Arc::new(shown),
                        };
                    }
                    Err(e) => {
                        tracing::info!(error = %e, "picture for a cover not read");
                        edit.cover = last;
                        edit.problem = Some(duckify_i18n::t("edit_playlist.no_picture"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_changed_is_sent() {
        let details = |name: &str, description: &str, public| PlaylistDetails {
            name: Some(name.into()),
            description: Some(description.into()),
            public,
        };
        let before = details("Leto", "Za more", Some(false));
        assert_eq!(changed(&before, before.clone()), None);
        let sent = changed(&before, details("Leto", "", Some(true))).unwrap();
        assert_eq!(sent.name, None);
        assert_eq!(sent.description.as_deref(), Some(""));
        assert_eq!(sent.public, Some(true));
        // Not known, and not touched.
        assert_eq!(
            changed(&details("a", "", None), details("a", "", None)),
            None
        );
    }
}
