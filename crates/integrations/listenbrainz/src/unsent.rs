//! Plays that ListenBrainz does not have yet, kept in a file so that they outlive a restart.

use crate::Play;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// More than two weeks of music without a break, so that the file cannot grow forever.
const MOST: usize = 6000;

#[derive(Default, Serialize, Deserialize)]
struct Saved {
    /// Whose plays these are.
    user: String,
    /// Oldest first.
    plays: Vec<Play>,
}

pub(crate) struct Unsent {
    file: PathBuf,
    saved: Saved,
}

impl Unsent {
    pub fn load(file: PathBuf) -> Self {
        let saved = match std::fs::read(&file) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .inspect_err(|e| tracing::warn!(error = %e, "unsent plays not readable"))
                .unwrap_or_default(),
            Err(_) => Saved::default(),
        };
        Self { file, saved }
    }

    /// Plays of anybody else are dropped.
    pub fn belong_to(&mut self, user: &str) {
        if self.saved.user != user {
            self.saved = Saved {
                user: user.to_owned(),
                plays: Vec::new(),
            };
            self.save();
        }
    }

    pub fn clear(&mut self) {
        self.saved = Saved::default();
        self.save();
    }

    pub fn len(&self) -> usize {
        self.saved.plays.len()
    }

    pub fn oldest(&self, count: usize) -> Vec<Play> {
        self.saved.plays.iter().take(count).cloned().collect()
    }

    pub fn add(&mut self, play: Play) {
        self.saved.plays.push(play);
        let extra = self.len().saturating_sub(MOST);
        self.saved.plays.drain(..extra);
        self.save();
    }

    pub fn remove(&mut self, plays: &[Play]) {
        self.saved.plays.retain(|p| !plays.contains(p));
        self.save();
    }

    fn save(&self) {
        if let Err(e) = self.write() {
            tracing::warn!(error = %e, "unsent plays not saved");
        }
    }

    fn write(&self) -> std::io::Result<()> {
        if self.saved.plays.is_empty() {
            return match std::fs::remove_file(&self.file) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            };
        }
        if let Some(dir) = self.file.parent() {
            std::fs::create_dir_all(dir)?;
        }
        // A crash in the middle leaves the old file whole.
        let new = self.file.with_extension("new");
        std::fs::write(&new, serde_json::to_vec(&self.saved)?)?;
        std::fs::rename(new, &self.file)
    }
}
