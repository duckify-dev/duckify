//! Gives memory that is no longer used back to the system.
//!
//! glibc keeps most of what is freed for later. After the window closes that is the larger
//! part of what Duckify holds: covers, lists and the work of software drawing.

/// Takes some milliseconds, so not on the thread of the interface.
#[allow(unsafe_code)]
pub fn give_back() {
    // Only glibc has it; other C libraries give the memory back by themselves.
    #[cfg(target_env = "gnu")]
    // SAFETY: any thread may call it at any time.
    unsafe {
        libc::malloc_trim(0);
    }
}
