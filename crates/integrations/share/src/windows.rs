//! Windows: the share window of `DataTransferManager`, which also works for programs
//! that were not installed from a package.

#![allow(unsafe_code)]

use crate::{Link, ShareError};
use raw_window_handle::RawWindowHandle;
use std::cell::RefCell;
use windows::core::{factory, Ref, HSTRING};
use windows::ApplicationModel::DataTransfer::{DataRequestedEventArgs, DataTransferManager};
use windows::Foundation::{TypedEventHandler, Uri};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Shell::IDataTransferManagerInterop;

thread_local! {
    /// The answer to the last request. Windows asks for it once the share window opens,
    /// and it must go before the next one: every one that is left would answer.
    static ANSWER: RefCell<Option<(DataTransferManager, i64)>> = const { RefCell::new(None) };
}

impl From<windows::core::Error> for ShareError {
    fn from(e: windows::core::Error) -> Self {
        Self::System(e.message())
    }
}

pub(crate) fn show(window: RawWindowHandle, _: (f32, f32), link: &Link) -> Result<(), ShareError> {
    let RawWindowHandle::Win32(handle) = window else {
        return Err(ShareError::Unavailable);
    };
    if !DataTransferManager::IsSupported()? {
        return Err(ShareError::Unavailable);
    }
    let window = HWND(handle.hwnd.get() as *mut _);
    let (title, url) = (HSTRING::from(link.title), HSTRING::from(link.url));
    let uri = Uri::CreateUri(&url)?;

    let interop = factory::<DataTransferManager, IDataTransferManagerInterop>()?;
    // SAFETY: the handle of an open window of this process, on the thread that owns it.
    let manager: DataTransferManager = unsafe { interop.GetForWindow(window)? };
    if let Some((manager, token)) = ANSWER.take() {
        let _ = manager.RemoveDataRequested(token);
    }
    let answer = TypedEventHandler::new(
        move |_: Ref<DataTransferManager>, args: Ref<DataRequestedEventArgs>| {
            let data = args.ok()?.Request()?.Data()?;
            data.Properties()?.SetTitle(&title)?;
            data.SetWebLink(&uri)?;
            // For apps that take only text.
            data.SetText(&url)
        },
    );
    let token = manager.DataRequested(&answer)?;
    ANSWER.set(Some((manager, token)));
    // SAFETY: as above.
    unsafe { interop.ShowShareUIForWindow(window)? };
    Ok(())
}
