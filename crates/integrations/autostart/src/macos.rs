//! macOS: the launch agent, and what System Settings say about it.

#![allow(unsafe_code)]

use crate::{agent, State};
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject};
use objc2::{class, msg_send};
use objc2_foundation::{NSArray, NSString, NSURL};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

#[link(name = "AppKit", kind = "framework")]
extern "C" {}
#[link(name = "ServiceManagement", kind = "framework")]
extern "C" {}

/// `SMAppServiceStatusRequiresApproval`: the user turned it off in System Settings.
const REQUIRES_APPROVAL: isize = 2;

fn file() -> Option<PathBuf> {
    directories::BaseDirs::new().map(|d| agent::file(d.home_dir()))
}

fn known_file() -> io::Result<PathBuf> {
    file().ok_or_else(|| io::Error::other("the home folder is not known"))
}

pub(crate) fn state() -> State {
    match file().filter(|f| f.exists()) {
        None => State::Off,
        Some(file) if blocked(&file) => State::Blocked,
        Some(_) => State::On,
    }
}

pub(crate) fn program() -> Option<PathBuf> {
    agent::program(&file()?)
}

pub(crate) fn write(program: &Path, argument: &str) -> io::Result<()> {
    agent::write(&known_file()?, program, argument)
}

/// Not loaded into launchd now, because that would start a second Duckify at once.
pub(crate) fn turn_on(program: &Path, argument: &str) -> io::Result<()> {
    write(program, argument)?;
    if state() == State::Blocked {
        open_settings();
    }
    Ok(())
}

pub(crate) fn turn_off() -> io::Result<()> {
    agent::remove(&known_file()?)
}

/// macOS 13 and later; before that there was nothing to turn off.
fn service_class() -> Option<&'static AnyClass> {
    AnyClass::get(c"SMAppService")
}

fn blocked(file: &Path) -> bool {
    let (Some(service), Some(path)) = (service_class(), file.to_str()) else {
        return false;
    };
    let url = NSURL::fileURLWithPath(&NSString::from_str(path));
    // SAFETY: a class method of SMAppService that takes an NSURL and returns an NSInteger.
    let status: isize = unsafe { msg_send![service, statusForLegacyURL: &*url] };
    status == REQUIRES_APPROVAL
}

fn open_settings() {
    if let Some(service) = service_class() {
        // SAFETY: a class method of SMAppService without arguments or a result.
        let _: () = unsafe { msg_send![service, openSystemSettingsLoginItems] };
    }
}

/// AppKit counts the calls, so each one has to change something.
static RELAUNCH_OFF: AtomicBool = AtomicBool::new(false);

pub(crate) fn allow_relaunch(allowed: bool) {
    if RELAUNCH_OFF.swap(!allowed, Ordering::Relaxed) != allowed {
        return;
    }
    // SAFETY: called on the main thread once GPUI has made the shared application; both
    // methods take no arguments and return nothing.
    unsafe {
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        if allowed {
            let _: () = msg_send![app, enableRelaunchOnLogin];
        } else {
            let _: () = msg_send![app, disableRelaunchOnLogin];
        }
    }
}

/// Another Duckify is open. Only a normal opening goes through macOS, which then shows
/// the one that is there; the launch agent starts the program directly.
pub fn runs_already() -> bool {
    let id = NSString::from_str("dev.duckify.app");
    let own = std::process::id() as i32;
    // SAFETY: a class method of NSRunningApplication that takes an NSString and returns
    // an array of NSRunningApplication, whose `processIdentifier` is a pid_t.
    unsafe {
        let apps: Retained<NSArray<AnyObject>> = msg_send![
            class!(NSRunningApplication),
            runningApplicationsWithBundleIdentifier: &*id
        ];
        apps.iter().any(|app| {
            let pid: i32 = msg_send![&*app, processIdentifier];
            pid != own
        })
    }
}
