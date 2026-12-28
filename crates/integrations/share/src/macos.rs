//! macOS: `NSSharingServicePicker`.

#![allow(unsafe_code)]

use crate::{Link, ShareError};
use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::AnyThread;
use objc2_app_kit::{NSSharingServicePicker, NSView};
use objc2_foundation::{NSArray, NSPoint, NSRect, NSRectEdge, NSRunLoop, NSSize, NSString, NSURL};
use raw_window_handle::RawWindowHandle;
use std::cell::RefCell;

thread_local! {
    /// The menu that was opened last: it must not go away while the user is in it.
    static OPEN: RefCell<Option<Retained<NSSharingServicePicker>>> = const { RefCell::new(None) };
}

/// The menu reads the title and the picture from the page, so `link.title` is not used.
pub(crate) fn show(window: RawWindowHandle, at: (f32, f32), link: &Link) -> Result<(), ShareError> {
    let RawWindowHandle::AppKit(handle) = window else {
        return Err(ShareError::Unavailable);
    };
    let url = NSURL::URLWithString(&NSString::from_str(link.url))
        .ok_or_else(|| ShareError::System(format!("not a link: {}", link.url)))?;
    // SAFETY: the handle of an open window holds its NSView; retained for the block below.
    let view = unsafe { Retained::retain(handle.ns_view.as_ptr().cast::<NSView>()) }
        .ok_or(ShareError::Unavailable)?;
    let items: Retained<NSArray<AnyObject>> = NSArray::from_retained_slice(&[url.into()]);
    // SAFETY: an array with an NSURL, which can be shared.
    let picker =
        unsafe { NSSharingServicePicker::initWithItems(NSSharingServicePicker::alloc(), &items) };

    OPEN.set(Some(picker.clone()));

    let (x, y) = (f64::from(at.0), f64::from(at.1));
    // From the run loop, not from here: on macOS 12 and earlier the call returns only when
    // the menu closes, and GPUI could not run its own tasks until then.
    let open = RcBlock::new(move || {
        if view.window().is_none() {
            return;
        }
        let (y, below) = if view.isFlipped() {
            (y, NSRectEdge::MaxY)
        } else {
            (view.bounds().size.height - y, NSRectEdge::MinY)
        };
        let place = NSRect::new(NSPoint::new(x, y), NSSize::new(1., 1.));
        picker.showRelativeToRect_ofView_preferredEdge(place, &view, below);
    });
    // SAFETY: the block is not sent anywhere: it runs on this, the main, thread.
    unsafe { NSRunLoop::currentRunLoop().performBlock(&open) };
    Ok(())
}
