//! Lyrics of the current song: when they are shown and looked up.

use super::*;

impl ShellVm {
    pub fn lyrics_visible(&self) -> bool {
        self.lyrics_full || *self.route() == Route::Lyrics
    }

    pub fn lyrics_full(&self) -> bool {
        self.lyrics_full
    }

    /// Lyrics of the playing song, if asked for.
    pub fn current_lyrics(&self) -> Option<&LyricsState> {
        self.state
            .playback
            .track
            .as_ref()
            .and_then(|id| self.lyrics.get(id))
    }

    /// Lyrics button: opens the lyrics view, or goes back from it.
    pub fn toggle_lyrics(&mut self, cx: &mut Context<Self>) {
        if self.lyrics_visible() {
            self.lyrics_full = false;
            if *self.route() == Route::Lyrics {
                self.back(cx);
            }
            cx.notify();
        } else {
            self.navigate(Route::Lyrics, cx);
        }
    }

    pub fn set_lyrics_full(&mut self, full: bool, cx: &mut Context<Self>) {
        self.lyrics_full = full;
        if full {
            self.menu = None;
            self.retry_lyrics();
        }
        self.ensure_lyrics(cx);
        cx.notify();
    }

    /// A failed lookup is tried again when the lyrics are opened again.
    pub(super) fn retry_lyrics(&mut self) {
        if let Some(id) = &self.state.playback.track {
            if matches!(self.lyrics.get(id), Some(LyricsState::Failed(_))) {
                self.lyrics.remove(id);
            }
        }
    }

    /// Starts fetching the playing song's lyrics when they are shown.
    pub(super) fn ensure_lyrics(&mut self, cx: &mut Context<Self>) {
        if !self.lyrics_visible() {
            return;
        }
        let Some(track) = self.state.current_track().cloned() else {
            return;
        };
        if self.lyrics.contains_key(&track.id) {
            return;
        }
        let lookup = crate::hook(cx, |h| h.lyrics.clone());
        let Some(lookup) = lookup.filter(|_| !track.id.is_episode()) else {
            self.lyrics.insert(track.id, LyricsState::Missing);
            return;
        };
        let query = duckify_lyrics::LyricsQuery {
            artist: track
                .artists
                .first()
                .map(|a| a.name.clone())
                .unwrap_or_default(),
            title: track.name.clone(),
            album: track.album.as_ref().map(|a| a.name.clone()),
            duration: track.duration,
        };
        let id = track.id.clone();
        self.lyrics.insert(id.clone(), LyricsState::Loading);
        let rx = lookup(query);
        cx.spawn(async move |this, cx| {
            let state = match rx.await {
                Ok(Ok(Some(l))) => LyricsState::Ready(l),
                Ok(Ok(None)) => LyricsState::Missing,
                Ok(Err(e)) => LyricsState::Failed(e),
                Err(_) => LyricsState::Failed("cancelled".into()),
            };
            let _ = this.update(cx, |vm, cx| {
                vm.lyrics.insert(id, state);
                cx.notify();
            });
        })
        .detach();
    }
}
