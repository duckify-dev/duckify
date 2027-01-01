//! Linux: the user's `autostart` folder.

use crate::{desktop_entry, State};
use std::io;
use std::path::{Path, PathBuf};

fn file() -> Option<PathBuf> {
    directories::BaseDirs::new().map(|d| desktop_entry::file(d.config_dir()))
}

fn known_file() -> io::Result<PathBuf> {
    file().ok_or_else(|| io::Error::other("the home folder is not known"))
}

pub(crate) fn state() -> State {
    file().map_or(State::Off, |f| desktop_entry::state(&f))
}

pub(crate) fn program() -> Option<PathBuf> {
    desktop_entry::program(&file()?)
}

pub(crate) fn write(program: &Path, argument: &str) -> io::Result<()> {
    desktop_entry::write(&known_file()?, program, argument)
}

/// Also takes back a "no" from the desktop's settings: the user has just said yes.
pub(crate) fn turn_on(program: &Path, argument: &str) -> io::Result<()> {
    write(program, argument)
}

pub(crate) fn turn_off() -> io::Result<()> {
    desktop_entry::remove(&known_file()?)
}
